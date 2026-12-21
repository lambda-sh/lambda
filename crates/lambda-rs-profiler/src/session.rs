//! Offline access to one finalized session. Opening history reads only
//! bounded metadata. Individual captures are decoded on demand.

use std::{
  collections::{
    BTreeMap,
    BTreeSet,
  },
  fmt,
  fs::File,
  io::{
    self,
    Read,
  },
  path::{
    Path,
    PathBuf,
  },
};

use serde::{
  Deserialize,
  Serialize,
};
use serde_json::Value;

use crate::{
  FrameId,
  FramePeak,
  SessionId,
  Stream,
  Summary,
};

pub(crate) const INDEX_LIMIT: usize = 65_536;
pub(crate) const INDEX_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const TRACE_BYTES: u64 = 128 * 1024 * 1024;

/// One finalized capture relative to the session directory.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CaptureEntry {
  /// A session-local trace path.
  pub path: String,
  /// Inclusive beginning in session nanoseconds.
  pub start_ns: u64,
  /// Exclusive end in session nanoseconds.
  pub end_ns: u64,
  /// Lowest frame included, absent on an unframed capture.
  pub first_frame: Option<FrameId>,
  /// Highest frame included, absent on an unframed capture.
  pub last_frame: Option<FrameId>,
  /// True after the trace writer has published the file.
  pub complete: bool,
  /// Device work was still pending at the end of the capture grace period.
  pub gpu_pending: bool,
}

impl CaptureEntry {
  /// Restrict reads to canonical session-relative capture locations.
  ///
  /// # Arguments
  /// - `elapsed_ns` - Session duration in nanoseconds.
  ///
  /// # Returns
  /// True if the entry uses a valid relative location and consistent bounds.
  fn valid(&self, elapsed_ns: u64) -> bool {
    let path = self.path.as_str();
    let nested = path
      .strip_prefix("captures/")
      .and_then(|tail| tail.strip_suffix("/trace.json"))
      .is_some_and(|number| {
        !number.starts_with('0')
          && number.bytes().all(|byte| byte.is_ascii_digit())
          && number.parse::<u64>().is_ok()
      });
    let segment = path
      .strip_prefix("segments/")
      .and_then(|tail| tail.strip_suffix(".lps"))
      .is_some_and(|number| {
        !number.starts_with('0')
          && number.bytes().all(|byte| byte.is_ascii_digit())
          && number.parse::<u64>().is_ok()
      });
    return (nested || segment || path == "trace.json")
      && self.start_ns <= self.end_ns
      && self.end_ns <= elapsed_ns
      && self.first_frame.is_some() == self.last_frame.is_some()
      && self.first_frame <= self.last_frame;
  }

  /// Check whether a complete capture could contain the requested frame.
  ///
  /// # Arguments
  /// - `frame` - Session-local frame to locate.
  ///
  /// # Returns
  /// True when the inclusive index bounds contain the frame.
  fn includes(&self, frame: FrameId) -> bool {
    return self.complete
      && self
        .first_frame
        .zip(self.last_frame)
        .is_some_and(|(first, last)| (first..=last).contains(&frame));
  }
}

/// Finalized file inventory. Frame ranges may overlap for rolling saves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIndex {
  /// Revision of the index format.
  pub version: u32,
  /// Identifier shared by this summary and all its captures.
  pub session: SessionId,
  /// Retained captures in session order.
  pub captures: Vec<CaptureEntry>,
}

/// An input error with its originating artifact and reason.
#[derive(Debug)]
pub struct ReadError {
  /// File associated with the failure.
  pub path: PathBuf,
  /// Underlying reason, including the location when available.
  pub reason: String,
}

impl ReadError {
  /// Attach a reader diagnostic to its source file.
  ///
  /// # Arguments
  /// - `path` - Artifact being inspected.
  /// - `reason` - Underlying validation or input error.
  ///
  /// # Returns
  /// A read error with the path and formatted cause.
  pub(crate) fn new(path: &Path, reason: impl fmt::Display) -> Self {
    return Self {
      path: path.to_owned(),
      reason: reason.to_string(),
    };
  }
}

impl fmt::Display for ReadError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return write!(formatter, "{}: {}", self.path.display(), self.reason);
  }
}

impl std::error::Error for ReadError {}

/// Read a bounded file. A removed capture is different from invalid data.
///
/// # Arguments
/// - `path` - Local capture or metadata file.
/// - `limit` - Maximum allowed file size in bytes.
///
/// # Returns
/// File contents, or `None` when the file no longer exists.
///
/// # Errors
/// Reports other filesystem errors or a file exceeding the limit.
pub(crate) fn bytes(
  path: &Path,
  limit: u64,
) -> Result<Option<Vec<u8>>, ReadError> {
  let file = match File::open(path) {
    Ok(file) => file,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
    Err(error) => return Err(ReadError::new(path, error)),
  };
  let mut data = Vec::new();
  file
    .take(limit + 1)
    .read_to_end(&mut data)
    .map_err(|error| ReadError::new(path, error))?;
  if data.len() as u64 > limit {
    return Err(ReadError::new(
      path,
      format!("file exceeds {limit} byte reader limit"),
    ));
  }
  return Ok(Some(data));
}

/// Retained events and device work for one frame. An empty detail list
/// can still have an exact peak from the summary.
#[derive(Clone, Debug)]
pub struct FrameDetail {
  /// Recording being inspected.
  pub session: SessionId,
  /// Original update identifier.
  pub frame: FrameId,
  /// A retained trend peak, independent of trace retention.
  pub peak: Option<FramePeak>,
  /// Host events in trace order, including original Lambda metadata.
  pub events: Vec<Value>,
  /// Device results linked by session, frame, submission and pass.
  pub passes: Vec<Value>,
  /// Individual draws retain their parent identifiers even across gaps.
  pub draws: Vec<Value>,
}

impl FrameDetail {
  /// Check whether any retained file still describes this update.
  ///
  /// # Returns
  /// False when only aggregate history remains or this frame is unknown.
  pub fn available(&self) -> bool {
    return !self.events.is_empty()
      || !self.passes.is_empty()
      || !self.draws.is_empty();
  }
}

/// A finalized recording, with lazy access to its individual traces.
#[derive(Debug)]
pub struct SessionReader {
  /// Session directory used to resolve relative capture paths.
  pub(crate) root: PathBuf,
  /// Validated session metadata and aggregates available without detail.
  summary: Summary,
  /// Validated capture locations used for selective reads.
  index: SessionIndex,
}

impl SessionReader {
  /// Open local history without reading any event payloads.
  ///
  /// # Arguments
  /// - `directory` - The directory containing `summary.json`.
  ///
  /// # Returns
  /// A validated summary and file inventory. Original version-one
  /// recordings may contain a single trace without an index.
  ///
  /// # Errors
  /// Reports invalid versions, inconsistent identities, paths or ranges.
  pub fn open(directory: impl AsRef<Path>) -> Result<Self, ReadError> {
    let root = directory.as_ref().to_owned();
    let path = root.join("summary.json");
    let file =
      File::open(&path).map_err(|error| ReadError::new(&path, error))?;
    let summary =
      Summary::read(file).map_err(|error| ReadError::new(&path, error))?;

    let path = root.join("index.json");
    let index = if let Some(data) = bytes(&path, INDEX_BYTES)? {
      /// Read only the format revision before decoding the full index.
      #[derive(Deserialize)]
      struct Version {
        /// On-disk revision used to reject incompatible index layouts.
        version: u32,
      }
      let header: Version = serde_json::from_slice(&data)
        .map_err(|error| ReadError::new(&path, error))?;
      if header.version != 1 {
        return Err(ReadError::new(
          &path,
          format!("unsupported index version {}", header.version),
        ));
      }

      let index: SessionIndex = serde_json::from_slice(&data)
        .map_err(|error| ReadError::new(&path, error))?;
      let mut seen = BTreeSet::new();
      if index.session != summary.session
        || index.captures.len() > INDEX_LIMIT
        || index.captures.len() != summary.capture_count
        || index.captures.iter().enumerate().any(|(position, entry)| {
          let expected = if summary.continuous.is_some() {
            entry.path == format!("segments/{}.lps", position + 1)
              && entry.complete
          } else {
            !entry.path.ends_with(".lps")
          };
          !expected
            || !entry.valid(summary.elapsed_ns)
            || !seen.insert(&entry.path)
        })
      {
        return Err(ReadError::new(
          &path,
          "invalid session identity, capture count, path or bounds",
        ));
      }

      index
    } else if summary.metadata.is_none() {
      let mut captures = Vec::new();
      if root.join("trace.json").is_file() {
        captures.push(CaptureEntry {
          path: "trace.json".into(),
          start_ns: 0,
          end_ns: summary.elapsed_ns,
          first_frame: Some(FrameId(0)),
          last_frame: Some(FrameId(u64::MAX)),
          complete: true,
          gpu_pending: false,
        });
      }
      SessionIndex {
        version: 1,
        session: summary.session,
        captures,
      }
    } else {
      return Err(ReadError::new(&path, "missing finalized session index"));
    };

    return Ok(Self {
      root,
      summary,
      index,
    });
  }

  /// Read aggregate history even when detail has expired.
  ///
  /// # Returns
  /// The same finalized data as the live publication.
  pub fn summary(&self) -> &Summary {
    return &self.summary;
  }

  /// Inspect retained file ranges without decoding their events.
  ///
  /// # Returns
  /// The inventory at session finalization.
  pub fn index(&self) -> &SessionIndex {
    return &self.index;
  }

  /// Decode only a capture from this reader's validated index.
  ///
  /// # Arguments
  /// - `entry` - Capture entry from this session's index.
  ///
  /// # Returns
  /// Decoded trace, or `None` if the detail file was removed.
  ///
  /// # Errors
  /// Reports an unrecognized entry, malformed detail or a read failure.
  pub(crate) fn trace(
    &self,
    entry: &CaptureEntry,
  ) -> Result<Option<Value>, ReadError> {
    return Self::read_trace(&self.root, self.summary.session, entry);
  }

  /// Verify the file against the original or reconstructed inventory.
  ///
  /// # Arguments
  /// - `root` - Recording directory that owns the capture.
  /// - `session` - Expected recording identity.
  /// - `entry` - Indexed capture location and bounds.
  ///
  /// # Returns
  /// Validated trace data, or `None` for unavailable detail.
  ///
  /// # Errors
  /// Reports invalid paths, incompatible identities or formats, corrupt data or
  /// filesystem failures.
  fn read_trace(
    root: &Path,
    session: SessionId,
    entry: &CaptureEntry,
  ) -> Result<Option<Value>, ReadError> {
    let path = root.join(&entry.path);
    if entry.path.ends_with(".lps") {
      let Some(data) = bytes(&path, crate::segment::MAX_BYTES)? else {
        return Ok(None);
      };
      let segment = crate::Segment::decode(&path, &data)?;
      if segment.header.session != session || segment.header.entry() != *entry {
        return Err(ReadError::new(
          &path,
          "segment and session index disagree",
        ));
      }
      return Ok(Some(segment.trace()));
    }
    let Some(data) = bytes(&path, TRACE_BYTES)? else {
      return Ok(None);
    };

    let trace: Value = serde_json::from_slice(&data)
      .map_err(|error| ReadError::new(&path, error))?;
    let metadata = &trace["lambda"];

    if metadata["version"] != 1 {
      return Err(ReadError::new(
        &path,
        format!("unsupported trace version {}", metadata["version"]),
      ));
    }
    if metadata["session"] != session.0
      || metadata["time_unit"] != "ns"
      || !trace["traceEvents"].is_array()
      || ["gpu_passes", "gpu_draws"].iter().any(|key| {
        metadata.get(*key).is_some_and(|passes| {
          passes.as_array().is_none_or(|values| {
            values.iter().any(|pass| pass["session"] != session.0)
          })
        })
      })
    {
      return Err(ReadError::new(
        &path,
        "invalid trace identity, units, events or device results",
      ));
    }

    for event in trace["traceEvents"].as_array().into_iter().flatten() {
      if event["ph"] == "M" {
        continue;
      }
      let links = &event["lambda"];
      let valid = match event["ph"].as_str() {
        Some("X") => {
          event["dur"]
            .as_f64()
            .is_some_and(|duration| duration >= 0.0)
            && links["scope"].is_u64()
        }
        Some("C") => event["args"]["value"].is_number(),
        Some("I") => true,
        _ => false,
      };
      if !valid
        || !event["name"].is_string()
        || !event["tid"].is_u64()
        || event["ts"].as_f64().is_none_or(|time| time < 0.0)
        || !links["metric"].is_u64()
        || (!links["frame"].is_null() && !links["frame"].is_u64())
      {
        return Err(ReadError::new(&path, "invalid host event or frame link"));
      }
    }

    for key in ["gpu_passes", "gpu_draws"] {
      for pass in metadata[key].as_array().into_iter().flatten() {
        if key == "gpu_draws" {
          let mut value = pass.clone();
          if value["draw"].is_null() || !value["submitted_ns"].is_u64() {
            return Err(ReadError::new(
              &path,
              "missing draw identity or submission time",
            ));
          }
          value["thread"] = serde_json::json!(0);
          value["submitted"] = pass["submitted_ns"].clone();
          let draw: crate::event::GpuPass = serde_json::from_value(value)
            .map_err(|error| ReadError::new(&path, error))?;
          if !draw.valid_identity() {
            return Err(ReadError::new(&path, "invalid draw result"));
          }
        } else if pass.get("draw").is_some() {
          return Err(ReadError::new(&path, "unexpected draw in pass results"));
        }
        if !pass["frame"].is_u64()
          || !pass["pass"].is_u64()
          || !pass["submission"].is_u64()
          || !pass["label"].is_string()
          || !pass["status"].is_string()
          || (pass["status"] == "measured" && !pass["duration_ns"].is_u64())
        {
          return Err(ReadError::new(&path, "invalid device result"));
        }
      }
    }

    return Ok(Some(trace));
  }

  /// Look up a frame across the finalized captures of this session.
  ///
  /// # Arguments
  /// - `session` - Expected session identity.
  /// - `frame` - Original frame number, local to this session.
  ///
  /// # Returns
  /// Available host and device detail and any surviving peak.
  ///
  /// # Errors
  /// Rejects another session or malformed matching traces.
  pub fn frame(
    &self,
    session: SessionId,
    frame: FrameId,
  ) -> Result<FrameDetail, ReadError> {
    if session != self.summary.session {
      return Err(ReadError::new(
        &self.root,
        "frame belongs to a different session",
      ));
    }
    let peak = self
      .summary
      .frames
      .buckets()
      .map(|bucket| bucket.peak)
      .find(|peak| peak.frame == frame);
    return Self::inspect(&self.root, &self.index, frame, peak);
  }

  /// Share ordering and identity rules with explicit recovery. A missing
  /// summary never supplies a synthetic peak.
  ///
  /// # Arguments
  /// - `root` - Directory holding the indexed captures.
  /// - `index` - Validated or recovered list of detail artifacts.
  /// - `frame` - Session-local frame identifier to locate.
  /// - `peak` - Retained summary peak for this frame when available.
  ///
  /// # Returns
  /// The frame's peak, ordered observations and detail availability.
  ///
  /// # Errors
  /// Reports invalid or unreadable artifacts while gathering frame detail.
  pub(crate) fn inspect(
    root: &Path,
    index: &SessionIndex,
    frame: FrameId,
    peak: Option<FramePeak>,
  ) -> Result<FrameDetail, ReadError> {
    let session = index.session;
    let mut detail = FrameDetail {
      session,
      frame,
      peak,
      events: Vec::new(),
      passes: Vec::new(),
      draws: Vec::new(),
    };
    let mut seen = BTreeSet::new();
    let mut device = BTreeMap::new();

    for entry in index.captures.iter().filter(|entry| entry.includes(frame)) {
      let Some(trace) = Self::read_trace(root, session, entry)? else {
        continue;
      };

      // Only legacy captures need occurrence counts. Ordinals distinguish
      // equal events across linked parts even when scopes were clipped.
      let mut occurrences = std::collections::BTreeMap::new();
      for event in trace["traceEvents"].as_array().into_iter().flatten() {
        if event["lambda"]["frame"] != frame.0 {
          continue;
        }
        let key = event["lambda"]["ordinal"].as_u64().map_or_else(
          || event.to_string(),
          |ordinal| format!("record/{ordinal}"),
        );
        let count = occurrences.entry(key.clone()).or_insert(0_usize);
        *count += 1;
        if seen.insert((key, *count)) {
          detail.events.push(event.clone());
        }
      }

      // Completion order can differ across captures. The same key used by
      // range export restores submission order and removes overlaps.
      for key in ["gpu_passes", "gpu_draws"] {
        for pass in trace["lambda"][key].as_array().into_iter().flatten() {
          if pass["frame"] == frame.0 {
            let identity = (
              pass["submission"].as_u64(),
              pass["pass"].as_u64(),
              pass["draw"].as_u64(),
            );
            device.entry(identity).or_insert_with(|| pass.clone());
          }
        }
      }
    }

    for ((_, _, draw), result) in device {
      if draw.is_some() {
        detail.draws.push(result);
      } else {
        detail.passes.push(result);
      }
    }

    detail.events.sort_by(|left, right| {
      left["ts"]
        .as_f64()
        .partial_cmp(&right["ts"].as_f64())
        .unwrap_or(std::cmp::Ordering::Equal)
    });
    return Ok(detail);
  }

  /// Recover an exact nearest rank from a complete set of retained frames.
  ///
  /// # Arguments
  /// - `rank` - A percentile from 1 through 100.
  ///
  /// # Returns
  /// Exact nanoseconds, or `None` for missing intervals or an invalid rank.
  ///
  /// # Errors
  /// Reports malformed captures and conflicting copies of an interval.
  pub fn exact_percentile(&self, rank: u8) -> Result<Option<u64>, ReadError> {
    let Some(position) =
      crate::trends::position(self.summary.frames.count(), rank)
    else {
      return Ok(None);
    };
    if self
      .summary
      .gaps
      .iter()
      .any(|gap| gap.stream == Stream::Runtime)
    {
      return Ok(None);
    }

    let mut samples = std::collections::BTreeMap::new();
    for entry in self.index.captures.iter().filter(|entry| entry.complete) {
      let Some(trace) = self.trace(entry)? else {
        continue;
      };
      for event in trace["traceEvents"].as_array().into_iter().flatten() {
        if event["name"] != "runtime.interval_ns"
          || event["cat"] != "runtime"
          || event["ph"] != "C"
        {
          continue;
        }
        let path = self.root.join(&entry.path);
        let Some((frame, value)) = event["lambda"]["frame"]
          .as_u64()
          .zip(event["args"]["value"].as_f64())
        else {
          return Err(ReadError::new(&path, "invalid frame interval"));
        };
        if !(0.0..=9_007_199_254_740_992.0).contains(&value)
          || value.fract() != 0.0
          || samples
            .insert(frame, value as u64)
            .is_some_and(|prior| prior != value as u64)
        {
          return Err(ReadError::new(
            &path,
            "invalid or conflicting frame interval",
          ));
        }
      }
    }

    if samples.len() as u64 != self.summary.frames.count() {
      return Ok(None);
    }

    let mut values: Vec<_> = samples.into_values().collect();
    let (_, value, _) = values.select_nth_unstable(position as usize - 1);
    return Ok(Some(*value));
  }
}
