//! Common reader observations. Keep binary payloads typed until a caller
//! selects them for display, and preserve extension fields on older traces.

use std::{
  collections::BTreeMap,
  path::Path,
  sync::Arc,
};

use serde_json::{
  json,
  Value,
};

use super::ReadError;
use crate::{
  event::{
    trace_event,
    Event,
    GpuPass,
    Payload,
  },
  FrameId,
  Segment,
  SegmentRecord,
  SessionId,
  Stream,
  ThreadId,
};

/// One capture or segment with its own bounded set of observations.
#[derive(Default)]
pub(crate) struct Detail {
  /// Thread naming events by producer.
  pub names: BTreeMap<u64, Value>,
  /// Host observations in file order.
  pub events: Vec<Host>,
  /// Passes and individual draw results in file order.
  pub devices: Vec<Device>,
}

/// A validated pass or draw and the original fields of a JSON capture.
pub(crate) struct Device {
  /// Typed links and result shared by both encodings.
  pub pass: GpuPass,
  /// Original JSON, including missing legacy submission times.
  original: Option<Value>,
}

impl Device {
  /// Validate an original pass or draw using the segment identity rules.
  ///
  /// # Arguments
  /// - `path` - File to identify on failure.
  /// - `session` - Session required by the parent document.
  /// - `original` - Original measurement, including extension fields.
  /// - `draw` - Whether this item came from the draw list.
  ///
  /// # Returns
  /// A validated measurement with legacy timestamp absence preserved.
  ///
  /// # Errors
  /// Reports malformed records or incompatible session and device fields.
  fn chrome(
    path: &Path,
    session: SessionId,
    original: Value,
    draw: bool,
  ) -> Result<Self, ReadError> {
    let time = original.get("submitted_ns");
    if !original.is_object()
      || draw != original.get("draw").is_some()
      || (draw && (original["draw"].is_null() || time.is_none()))
      || time.is_some_and(|value| !value.is_u64())
    {
      return Err(ReadError::new(
        path,
        "invalid device identity or submission time",
      ));
    }
    let mut value = original.clone();
    value["thread"] = json!(0);
    value["submitted"] = time.cloned().unwrap_or(json!(0));
    let pass: GpuPass = serde_json::from_value(value)
      .map_err(|error| ReadError::new(path, error))?;
    if !pass.valid_record(session) {
      return Err(ReadError::new(path, "invalid device result"));
    }
    return Ok(Self {
      pass,
      original: Some(original),
    });
  }

  /// Look up a result by submission order independently of completion order.
  ///
  /// # Returns
  /// The submission, pass and optional one-based draw number.
  pub fn key(&self) -> (u64, usize, Option<u32>) {
    return (self.pass.submission, self.pass.pass, self.pass.draw);
  }

  /// Distinguish a missing legacy timestamp from a submission at time zero.
  ///
  /// # Returns
  /// Session nanoseconds when the original result records them.
  pub fn submitted(&self) -> Option<u64> {
    if let Some(original) = &self.original {
      return original["submitted_ns"].as_u64();
    }
    return Some(self.pass.submitted.0);
  }

  /// Convert only selected device measurements to trace fields.
  ///
  /// # Returns
  /// The original pass or the equivalent segment measurement.
  pub fn into_value(self) -> Value {
    return self.original.unwrap_or_else(|| self.pass.trace_value());
  }
}

/// Original host fields retained until selection.
enum Body {
  /// JSON events keep all extension fields and any original clip bounds.
  Chrome(Value),
  /// Binary records share a name from the segment dictionary.
  Native(ThreadId, Event, Arc<str>, u64),
}

/// Host selection fields shared by frame, percentile and range queries.
pub(crate) struct Host {
  /// Initiating frame, if this event belongs to one.
  pub frame: Option<FrameId>,
  /// Inclusive start in session nanoseconds.
  pub start: u64,
  /// Scope end or instant time in session nanoseconds.
  pub end: u64,
  /// Thread and metric identifiers for counter carry.
  pub counter: Option<(u64, u64)>,
  /// Runtime interval in nanoseconds, subject to exact integer validation.
  pub interval: Option<f64>,
  /// Deferred representation for the presentation API.
  body: Body,
}

impl Host {
  /// Convert one selected observation to the public trace representation.
  ///
  /// # Returns
  /// An event preserving its stable occurrence ordinal when available.
  pub fn into_value(self) -> Value {
    return match self.body {
      Body::Chrome(value) => value,
      Body::Native(thread, event, name, ordinal) => {
        let mut value = trace_event(thread, event, &name);
        value["lambda"]["ordinal"] = json!(ordinal);
        value
      }
    };
  }
}

/// Stable identity across overlapping saves, with a fallback for old traces.
#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Identity {
  /// Scope identifiers are unique within a thread.
  Scope(u64, u64),
  /// Consumer ordinal assigned before splitting a capture.
  Ordinal(u64),
  /// Original fields when the writer did not assign an identity.
  Legacy(String),
}

/// Count equal events within a file to preserve repeated legacy markers.
///
/// # Arguments
/// - `event` - Validated observation with original unclipped fields.
/// - `counts` - Occurrences already seen in the current file.
///
/// # Returns
/// Identity and occurrence to match against earlier files.
pub(crate) fn occurrence(
  event: &Value,
  counts: &mut BTreeMap<Identity, usize>,
) -> (Identity, usize) {
  let links = &event["lambda"];
  let identity = if let Some(ordinal) = links["ordinal"].as_u64() {
    return (Identity::Ordinal(ordinal), 1);
  } else if let Some((thread, scope)) =
    event["tid"].as_u64().zip(links["scope"].as_u64())
  {
    Identity::Scope(thread, scope)
  } else {
    Identity::Legacy(event.to_string())
  };
  let count = counts.entry(identity.clone()).or_default();
  *count += 1;
  return (identity, *count);
}

impl Detail {
  /// Extract selection fields from an independently verified segment.
  ///
  /// # Arguments
  /// - `segment` - Decoded segment with a validated metric dictionary.
  /// - `path` - Segment file for dictionary diagnostics.
  ///
  /// # Returns
  /// Ordered observations with deferred trace conversion.
  ///
  /// # Errors
  /// Reports an observation missing its local dictionary definition.
  pub(super) fn native(
    segment: Segment,
    path: &Path,
  ) -> Result<Self, ReadError> {
    let mut detail = Self::default();
    let metrics: BTreeMap<_, Arc<str>> = segment
      .header
      .metrics
      .into_iter()
      .map(|item| (item.id, item.key.into()))
      .collect();
    for (thread, name) in segment.header.threads {
      detail.names.insert(
        u64::from(thread.0),
        json!({
          "ph": "M", "name": "thread_name", "pid": 1, "tid": thread,
          "args": {"name": name}
        }),
      );
    }
    for (position, record) in segment.records.into_iter().enumerate() {
      match record {
        SegmentRecord::Host(thread, event) => {
          let name = metrics
            .get(&event.metric)
            .ok_or_else(|| ReadError::new(path, "unknown segment metric"))?;
          let ordinal = segment.header.first_record + position as u64;
          let mut host = Host {
            frame: event.frame,
            start: event.time.0,
            end: event.time.0,
            counter: None,
            interval: None,
            body: Body::Native(thread, event, name.clone(), ordinal),
          };
          match event.payload {
            Payload::Scope { start, .. } => host.start = start.0,
            Payload::Counter(value) => {
              host.counter =
                Some((u64::from(thread.0), u64::from(event.metric.0)));
              if event.stream == Stream::Runtime
                && name.as_ref() == "runtime.interval_ns"
              {
                host.interval = Some(value);
              }
            }
            _ => {}
          }
          detail.events.push(host);
        }
        SegmentRecord::Device(pass) => {
          detail.devices.push(Device {
            pass,
            original: None,
          });
        }
      }
    }
    return Ok(detail);
  }

  /// Decode a short capture without changing its external trace fields.
  ///
  /// # Arguments
  /// - `path` - Capture path for error reporting.
  /// - `session` - Identity required on this capture and all device results.
  /// - `data` - Size-limited JSON document from the session reader.
  ///
  /// # Returns
  /// Validated events, device measurements and thread labels.
  ///
  /// # Errors
  /// Reports invalid headers, event timing, identities or device status.
  pub(super) fn chrome(
    path: &Path,
    session: SessionId,
    data: &[u8],
  ) -> Result<Self, ReadError> {
    let mut trace: Value = serde_json::from_slice(data)
      .map_err(|error| ReadError::new(path, error))?;
    let metadata = &trace["lambda"];

    if metadata["version"] != 1 {
      return Err(ReadError::new(
        path,
        format!("unsupported trace version {}", metadata["version"]),
      ));
    }
    if metadata["session"] != session.0
      || metadata["time_unit"] != "ns"
      || ["gpu_passes", "gpu_draws"]
        .iter()
        .any(|key| metadata.get(*key).is_some_and(|values| !values.is_array()))
    {
      return Err(ReadError::new(
        path,
        "invalid trace identity, units, events or device results",
      ));
    }

    let mut detail = Self::default();
    let events = trace["traceEvents"]
      .as_array_mut()
      .ok_or_else(|| ReadError::new(path, "missing trace events"))?;
    for event in events.drain(..) {
      let thread = event["tid"]
        .as_u64()
        .ok_or_else(|| ReadError::new(path, "invalid thread identity"))?;
      if event["ph"] == "M" {
        if event["name"] == "thread_name" {
          detail.names.insert(thread, event);
        }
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
        || event["ts"].as_f64().is_none_or(|time| time < 0.0)
        || !links["metric"].is_u64()
        || (!links["frame"].is_null() && !links["frame"].is_u64())
      {
        return Err(ReadError::new(path, "invalid host event or frame link"));
      }
      let (start, end) = times(&event)
        .ok_or_else(|| ReadError::new(path, "invalid event interval"))?;
      let counter = (event["ph"] == "C")
        .then_some(thread)
        .zip(links["metric"].as_u64());
      let interval = if counter.is_some()
        && event["name"] == "runtime.interval_ns"
        && event["cat"] == "runtime"
      {
        event["args"]["value"].as_f64()
      } else {
        None
      };
      detail.events.push(Host {
        frame: links["frame"].as_u64().map(FrameId),
        start,
        end,
        counter,
        interval,
        body: Body::Chrome(event),
      });
    }

    for key in ["gpu_passes", "gpu_draws"] {
      let Some(values) =
        trace["lambda"].get_mut(key).and_then(Value::as_array_mut)
      else {
        continue;
      };
      for original in values.drain(..) {
        detail.devices.push(Device::chrome(
          path,
          session,
          original,
          key == "gpu_draws",
        )?);
      }
    }
    return Ok(detail);
  }
}

/// Original version-one traces have only floating-point microseconds.
///
/// # Arguments
/// - `value` - Legacy timestamp or duration in microseconds.
///
/// # Returns
/// Rounded nanoseconds, or `None` for an invalid or out-of-range value.
fn legacy_time(value: &Value) -> Option<u64> {
  let nanoseconds = value.as_f64()? * 1000.0;
  if !(0.0..u64::MAX as f64).contains(&nanoseconds) {
    return None;
  }
  return Some(nanoseconds.round() as u64);
}

/// Use the native clock when available. Never repair a reversed span.
///
/// # Arguments
/// - `event` - Trace event to interpret in the session clock.
///
/// # Returns
/// Start and end in nanoseconds, or `None` for missing or invalid timing.
fn times(event: &Value) -> Option<(u64, u64)> {
  let links = &event["lambda"];
  let scope = event["ph"] == "X";
  let field = if scope { "start_ns" } else { "end_ns" };
  let start = links[field]
    .as_u64()
    .or_else(|| legacy_time(&event["ts"]))?;
  let end = if scope {
    links["end_ns"]
      .as_u64()
      .or_else(|| start.checked_add(legacy_time(&event["dur"])?))?
  } else {
    start
  };
  return (end >= start).then_some((start, end));
}
