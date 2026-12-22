//! Read aggregate measurements without borrowing the recorder or its queues.

use std::sync::Arc;

use lambda_profiler::{
  recording::Snapshot,
  CoverageStatus,
  HeapReport,
  MetricId,
  ProcessReading,
  Stream,
};

use super::{
  ProfileStream,
  Profiler,
};

/// Choose measurements from one publication or the entire session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotWindow {
  /// Observations processed since the preceding publication.
  Recent,
  /// All observations processed since recording began.
  Cumulative,
}

/// Availability of one stream during an interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamStatus {
  /// Requested measurements were collected.
  Complete,
  /// Collection was disabled.
  Disabled,
  /// The device lacks support.
  Unsupported,
  /// The device has unresolved work.
  Pending,
  /// A sampling policy selected a subset.
  Sampled,
  /// Detail expired under the retention policy.
  Expired,
  /// Expected observations are missing.
  Lost,
}

/// A half-open coverage interval on the session clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamInterval {
  /// Inclusive offset in nanoseconds.
  pub start_ns: u64,
  /// Exclusive offset in nanoseconds.
  pub end_ns: u64,
  /// Measurement availability between these offsets.
  pub status: StreamStatus,
}

/// Final accounting for a continuous recording, excluding the summary
/// and session index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContinuousOutput {
  /// Number of completed segment files.
  pub segments: usize,
  /// Number of published host events and device results.
  pub records: u64,
  /// Total segment bytes, including headers and integrity checks.
  pub bytes: u64,
  /// Records the disk worker could not save after a storage error.
  pub unsaved: u64,
  /// Observations rejected at the writer queue.
  pub dropped: u64,
}

/// A counter aggregated according to its registered rule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CounterStatistics {
  /// Number of samples contributing to the result.
  pub samples: u64,
  /// Aggregate in the registered unit.
  pub value: f64,
}

/// Timings for one named host scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeStatistics {
  /// Number of completed instances.
  pub count: u64,
  /// Total duration including child work.
  pub inclusive_ns: u64,
  /// Exclusive duration, available after complete nesting is reconciled.
  pub self_ns: Option<u64>,
}

/// Native draw timing support for the devices that submitted a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuDrawSupport {
  /// Device timing was disabled.
  Disabled,
  /// The adapter lacks the required timestamp features.
  Unsupported,
  /// The queue clock cannot convert timestamp differences to durations.
  InvalidPeriod,
  /// Draw timing is supported. This alone does not establish a measurement.
  Available,
  /// Devices reported different capabilities for the same pass label.
  Mixed,
}

/// Device results for one named pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassStatistics {
  /// Number of eligible draws beyond the per-submission budget.
  pub exhausted_draws: u64,
  /// Draw timing capability, or `None` without a detail request.
  pub draw_support: Option<GpuDrawSupport>,
  /// Number of valid durations.
  pub measured: u64,
  /// Sum of valid durations. Missing durations contribute no samples.
  pub total_ns: u64,
  /// Number of unavailable, invalid, dropped or expired results.
  pub missing: u64,
}

/// Device timing totals for a single one-based position in a named pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawStatistics {
  /// Count of valid durations.
  pub measured: u64,
  /// Accumulated nanoseconds across valid pairs.
  pub total_ns: u64,
  /// Number of invalid, lost or timed-out results at this position.
  pub missing: u64,
}

/// Requested storage assigned once to the innermost scope. Both identity
/// fields are absent for allocations without a registered active scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocationVolume<'a> {
  /// Subsystem owning the origin, even when its timing stream is disabled.
  pub stream: Option<ProfileStream>,
  /// Static label supplied by the application or engine.
  pub scope: Option<&'a str>,
  /// Successful requests, including each replacement once.
  pub allocations: u64,
  /// Requested allocation volume, independent of later releases.
  pub bytes: u64,
}

/// Heap requests observed during one session. A replacement contributes
/// one allocation and one release. Net bytes may be negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocationTotals {
  /// Successful requests, including zeroed and replacement allocations.
  pub allocations: u64,
  /// Requests that returned zero-filled storage.
  pub zeroed_allocations: u64,
  /// Successful changes to a live allocation's size.
  pub reallocations: u64,
  /// Successful releases including replaced layouts.
  pub frees: u64,
  /// Requested bytes allocated during capture.
  pub allocated_bytes: u64,
  /// Bytes released during capture, regardless of allocation time.
  pub freed_bytes: u64,
  /// Signed difference between allocated and freed bytes.
  pub net_bytes: i64,
  /// Requested bytes before recording setup, unknown on demand.
  pub starting_bytes: Option<u64>,
  /// Opening balance plus measured net bytes, excluding recorder setup.
  pub ending_bytes: Option<u64>,
  /// True if missing startup activity makes both absolute balances unknown.
  /// False with absent balances means startup accounting was disabled.
  pub startup_incomplete: bool,
  /// Operations bypassed during recursion or unavailable thread state.
  pub skipped: u64,
}

/// The last process query as of a snapshot's session time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessMemoryStatus {
  /// The worker has not yet completed its first query.
  Pending,
  /// This platform lacks a native measure.
  Unsupported,
  /// The query or worker failed. An earlier counter may still exist.
  Unavailable,
  /// The reading is at most one sampling interval old.
  Current,
  /// The last successful reading is older than one interval.
  Stale,
}

/// A process-wide measurement independent of allocator tracking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessMemory<'snapshot> {
  /// Platform-specific metric key, absent on unsupported platforms.
  pub measure: Option<&'snapshot str>,
  /// Minimum requested time between queries in nanoseconds.
  pub interval_ns: u64,
  /// Sample age at the end of this snapshot, absent without a reading.
  pub age_ns: Option<u64>,
  /// The native count, absent for pending, failed or unsupported queries.
  pub bytes: Option<u64>,
  /// Availability and freshness of the reported value.
  pub status: ProcessMemoryStatus,
}

/// An immutable view, independent of further recording and restarts.
///
/// Keep only the versions needed for display. Cloning shares this version.
/// The view retains aggregate values without pinning detailed events.
#[derive(Clone)]
pub struct ProfileSnapshot(pub(super) Arc<Snapshot>);

impl Profiler {
  /// Read the latest published measurements without waiting.
  ///
  /// # Returns
  /// A shared snapshot or `None` before publication, during replacement,
  /// or while readers hold three distinct older versions. Release an old
  /// version before retrying. A restart begins a new publication sequence.
  pub fn snapshot(&self) -> Option<ProfileSnapshot> {
    return self.snapshots.latest().map(ProfileSnapshot);
  }
}

/// Availability of the requested native stack stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationStackStatus {
  /// The verified walker is available.
  Available,
  /// Install a profiling allocator in the application to observe requests.
  MissingAllocator,
  /// The target does not have a verified allocator-safe walker.
  Unsupported,
}

/// A borrowed sample with raw addresses and optional symbols.
#[derive(Clone, Copy, Debug)]
pub struct AllocationStackSample<'a> {
  /// Zero-based ordinal among eligible requests.
  pub ordinal: u64,
  /// Requested bytes.
  pub bytes: u64,
  /// More frames were available than the configured depth.
  pub truncated: bool,
  /// Ordered stack frames borrowed from the retained sample.
  frames: &'a [lambda_profiler::StackFrame],
}

impl AllocationStackSample<'_> {
  /// Access native frames from innermost to outermost.
  ///
  /// # Returns
  /// An iterator of process-local addresses and optional descriptions.
  pub fn frames(&self) -> impl ExactSizeIterator<Item = (u64, Option<&str>)> {
    return self
      .frames
      .iter()
      .map(|frame| (frame.address, frame.symbol.as_deref()));
  }
}

/// Cumulative stack selection counts and immutable samples.
#[derive(Clone, Copy, Debug)]
pub struct AllocationStacks<'a> {
  /// Availability of the walker and installed allocator.
  pub status: AllocationStackStatus,
  /// Requests matching the size and scope filters outside audio callbacks.
  pub eligible: u64,
  /// Requests selected by the sampling rule.
  pub selected: u64,
  /// Requests excluded during real-time audio callbacks.
  pub excluded_audio: u64,
  /// Selected requests on unsupported targets.
  pub unsupported: u64,
  /// Attempts that produced no usable frames.
  pub failed: u64,
  /// Selected requests beyond the retention limit.
  pub dropped: u64,
  /// Operations skipped due to reentry.
  pub skipped: u64,
  /// Samples that exceeded the depth limit.
  pub truncated: u64,
  /// Frames with no symbol description.
  pub missing_symbols: u64,
  /// Shared samples borrowed for the lifetime of the snapshot view.
  samples: &'a [Arc<lambda_profiler::StackSample>],
}

impl AllocationStacks<'_> {
  /// Inspect successful walks without copying symbols.
  ///
  /// # Returns
  /// Samples in slot reservation order.
  pub fn samples(
    &self,
  ) -> impl ExactSizeIterator<Item = AllocationStackSample<'_>> {
    return self.samples.iter().map(|sample| AllocationStackSample {
      ordinal: sample.ordinal,
      bytes: sample.bytes,
      truncated: sample.truncated,
      frames: &sample.frames,
    });
  }
}

/// High-water marks and reserved bytes for the primary recorder buffers.
///
/// Queue peaks are sampled on the consumer. Byte counts cover fixed ring
/// cells and the active detail store, excluding labels, frozen copies, queued
/// writes, allocator overhead and device storage. They overlap process memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProfilerBuffers<'a> {
  /// Maximum records in each producer queue.
  pub queue_capacity: usize,
  /// Highest observed occupancy of each slot, including slot reuse.
  pub queue_peaks: &'a [usize],
  /// Storage for all producer queues, including unused slots.
  pub queue_bytes: u64,
  /// Record limit for manual detail, rolling history or one active segment.
  pub detail_capacity: usize,
  /// Most records held in the active detail store.
  pub detail_peak: usize,
  /// Largest reservation for active detail records.
  pub detail_bytes: u64,
}

impl ProfileSnapshot {
  /// Inspect recorder pressure without polling or borrowing producer queues.
  ///
  /// # Returns
  /// Cumulative statistics or None for recordings without buffer accounting.
  pub fn buffers(&self) -> Option<ProfilerBuffers<'_>> {
    let buffers = self.0.summary.buffers.as_ref()?;
    return Some(ProfilerBuffers {
      queue_capacity: buffers.queue_capacity,
      queue_peaks: &buffers.queue_peaks,
      queue_bytes: buffers.queue_bytes,
      detail_capacity: buffers.detail_capacity,
      detail_peak: buffers.detail_peak,
      detail_bytes: buffers.detail_bytes,
    });
  }

  /// Read allocation stack observations for the session.
  ///
  /// # Returns
  /// The cumulative report or `None` if the stream has no publication.
  pub fn allocation_stacks(&self) -> Option<AllocationStacks<'_>> {
    use lambda_profiler::StackStatus;
    let report = self.0.summary.allocation_stacks.as_ref()?;
    return Some(AllocationStacks {
      status: match report.status {
        StackStatus::Available => AllocationStackStatus::Available,
        StackStatus::MissingAllocator => {
          AllocationStackStatus::MissingAllocator
        }
        StackStatus::Unsupported => AllocationStackStatus::Unsupported,
      },
      eligible: report.eligible,
      selected: report.selected,
      excluded_audio: report.excluded_audio,
      unsupported: report.unsupported,
      failed: report.failed,
      dropped: report.dropped,
      skipped: report.skipped,
      truncated: report.truncated,
      missing_symbols: report.missing_symbols,
      samples: &report.samples,
    });
  }

  /// Inspect cumulative allocations by exclusive scope and subsystem.
  ///
  /// # Returns
  /// An iterator over nonempty groups or `None` when disabled. Inspect
  /// `dropped(ProfileStream::AllocationScopes)` for missed requests.
  ///
  /// # Errors
  /// Reports an unavailable allocator or a count outside the supported range.
  pub fn allocation_scopes(
    &self,
  ) -> Result<
    Option<impl Iterator<Item = AllocationVolume<'_>>>,
    super::ProfilerError,
  > {
    use lambda_profiler::AllocationReport;
    return match &self.0.summary.allocation_scopes {
      None => Ok(None),
      Some(AllocationReport::MissingAllocator) => {
        Err(super::ProfilerError::Recording(
          "install ProfilingAllocator to attribute allocations".into(),
        ))
      }
      Some(AllocationReport::Overflow) => Err(super::ProfilerError::Recording(
        "allocation scope counter overflow, record a shorter interval".into(),
      )),
      Some(AllocationReport::Measured { groups, .. }) => {
        Ok(Some(groups.iter().map(|group| {
          let stream = match group.stream {
            Some(Stream::Application) => Some(ProfileStream::Application),
            Some(Stream::Runtime) => Some(ProfileStream::Runtime),
            Some(Stream::Render) => Some(ProfileStream::Render),
            Some(Stream::Physics) => Some(ProfileStream::Physics),
            Some(Stream::Audio) => Some(ProfileStream::Audio),
            _ => None,
          };
          return AllocationVolume {
            stream,
            scope: group.scope.as_deref(),
            allocations: group.allocations,
            bytes: group.bytes,
          };
        })))
      }
    };
  }

  /// Read cumulative heap activity as of this publication.
  ///
  /// # Returns
  /// Exact observed counts or `None` if the session omitted allocation totals.
  /// Inspect `skipped` and stream gaps before relying on complete coverage.
  ///
  /// # Errors
  /// Reports a missing wrapper or a count outside the supported range.
  pub fn allocation_totals(
    &self,
  ) -> Result<Option<AllocationTotals>, super::ProfilerError> {
    return match self.0.summary.heap {
      None => Ok(None),
      Some(HeapReport::MissingAllocator) => Err(super::ProfilerError::Recording(
        "install ProfilingAllocator around the application's global allocator"
          .into(),
      )),
      Some(HeapReport::Overflow) => Err(super::ProfilerError::Recording(
        "heap counter overflow, record a shorter interval".into(),
      )),
      Some(HeapReport::Measured(totals)) => Ok(Some(AllocationTotals {
        allocations: totals.allocations,
        zeroed_allocations: totals.zeroed_allocations,
        reallocations: totals.reallocations,
        frees: totals.frees,
        allocated_bytes: totals.allocated_bytes,
        freed_bytes: totals.freed_bytes,
        net_bytes: totals.net_bytes,
        starting_bytes: totals.starting_bytes,
        ending_bytes: totals.ending_bytes,
        startup_incomplete: totals.startup_incomplete,
        skipped: totals.skipped,
      })),
    };
  }

  /// Read process memory without issuing a system call.
  ///
  /// # Returns
  /// The latest outcome or `None` if the session omitted process sampling.
  /// Stale samples retain their original byte count and age.
  pub fn process_memory(&self) -> Option<ProcessMemory<'_>> {
    let memory = self.0.summary.process_memory.as_ref()?;
    let age_ns = memory.age_ns(self.0.summary.elapsed_ns);
    let (status, bytes) = match memory.reading {
      ProcessReading::Pending => (ProcessMemoryStatus::Pending, None),
      ProcessReading::Unsupported => (ProcessMemoryStatus::Unsupported, None),
      ProcessReading::Unavailable { .. } => {
        (ProcessMemoryStatus::Unavailable, None)
      }
      ProcessReading::Sampled { bytes, .. } => {
        let status = if age_ns.is_some_and(|age| age > memory.interval_ns) {
          ProcessMemoryStatus::Stale
        } else {
          ProcessMemoryStatus::Current
        };
        (status, Some(bytes))
      }
    };
    return Some(ProcessMemory {
      measure: memory.measure.as_deref(),
      interval_ns: memory.interval_ns,
      age_ns,
      bytes,
      status,
    });
  }

  /// Identify the recording that produced this view.
  ///
  /// # Returns
  /// The numeric session identifier used in the saved summary.
  pub fn session_id(&self) -> u64 {
    return self.0.summary.session.0;
  }

  /// Identify skipped publications within one session.
  ///
  /// # Returns
  /// The publication number, starting at one.
  pub fn sequence(&self) -> u64 {
    return self.0.sequence;
  }

  /// Check whether the final device and scope reconciliation has finished.
  ///
  /// # Returns
  /// True for the final measurements. Wait on the completion for file status.
  pub fn is_final(&self) -> bool {
    return self.0.finalized;
  }

  /// Check whether submitted passes still await a terminal result.
  ///
  /// # Returns
  /// True when device totals are provisional at this publication.
  pub fn gpu_pending(&self) -> bool {
    return self.0.gpu_pending;
  }

  /// Locate a reporting window on the session clock.
  ///
  /// # Arguments
  /// - `window` - The interval to inspect.
  ///
  /// # Returns
  /// Start and end offsets in nanoseconds. Recent statistics count results
  /// processed during the interval, including deferred device completions.
  pub fn interval_ns(&self, window: SnapshotWindow) -> std::ops::Range<u64> {
    let start = match window {
      SnapshotWindow::Recent => self.0.recent.start_ns,
      SnapshotWindow::Cumulative => 0,
    };
    return start..self.0.summary.elapsed_ns;
  }

  /// Measure actual surface presentations per elapsed second.
  ///
  /// # Arguments
  /// - `window` - Recent publication or complete session.
  ///
  /// # Returns
  /// The presentation rate, including zero for measured updates without
  /// display work. Returns `None` when elapsed time or measurements are
  /// missing, or runtime losses could make the rate incomplete.
  pub fn presentation_rate(&self, window: SnapshotWindow) -> Option<f64> {
    let interval = self.interval_ns(window);
    if interval.is_empty() || self.dropped(ProfileStream::Runtime) != 0 {
      return None;
    }
    let count = self.counter("runtime.presentations", window)?.value;
    return Some(
      count * 1_000_000_000.0 / (interval.end - interval.start) as f64,
    );
  }

  /// Inspect coverage from session start through this publication.
  ///
  /// # Arguments
  /// - `stream` - Measurement source to inspect.
  ///
  /// # Returns
  /// Ordered intervals. Unselected streams have no enabled interval.
  pub fn coverage(
    &self,
    stream: ProfileStream,
  ) -> impl Iterator<Item = StreamInterval> + '_ {
    let selected = source(stream);
    return self
      .0
      .summary
      .coverage
      .iter()
      .filter(move |range| range.stream == selected)
      .map(|range| StreamInterval {
        start_ns: range.start_ns.0,
        end_ns: range.end_ns.0,
        status: match range.status {
          CoverageStatus::Complete => StreamStatus::Complete,
          CoverageStatus::Disabled => StreamStatus::Disabled,
          CoverageStatus::Unsupported => StreamStatus::Unsupported,
          CoverageStatus::Pending => StreamStatus::Pending,
          CoverageStatus::Sampled => StreamStatus::Sampled,
          CoverageStatus::Expired => StreamStatus::Expired,
          CoverageStatus::Lost => StreamStatus::Lost,
        },
      });
  }

  /// Read the size and completeness of a finished continuous recording.
  ///
  /// # Returns
  /// Final segment totals, or `None` during recording or in other modes.
  /// Use [`Self::dropped`] for live losses by stream.
  pub fn continuous_output(&self) -> Option<ContinuousOutput> {
    if !self.is_final() {
      return None;
    }
    let summary = &self.0.summary;
    let totals = summary.continuous?;
    return Some(ContinuousOutput {
      segments: summary.capture_count,
      records: totals.written,
      bytes: totals.bytes,
      dropped: totals.dropped,
      unsaved: totals.unsaved,
    });
  }

  /// Count rejected measurements across all threads.
  ///
  /// # Arguments
  /// - `stream` - Source to inspect.
  ///
  /// # Returns
  /// Total reported losses since session start.
  pub fn dropped(&self, stream: ProfileStream) -> u64 {
    return self
      .0
      .summary
      .gaps
      .iter()
      .filter(|gap| gap.stream == source(stream))
      .fold(0u64, |total, gap| total.saturating_add(gap.count));
  }

  /// Resolve a stable name only within this publication's own dictionary.
  ///
  /// # Arguments
  /// - `name` - Stable metric key to look up in this snapshot.
  ///
  /// # Returns
  /// The publication-local metric identifier, or `None` if the key is absent.
  fn metric(&self, name: &str) -> Option<MetricId> {
    return self
      .0
      .summary
      .metrics
      .iter()
      .find(|metric| metric.key == name)
      .map(|metric| metric.id);
  }

  /// Read an aggregate for a named counter.
  ///
  /// # Arguments
  /// - `name` - Registered counter label.
  /// - `window` - Reporting interval.
  ///
  /// # Returns
  /// The aggregate or `None` when the interval contains no samples.
  pub fn counter(
    &self,
    name: &str,
    window: SnapshotWindow,
  ) -> Option<CounterStatistics> {
    let metric = self.metric(name)?;
    let values = match window {
      SnapshotWindow::Recent => &self.0.recent.counters,
      SnapshotWindow::Cumulative => &self.0.summary.counters,
    };
    let value = values.iter().find(|value| value.metric == metric)?;
    return Some(CounterStatistics {
      samples: value.samples,
      value: value.value,
    });
  }

  /// Read timing totals for a named scope.
  ///
  /// # Arguments
  /// - `name` - Scope label.
  /// - `window` - Reporting interval.
  ///
  /// # Returns
  /// Totals or `None` when no completed scope is available.
  pub fn scope(
    &self,
    name: &str,
    window: SnapshotWindow,
  ) -> Option<ScopeStatistics> {
    let metric = self.metric(name)?;
    let values = match window {
      SnapshotWindow::Recent => &self.0.recent.scopes,
      SnapshotWindow::Cumulative => &self.0.summary.scopes,
    };
    let value = values.iter().find(|value| value.metric == metric)?;
    return Some(ScopeStatistics {
      count: value.count,
      inclusive_ns: value.inclusive_ns,
      self_ns: value.self_ns,
    });
  }

  /// Read device timings for a pass independently of host elapsed time.
  ///
  /// # Arguments
  /// - `name` - Pass label.
  /// - `window` - Reporting interval.
  ///
  /// # Returns
  /// Resolved outcomes or `None` if no result has arrived.
  pub fn gpu_pass(
    &self,
    name: &str,
    window: SnapshotWindow,
  ) -> Option<PassStatistics> {
    let values = match window {
      SnapshotWindow::Recent => &self.0.recent.gpu,
      SnapshotWindow::Cumulative => &self.0.summary.gpu,
    };
    let value = values.get(name)?;
    use lambda_profiler::DrawSupport;
    return Some(PassStatistics {
      exhausted_draws: value.exhausted_draws,
      draw_support: value.draw_support.map(|support| match support {
        DrawSupport::Disabled => GpuDrawSupport::Disabled,
        DrawSupport::Unsupported => GpuDrawSupport::Unsupported,
        DrawSupport::InvalidPeriod => GpuDrawSupport::InvalidPeriod,
        DrawSupport::Available => GpuDrawSupport::Available,
        DrawSupport::Mixed => GpuDrawSupport::Mixed,
      }),
      measured: value.measured,
      total_ns: value.total_ns,
      missing: value.disabled
        + value.unsupported
        + value.exhausted
        + value.invalid
        + value.lost
        + value.timed_out,
    });
  }

  /// Inspect one draw position across passes with the same label.
  ///
  /// # Arguments
  /// - `name` - Original pass label.
  /// - `draw` - One-based index among nonempty draws after validation.
  /// - `window` - Current publication or cumulative measurement interval.
  ///
  /// # Returns
  /// Recorded totals or `None` if this position has no results.
  pub fn gpu_draw(
    &self,
    name: &str,
    draw: u32,
    window: SnapshotWindow,
  ) -> Option<DrawStatistics> {
    let values = match window {
      SnapshotWindow::Recent => &self.0.recent.gpu,
      SnapshotWindow::Cumulative => &self.0.summary.gpu,
    };
    let sample = values.get(name)?.draws.get(&draw)?;
    return Some(DrawStatistics {
      measured: sample.measured,
      total_ns: sample.total_ns,
      missing: sample.missing,
    });
  }
}

/// Translate the public selection without exposing the recorder crate.
///
/// # Arguments
/// - `stream` - Stream selected through the application API.
///
/// # Returns
/// The corresponding stream identity used by the recorder.
pub(super) fn source(stream: ProfileStream) -> Stream {
  return match stream {
    ProfileStream::Application => Stream::Application,
    ProfileStream::Runtime => Stream::Runtime,
    ProfileStream::Render => Stream::Render,
    ProfileStream::Gpu => Stream::Gpu,
    ProfileStream::Physics => Stream::Physics,
    ProfileStream::Audio => Stream::Audio,
    ProfileStream::Resources => Stream::Resources,
    ProfileStream::Allocations => Stream::Allocations,
    ProfileStream::AllocationScopes => Stream::AllocationScopes,
    ProfileStream::AllocationStacks => Stream::AllocationStacks,
  };
}
