//! Versioned summary input for offline analysis and application history.

use std::{
  collections::{
    BTreeMap,
    HashMap,
    HashSet,
  },
  error::Error,
  fmt,
  io::{
    self,
    Read,
  },
  sync::Arc,
};

use serde::{
  Deserialize,
  Serialize,
};

use crate::{
  Aggregation,
  Coverage,
  Gap,
  MetricDefinition,
  MetricId,
  MetricKind,
  ScopeTotals,
  SessionId,
  Stream,
};

/// File format understood by the summary reader.
pub const SUMMARY_VERSION: u32 = 1;

/// A summary is a bounded overview, separate from detailed captures.
pub(crate) const MAXIMUM_SUMMARY_BYTES: u64 = 16 * 1024 * 1024;

/// An invalid measurement or an unreadable summary.
#[derive(Debug)]
pub enum SummaryError {
  /// Reading the source failed.
  Input(io::Error),
  /// The JSON payload is malformed or missing required fields.
  Decode(serde_json::Error),
  /// This file requires a different reader version.
  UnsupportedVersion(u32),
  /// The data violates a measurement invariant.
  Invalid(String),
}

impl fmt::Display for SummaryError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::Input(error) => write!(formatter, "cannot read summary: {error}"),
      Self::Decode(error) => write!(formatter, "invalid summary: {error}"),
      Self::UnsupportedVersion(version) => write!(
        formatter,
        "unsupported summary version {version}, expected {SUMMARY_VERSION}"
      ),
      Self::Invalid(message) => formatter.write_str(message),
    };
  }
}

impl Error for SummaryError {
  fn source(&self) -> Option<&(dyn Error + 'static)> {
    return match self {
      Self::Input(error) => Some(error),
      Self::Decode(error) => Some(error),
      _ => None,
    };
  }
}

/// Read the version before interpreting any version-specific fields.
#[derive(Deserialize)]
struct Header {
  /// Format revision checked before loading the remaining summary.
  version: u32,
}

/// A counter's aggregate and number of observations in the summary.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct CounterValue {
  /// Dictionary entry holding the counter's unit and aggregation rule.
  pub metric: MetricId,
  /// Number of measurements contributing to the result.
  pub samples: u64,
  /// Aggregated value. Unobserved counters have no summary entry.
  pub value: f64,
}

/// Device capability reported independently of any draw measurements.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawSupport {
  /// Device timestamps were explicitly disabled.
  Disabled,
  /// The adapter cannot measure work inside a pass.
  Unsupported,
  /// The timestamp clock has no usable conversion factor.
  InvalidPeriod,
  /// The feature was negotiated. Individual timings require valid pairs.
  Available,
  /// The same label received different capability reports.
  Mixed,
}

/// Maximum number of individually timed draws per submission.
pub const DRAW_LIMIT: u32 = 64;

/// Measurements for one draw position under a pass label.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct DrawTotals {
  /// Number of valid timestamp pairs.
  pub measured: u64,
  /// Sum of valid device durations in nanoseconds.
  pub total_ns: u64,
  /// Missing or invalid results at this position.
  pub missing: u64,
}

/// Omit the overflow field for passes with complete draw coverage.
///
/// # Arguments
/// - `count` - Number of draws that exceeded the query budget.
///
/// # Returns
/// True when no overflow needs to be serialized.
fn is_zero(count: &u64) -> bool {
  return *count == 0;
}

/// Final pass totals grouped by render pass label.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct GpuTotals {
  /// Optional detail grouped by one-based draw number.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub draws: BTreeMap<u32, DrawTotals>,
  /// Number of encoded draws beyond the device query budget.
  #[serde(default, skip_serializing_if = "is_zero")]
  pub exhausted_draws: u64,
  /// Negotiated capability when requested. Older sessions omit this field.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub draw_support: Option<DrawSupport>,
  /// Number of valid durations.
  pub measured: u64,
  /// Sum of valid durations, independent of host frame time.
  pub total_ns: u64,
  /// Passes with device timing disabled.
  pub disabled: u64,
  /// Passes on unsupported hardware.
  pub unsupported: u64,
  /// Passes skipped because query storage was full.
  pub exhausted: u64,
  /// Invalid timestamp pairs or periods.
  pub invalid: u64,
  /// Device or mapping failures.
  pub lost: u64,
  /// Results missing when the final drain expired.
  pub timed_out: u64,
}

/// Measurements processed since the previous publication.
///
/// Intervals use consumer publication times. A delayed pass contributes
/// once when resolved and keeps its original identifiers in the trace.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Recent {
  /// Publication number within this session.
  pub sequence: u64,
  /// Start of this collection interval in session nanoseconds.
  pub start_ns: u64,
  /// Counters using the same aggregation rules as the full session.
  pub counters: Vec<CounterValue>,
  /// Inclusive timings of scopes completed in this interval.
  pub scopes: Vec<ScopeTotals>,
  /// Device results received in this interval.
  pub gpu: BTreeMap<String, GpuTotals>,
}

/// Settings and workload identity captured once at recording setup.
/// Missing application-supplied context remains unknown.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct SessionMetadata {
  /// Application build identifier or revision.
  pub build: Option<String>,
  /// Stable scene, benchmark or workload name.
  pub workload: Option<String>,
  /// Processor and device description supplied by the application.
  pub hardware: Option<String>,
  /// Native operating system and architecture.
  pub platform: String,
  /// Initial render width and height in physical pixels.
  pub resolution: Option<[u32; 2]>,
  /// Presentation policy when a surface is in use.
  pub presentation: Option<String>,
  /// Recording strategy selected before startup.
  pub mode: String,
  /// Timestamp unit of the native session.
  pub time_unit: String,
  /// Selected standard streams.
  pub streams: Vec<Stream>,
  /// Selected detailed streams.
  pub detail: Vec<Stream>,
  /// Thread registration capacity.
  pub threads: usize,
  /// Ring size per producer.
  pub capacity: usize,
  /// Detail retention limit.
  pub max_events: usize,
  /// Rolling history in nanoseconds.
  pub history_ns: Option<u64>,
  /// Maximum rolling storage in bytes.
  pub history_bytes: Option<usize>,
  /// Automatic trigger threshold.
  pub threshold_ns: Option<u64>,
  /// Capture duration following a trigger.
  pub tail_ns: Option<u64>,
}

/// Occupancy and reserved storage of the recorder's primary buffers.
/// Byte counts exclude referenced labels, writer jobs and device memory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RecorderBuffers {
  /// Entries per producer ring.
  pub queue_capacity: usize,
  /// Highest sampled occupancy per slot, including reuse across workers.
  pub queue_peaks: Vec<usize>,
  /// Reserved storage for all ring cells, including idle slots.
  pub queue_bytes: u64,
  /// Maximum records in manual detail, rolling history or one active batch.
  pub detail_capacity: usize,
  /// Largest number of records held in that buffer.
  pub detail_peak: usize,
  /// Peak storage reserved for that buffer's entries.
  pub detail_bytes: u64,
}

/// Session metadata and cumulative measurements independent of event storage.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Summary {
  /// Absent when reopening recordings made before buffer accounting.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub buffers: Option<RecorderBuffers>,
  /// Format revision of this summary.
  pub version: u32,
  /// Recording that owns every local identifier.
  pub session: SessionId,
  /// Wall duration on the monotonic session clock, including observed waits.
  pub elapsed_ns: u64,
  /// Optional for original version-one sessions.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub metadata: Option<SessionMetadata>,
  /// Distribution and peak data independent of detailed events.
  #[serde(default)]
  pub frames: crate::FrameHistory,
  /// Writer limits and accounting for continuous mode.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub continuous: Option<crate::SegmentStatistics>,
  /// Number of completed detail files at publication.
  #[serde(default)]
  pub capture_count: usize,
  /// Last publication window when a live reader was attached.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub last_publication: Option<Arc<Recent>>,
  /// Metric definitions in registration order.
  pub metrics: Vec<MetricDefinition>,
  /// Intervals describing stream availability.
  pub coverage: Vec<Coverage>,
  /// Per-thread loss counts, absent in early version-one summaries.
  #[serde(default)]
  pub gaps: Vec<Gap>,
  /// Measurements aggregated by scope definition.
  pub scopes: Vec<ScopeTotals>,
  /// Observed counters in metric order.
  #[serde(default)]
  pub counters: Vec<CounterValue>,
  /// Requested heap activity. Disabled sessions and older files omit it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub heap: Option<crate::HeapReport>,
  /// Exclusive allocation volume by subsystem and static scope name.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub allocation_scopes: Option<crate::AllocationReport>,
  /// Bounded local stack observations and coverage of selected requests.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub allocation_stacks: Option<crate::StackReport>,
  /// Latest process sample and policy, absent when sampling was disabled.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub process_memory: Option<crate::ProcessMemory>,
  /// Device durations and unavailable results by pass name.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub gpu: BTreeMap<String, GpuTotals>,
}

impl Summary {
  /// Read and validate a summary without opening capture data.
  ///
  /// # Arguments
  /// - `source` - A finite JSON stream of at most 16 MiB.
  ///
  /// # Returns
  /// The supported summary with checked definitions, coverage, and totals.
  ///
  /// # Errors
  /// Returns a source, decoding, version, or measurement validation error.
  pub fn read(source: impl Read) -> Result<Self, SummaryError> {
    let mut bytes = Vec::new();
    source
      .take(MAXIMUM_SUMMARY_BYTES + 1)
      .read_to_end(&mut bytes)
      .map_err(SummaryError::Input)?;
    if bytes.len() as u64 > MAXIMUM_SUMMARY_BYTES {
      return Err(SummaryError::Invalid(
        "summary exceeds the 16 MiB input limit".into(),
      ));
    }
    let header: Header =
      serde_json::from_slice(&bytes).map_err(SummaryError::Decode)?;
    if header.version != SUMMARY_VERSION {
      return Err(SummaryError::UnsupportedVersion(header.version));
    }
    let summary: Self =
      serde_json::from_slice(&bytes).map_err(SummaryError::Decode)?;
    summary.validate()?;
    return Ok(summary);
  }

  /// Check dictionary uniqueness and all references before aggregation.
  ///
  /// # Returns
  /// Success if the summary and its referenced measurements are internally
  /// consistent.
  ///
  /// # Errors
  /// Reports invalid metadata, coverage, timing, dictionary entries or
  /// aggregate references.
  pub(crate) fn validate(&self) -> Result<(), SummaryError> {
    if self.capture_count > crate::session::INDEX_LIMIT
      || self.continuous.is_some_and(|statistics| {
        !(1..=crate::segment::MAX_RECORDS).contains(&statistics.capacity)
          || statistics.queue_capacity == 0
          || statistics
            .byte_limit
            .is_some_and(|limit| limit == 0 || statistics.bytes > limit)
      })
    {
      return Err(SummaryError::Invalid(
        "invalid continuous capacity or byte limit".into(),
      ));
    }
    if !self.frames.valid(self.elapsed_ns) {
      return Err(SummaryError::Invalid(
        "invalid frame trend range or distribution".into(),
      ));
    }

    if self.metadata.as_ref().is_some_and(|settings| {
      settings.time_unit != "ns"
        || settings.threads == 0
        || settings.capacity == 0
        || settings.max_events == 0
    }) || self.last_publication.as_ref().is_some_and(|recent| {
      recent.start_ns > self.elapsed_ns || recent.sequence == 0
    }) {
      return Err(SummaryError::Invalid(
        "invalid session settings or publication".into(),
      ));
    }

    if let Some(buffers) = &self.buffers {
      if buffers.queue_peaks.is_empty()
        || buffers.queue_peaks.len() > 4096
        || buffers.queue_capacity == 0
        || buffers.queue_bytes == 0
        || buffers.detail_bytes == 0
        || buffers.detail_capacity == 0
        || buffers.detail_peak > buffers.detail_capacity
        || buffers
          .queue_peaks
          .iter()
          .any(|&peak| peak > buffers.queue_capacity)
        || self.metadata.as_ref().is_none_or(|settings| {
          settings.capacity != buffers.queue_capacity
            || settings.threads != buffers.queue_peaks.len()
            || settings.max_events < buffers.detail_capacity
        })
      {
        return Err(SummaryError::Invalid(
          "invalid recorder buffer statistics".into(),
        ));
      }
    }

    if self
      .process_memory
      .as_ref()
      .is_some_and(|memory| !memory.valid(self.elapsed_ns))
    {
      return Err(SummaryError::Invalid(
        "invalid process memory sample or interval".into(),
      ));
    }
    if self
      .allocation_scopes
      .as_ref()
      .is_some_and(|report| !report.valid())
    {
      return Err(SummaryError::Invalid(
        "invalid allocation scope groups".into(),
      ));
    }

    if self
      .allocation_stacks
      .as_ref()
      .is_some_and(|report| !report.valid())
    {
      return Err(SummaryError::Invalid(
        "invalid allocation stack coverage".into(),
      ));
    }

    if let Some(crate::HeapReport::Measured(totals)) = self.heap {
      if !totals.valid() {
        return Err(SummaryError::Invalid("inconsistent heap totals".into()));
      }
    }

    let mut definitions = HashMap::new();
    let mut names = HashSet::new();
    for metric in &self.metrics {
      if metric.key.trim().is_empty()
        || metric.unit.trim().is_empty()
        || !names.insert(metric.key.as_str())
        || definitions.insert(metric.id, metric.kind).is_some()
      {
        return Err(SummaryError::Invalid(format!(
          "empty or conflicting metric definition for {:?} ({})",
          metric.id, metric.key
        )));
      }
      if metric.kind == MetricKind::Scope
        && (metric.unit != "ns" || metric.aggregation != Aggregation::Sum)
      {
        return Err(SummaryError::Invalid(format!(
          "scope {} requires summed nanoseconds, found {:?} {}",
          metric.key, metric.aggregation, metric.unit
        )));
      }
    }

    for (label, totals) in &self.gpu {
      if label.trim().is_empty()
        || label.len() > 256
        || (totals.measured == 0) != (totals.total_ns == 0)
        || totals.total_ns < totals.measured
        || ((!totals.draws.is_empty() || totals.exhausted_draws != 0)
          && !matches!(
            totals.draw_support,
            Some(DrawSupport::Available | DrawSupport::Mixed)
          ))
        || totals.draws.iter().any(|(draw, value)| {
          !(1..=DRAW_LIMIT).contains(draw)
            || (value.measured == 0) != (value.total_ns == 0)
            || value.total_ns < value.measured
        })
      {
        return Err(SummaryError::Invalid(format!(
          "invalid pass totals for {label}"
        )));
      }
    }

    for range in &self.coverage {
      if range.start_ns > range.end_ns || range.end_ns.0 > self.elapsed_ns {
        return Err(SummaryError::Invalid(format!(
          "invalid coverage range for {:?}",
          range.stream
        )));
      }
    }

    for gap in &self.gaps {
      if gap.count == 0 || gap.first > gap.last || gap.last.0 >= self.elapsed_ns
      {
        return Err(SummaryError::Invalid(format!(
          "invalid loss count or timestamps for {:?}",
          gap.thread
        )));
      }
    }

    let mut seen = HashSet::new();
    for counter in &self.counters {
      if definitions.get(&counter.metric) != Some(&MetricKind::Counter)
        || !seen.insert(counter.metric)
        || counter.samples == 0
        || !counter.value.is_finite()
      {
        return Err(SummaryError::Invalid(format!(
          "invalid counter summary for {:?}",
          counter.metric
        )));
      }
    }

    for scope in &self.scopes {
      if definitions.get(&scope.metric) != Some(&MetricKind::Scope)
        || !seen.insert(scope.metric)
        || scope.count == 0
        || scope.self_ns.is_some_and(|time| time > scope.inclusive_ns)
      {
        return Err(SummaryError::Invalid(format!(
          "unknown, duplicate, or inconsistent scope total for {:?}",
          scope.metric
        )));
      }
    }

    return Ok(());
  }
}
