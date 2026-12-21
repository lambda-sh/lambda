//! Read the same measurements during play and after a session ends.

use std::{
  path::Path,
  sync::Arc,
};

use super::{
  ProfileSnapshot,
  ProfilerError,
  SessionContext,
};

/// The original identity and duration of a slow frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePeak {
  /// Update number within the session.
  pub frame: u64,
  /// End of the interval on the session clock.
  pub end_ns: u64,
  /// Exact elapsed nanoseconds.
  pub duration_ns: u64,
}

/// Translate a retained peak without exposing recorder types.
///
/// # Arguments
/// - `source` - Peak from the session histogram.
///
/// # Returns
/// The frame identity, timing and duration in the public representation.
fn peak(source: lambda_profiler::FramePeak) -> FramePeak {
  return FramePeak {
    frame: source.frame.0,
    end_ns: source.end_ns.0,
    duration_ns: source.duration_ns,
  };
}

/// A nearest-rank duration over observed complete intervals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePercentile {
  /// Frame time in nanoseconds.
  pub duration_ns: u64,
  /// True for a compacted estimate with at most 0.2% relative error.
  pub estimated: bool,
}

/// Translate a percentile while retaining its approximation status.
///
/// # Arguments
/// - `source` - Duration selected from the saved distribution.
///
/// # Returns
/// The corresponding public frame percentile.
fn percentile(source: lambda_profiler::Percentile) -> FramePercentile {
  return FramePercentile {
    duration_ns: source.duration_ns,
    estimated: source.estimated,
  };
}

/// A time range for graphing frame durations, including its exact peak.
pub struct FrameTrend<'a>(&'a lambda_profiler::FrameBucket);

impl FrameTrend<'_> {
  /// Locate the graph bucket on the session clock.
  ///
  /// # Returns
  /// A half-open nanosecond range to intersect with snapshot coverage.
  pub fn range(&self) -> std::ops::Range<u64> {
    return self.0.start_ns.0..self.0.end_ns.0;
  }

  /// Count intervals contributing to the bucket.
  ///
  /// # Returns
  /// The number of measured complete intervals.
  pub fn count(&self) -> u64 {
    return self.0.count;
  }

  /// Locate the actual slowest update.
  ///
  /// # Returns
  /// The exact peak and its original frame number.
  pub fn peak(&self) -> FramePeak {
    return peak(self.0.peak);
  }

  /// Read an observed frame percentile within this range.
  ///
  /// # Arguments
  /// - `rank` - Percentile from 1 through 100.
  ///
  /// # Returns
  /// A value and its precision, or `None` for an invalid rank.
  pub fn percentile(&self, rank: u8) -> Option<FramePercentile> {
    return self.0.percentile(rank).map(percentile);
  }
}

impl ProfileSnapshot {
  /// Read the application context attached to the session.
  ///
  /// # Returns
  /// The labels and display settings, absent for legacy summaries.
  pub fn session_context(&self) -> Option<SessionContext> {
    let metadata = self.0.summary.metadata.as_ref()?;
    return Some(SessionContext {
      build: metadata.build.clone(),
      workload: metadata.workload.clone(),
      hardware: metadata.hardware.clone(),
      resolution: metadata.resolution,
      presentation: metadata.presentation.clone(),
    });
  }

  /// Read the measured frame history without loading detailed captures.
  ///
  /// # Returns
  /// Chronological buckets of observed complete update intervals.
  pub fn frame_trends(&self) -> impl ExactSizeIterator<Item = FrameTrend<'_>> {
    return self.0.summary.frames.buckets().map(FrameTrend);
  }

  /// Find the slowest interval in this recording.
  ///
  /// # Returns
  /// The exact peak, or `None` before a complete interval.
  pub fn frame_peak(&self) -> Option<FramePeak> {
    return self.0.summary.frames.peak().map(peak);
  }

  /// Query combined frame times on the reader thread.
  ///
  /// # Arguments
  /// - `rank` - Percentile from 1 through 100.
  ///
  /// # Returns
  /// A value with precision or `None` for an empty history or invalid rank.
  pub fn frame_percentile(&self, rank: u8) -> Option<FramePercentile> {
    return self.0.summary.frames.percentile(rank).map(percentile);
  }
}

/// One host event linked to an inspected update.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameEvent {
  /// Queue identity shared with pass and draw timings.
  pub submission: Option<u64>,
  /// Surface handoff identity, absent on offscreen work.
  pub presentation: Option<u64>,
  /// Stable metric name.
  pub name: String,
  /// Original thread number.
  pub thread: u64,
  /// Component instance when the event belongs to a component.
  pub component: Option<u64>,
  /// Entry time for scopes or observation time for counters and markers.
  pub time_ns: u64,
  /// Scope duration, absent for a marker or a counter.
  pub duration_ns: Option<u64>,
  /// Counter value, absent for a marker or a scope.
  pub value: Option<f64>,
}

/// Device work linked to the inspected update without inventing CPU times.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramePass {
  /// Number of eligible draws beyond query capacity.
  pub exhausted_draws: u64,
  /// Pass label.
  pub label: String,
  /// Originating queue submission.
  pub submission: u64,
  /// One-based pass identifier in that submission.
  pub pass: u64,
  /// Device measurement status.
  pub status: String,
  /// Device duration when available.
  pub duration_ns: Option<u64>,
}

/// One device result in the frame, linked to its submitted parent pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDraw {
  /// Original pass label.
  pub label: String,
  /// Queue submission within this session.
  pub submission: u64,
  /// One-based pass ordinal within the submission.
  pub pass: u64,
  /// One-based draw ordinal within this pass.
  pub draw: u64,
  /// Terminal result, including invalid or timed-out pairs.
  pub status: String,
  /// Device duration only when measured.
  pub duration_ns: Option<u64>,
}

/// Details available for a specific session and update.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameInspection {
  /// Recording identity.
  pub session: u64,
  /// Original frame identifier.
  pub frame: u64,
  /// The saved peak when this frame was the slowest in a graph bucket.
  pub peak: Option<FramePeak>,
  /// Whether any linked detail survives in the local files.
  pub detail_available: bool,
  /// Component scopes, counters and markers.
  pub events: Vec<FrameEvent>,
  /// Device results, including late pass timings.
  pub passes: Vec<FramePass>,
  /// Retained per-draw details. Older recordings have no draw entries.
  pub draws: Vec<FrameDraw>,
}

/// Offline reader for a finalized local recording.
pub struct SessionReader(lambda_profiler::SessionReader);

/// Convert a reader failure to the public profiler error type.
///
/// # Arguments
/// - `error` - Reader diagnostic with the artifact location.
///
/// # Returns
/// A recording error retaining the original diagnostic.
fn failure(error: lambda_profiler::ReadError) -> ProfilerError {
  return ProfilerError::Recording(error.to_string());
}

impl SessionReader {
  /// Open a local recording without initializing a device or recorder.
  ///
  /// # Arguments
  /// - `directory` - Session directory returned by a completed recording.
  ///
  /// # Returns
  /// A reader of the validated session summary and index.
  ///
  /// # Errors
  /// Reports the file and reason for invalid or unavailable metadata.
  pub fn open(directory: impl AsRef<Path>) -> Result<Self, ProfilerError> {
    return lambda_profiler::SessionReader::open(directory)
      .map(Self)
      .map_err(failure);
  }

  /// Reopen the last publication for the same queries used during play.
  ///
  /// # Returns
  /// A finalized snapshot. Sessions without live publication have sequence
  /// zero and an empty recent window.
  pub fn snapshot(&self) -> ProfileSnapshot {
    let summary = self.0.summary().clone();
    let recent =
      summary
        .last_publication
        .as_deref()
        .cloned()
        .unwrap_or_else(|| lambda_profiler::Recent {
          start_ns: summary.elapsed_ns,
          ..Default::default()
        });
    return ProfileSnapshot(Arc::new(lambda_profiler::recording::Snapshot {
      sequence: recent.sequence,
      finalized: true,
      gpu_pending: false,
      summary,
      recent,
    }));
  }

  /// Recompute an exact percentile from complete trace detail.
  ///
  /// # Arguments
  /// - `rank` - A percentile from 1 through 100.
  ///
  /// # Returns
  /// Nanoseconds, or `None` for missing data or invalid ranks.
  ///
  /// # Errors
  /// Reports malformed or inconsistent detail files.
  pub fn exact_frame_percentile(
    &self,
    rank: u8,
  ) -> Result<Option<u64>, ProfilerError> {
    return self.0.exact_percentile(rank).map_err(failure);
  }

  /// Inspect retained events for one update.
  ///
  /// # Arguments
  /// - `session` - Session identity from the selected snapshot.
  /// - `frame` - Original update number in that session.
  ///
  /// # Returns
  /// Host events and device results, or a summary-only result after eviction.
  ///
  /// # Errors
  /// Reports an incorrect session or unreadable capture with its location.
  pub fn frame(
    &self,
    session: u64,
    frame: u64,
  ) -> Result<FrameInspection, ProfilerError> {
    let detail = self
      .0
      .frame(
        lambda_profiler::SessionId(session),
        lambda_profiler::FrameId(frame),
      )
      .map_err(failure)?;
    return Ok(inspection(detail));
  }

  /// Recover verified continuous segments after an interrupted recording.
  ///
  /// # Arguments
  /// - `directory` - Path to the session, even if its index is stale.
  ///
  /// # Returns
  /// A read-only view of the surviving detail with explicit diagnostics.
  ///
  /// # Errors
  /// Reports an unreadable directory or an unidentified recording.
  pub fn recover(
    directory: impl AsRef<Path>,
  ) -> Result<RecoveredSession, ProfilerError> {
    return lambda_profiler::SessionReader::recover(directory)
      .map(RecoveredSession)
      .map_err(failure);
  }
}

/// A partial recording. Recovery never overwrites the original files.
pub struct RecoveredSession(lambda_profiler::RecoveredSession);

impl RecoveredSession {
  /// Identify the session shared by all recovered segments.
  ///
  /// # Returns
  /// The original session identifier.
  pub fn session_id(&self) -> u64 {
    return self.0.index().session.0;
  }

  /// Inspect the last verified segment in file order.
  ///
  /// # Returns
  /// Its half-open nanosecond range or `None` when no segment survived.
  pub fn last_saved(&self) -> Option<std::ops::Range<u64>> {
    return self.0.last_saved();
  }

  /// List gaps and skipped files.
  ///
  /// # Returns
  /// Readable diagnostics including paths and known offsets.
  pub fn issues(&self) -> impl Iterator<Item = String> + '_ {
    return self.0.issues().iter().map(ToString::to_string);
  }

  /// Inspect the surviving detail for an update.
  ///
  /// # Arguments
  /// - `frame` - Original frame number within this recording.
  ///
  /// # Returns
  /// The available observations. Consult [`Self::issues`] for gaps.
  ///
  /// # Errors
  /// Reports an unreadable or changed file.
  pub fn frame(&self, frame: u64) -> Result<FrameInspection, ProfilerError> {
    return self
      .0
      .frame(lambda_profiler::FrameId(frame))
      .map(inspection)
      .map_err(failure);
  }
}

/// Keep the public representation consistent across finalized
/// and recovered files.
///
/// # Arguments
/// - `detail` - Frame detail decoded by the shared reader.
///
/// # Returns
/// Public frame data preserving peak measurements and the availability of
/// retained detail.
fn inspection(detail: lambda_profiler::FrameDetail) -> FrameInspection {
  let session = detail.session.0;
  let frame = detail.frame.0;
  let detail_available = detail.available();

  let mut events = Vec::new();
  for entry in detail.events {
    let links = &entry["lambda"];
    let time_ns = links["start_ns"]
      .as_u64()
      .or_else(|| links["end_ns"].as_u64())
      .unwrap_or_else(|| {
        (entry["ts"].as_f64().unwrap_or_default() * 1000.0).round() as u64
      });
    let duration_ns = if let Some(start) = links["start_ns"].as_u64() {
      links["end_ns"]
        .as_u64()
        .and_then(|end| end.checked_sub(start))
    } else {
      entry["dur"]
        .as_f64()
        .map(|duration| (duration * 1000.0).round() as u64)
    };
    events.push(FrameEvent {
      submission: links["submission"].as_u64(),
      presentation: links["presentation"].as_u64(),
      name: entry["name"].as_str().unwrap_or_default().into(),
      thread: entry["tid"].as_u64().unwrap_or_default(),
      component: links["component"].as_u64(),
      time_ns,
      duration_ns,
      value: entry["args"]["value"].as_f64(),
    });
  }

  let passes = detail
    .passes
    .iter()
    .map(|entry| FramePass {
      exhausted_draws: entry["exhausted_draws"].as_u64().unwrap_or_default(),
      label: entry["label"].as_str().unwrap_or_default().into(),
      submission: entry["submission"].as_u64().unwrap_or_default(),
      pass: entry["pass"].as_u64().unwrap_or_default(),
      status: entry["status"].as_str().unwrap_or_default().into(),
      duration_ns: entry["duration_ns"].as_u64(),
    })
    .collect();

  let draws = detail
    .draws
    .iter()
    .map(|entry| FrameDraw {
      label: entry["label"].as_str().unwrap_or_default().into(),
      submission: entry["submission"].as_u64().unwrap_or_default(),
      pass: entry["pass"].as_u64().unwrap_or_default(),
      draw: entry["draw"].as_u64().unwrap_or_default(),
      status: entry["status"].as_str().unwrap_or_default().into(),
      duration_ns: entry["duration_ns"].as_u64(),
    })
    .collect();

  return FrameInspection {
    draws,
    session,
    frame,
    peak: detail.peak.map(peak),
    detail_available,
    events,
    passes,
  };
}

/// A portable performance reference loaded without a runtime or window.
pub struct PerformanceBaseline(lambda_profiler::Baseline);

/// A difference between equivalent measurements from two runs.
#[derive(Clone, Debug, PartialEq)]
pub struct PerformanceChange {
  /// Stable metric key.
  pub key: String,
  /// Aggregate within this metric.
  pub statistic: String,
  /// Unit shared by both measurements.
  pub unit: String,
  /// Reference measurement.
  pub previous: f64,
  /// Value in the current snapshot.
  pub current: f64,
  /// Current value minus the reference.
  pub change: f64,
  /// Relative change, absent for a zero reference.
  pub percent: Option<f64>,
  /// Whether either duration is a compacted estimate.
  pub estimated: bool,
}

/// Measurements and diagnostics for a live or reopened snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct PerformanceComparison {
  /// Values matched by metric definition.
  pub changes: Vec<PerformanceChange>,
  /// Context differences such as a build change.
  pub warnings: Vec<String>,
  /// Missing or incompatible data that fails strict validation.
  pub errors: Vec<String>,
}

impl PerformanceBaseline {
  /// Load a portable JSON baseline independently of its original session.
  ///
  /// # Arguments
  /// - `path` - File produced by `lambda-profile baseline`.
  ///
  /// # Returns
  /// A reference suitable for comparing multiple snapshots.
  ///
  /// # Errors
  /// Identifies unreadable, invalid or unsupported files.
  pub fn open(path: impl AsRef<Path>) -> Result<Self, ProfilerError> {
    let path = path.as_ref();
    let error = |message: String| {
      return ProfilerError::Recording(format!(
        "{}: {message}",
        path.display()
      ));
    };
    let input =
      std::fs::File::open(path).map_err(|cause| error(cause.to_string()))?;
    return lambda_profiler::Baseline::read(input)
      .map(Self)
      .map_err(error);
  }

  /// Compare the whole snapshot with this reference outside hot paths.
  ///
  /// # Arguments
  /// - `snapshot` - A live publication or reopened recording.
  ///
  /// # Returns
  /// Compatible measurements and the same diagnostics as the offline tool.
  ///
  /// # Errors
  /// Reports invalid measurements or nonportable labels.
  pub fn compare(
    &self,
    snapshot: &ProfileSnapshot,
  ) -> Result<PerformanceComparison, ProfilerError> {
    let report = self
      .0
      .compare(&snapshot.0.summary)
      .map_err(ProfilerError::Invalid)?;
    let changes = report
      .changes
      .into_iter()
      .map(|row| {
        return PerformanceChange {
          key: row.key,
          statistic: row.statistic,
          unit: row.unit,
          previous: row.previous,
          current: row.current,
          change: row.change,
          percent: row.percent,
          estimated: row.estimated,
        };
      })
      .collect();
    return Ok(PerformanceComparison {
      changes,
      warnings: report.warnings,
      errors: report.errors,
    });
  }
}
