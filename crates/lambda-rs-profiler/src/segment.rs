//! Standalone continuous files. Version one stores little-endian host
//! measurements and length-delimited device results. Each segment carries
//! the definitions needed to interpret its records without a session index.

use std::{
  collections::BTreeMap,
  io::{
    self,
    Read,
  },
  path::Path,
};

use serde::{
  Deserialize,
  Serialize,
};
use serde_json::{
  json,
  Value,
};

use crate::{
  event::{
    trace_event,
    Event,
    GpuPass,
    Payload,
  },
  FrameId,
  MetricDefinition,
  MetricId,
  MetricKind,
  ReadError,
  ScopeId,
  SessionId,
  ThreadId,
  Timestamp,
};

pub(crate) const MAX_RECORDS: usize = 4096;
pub(crate) const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAGIC: &[u8; 4] = b"LPSG";
const VERSION: u32 = 1;

/// Session-wide accounting. The consumer owns one additional filling
/// batch and the writer owns at most one batch outside the queue.
#[derive(
  Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub struct SegmentStatistics {
  /// Optional combined byte ceiling for completed segment files.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub byte_limit: Option<u64>,
  /// Accepted records left unwritten after the first storage failure.
  #[serde(default)]
  pub unsaved: u64,
  /// Maximum records in one batch.
  pub capacity: usize,
  /// Maximum number of waiting batches.
  pub queue_capacity: usize,
  /// Number of records published in complete files.
  pub written: u64,
  /// Size of complete segments including dictionaries and checksums.
  pub bytes: u64,
  /// Events rejected at the writer queue, also included in stream gaps.
  pub dropped: u64,
}

/// The dictionary and ranges for one independently readable segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentHeader {
  /// Original recording identity.
  pub session: SessionId,
  /// One-based file sequence.
  pub number: u64,
  /// Zero-based consumer ordinal, including earlier rejected records.
  pub first_record: u64,
  /// Number of host and device records following this header.
  pub count: usize,
  /// Unit for all monotonic clock offsets.
  pub time_unit: String,
  /// Earliest host start or device submission.
  pub start_ns: u64,
  /// Exclusive upper time bound.
  pub end_ns: u64,
  /// Earliest observed update.
  pub first_frame: Option<FrameId>,
  /// Latest observed update.
  pub last_frame: Option<FrameId>,
  /// Definitions used by this segment.
  pub metrics: Vec<MetricDefinition>,
  /// Names of producers in this segment.
  pub threads: BTreeMap<ThreadId, String>,
}

/// A record in consumer order. GPU clocks remain separate from host time.
#[derive(Debug, Clone, PartialEq)]
pub enum SegmentRecord {
  /// Producer and its original observation.
  Host(ThreadId, Event),
  /// Terminal device result with original host submission links.
  Device(GpuPass),
}

impl SegmentRecord {
  /// Identify the source of a record for gap reporting.
  ///
  /// # Returns
  /// The producer and host observation or submission timestamp.
  pub(crate) fn origin(&self) -> (ThreadId, Timestamp) {
    return match self {
      Self::Host(thread, event) => (*thread, event.time),
      Self::Device(pass) => (pass.thread, pass.submitted),
    };
  }

  /// Find the update associated with this record.
  ///
  /// # Returns
  /// The initiating frame, if the observation occurred inside a frame.
  fn frame(&self) -> Option<FrameId> {
    return match self {
      Self::Host(_, event) => event.frame,
      Self::Device(pass) => Some(pass.frame),
    };
  }

  /// Find the earliest instant represented by this record.
  ///
  /// # Returns
  /// Scope start or observation time in session nanoseconds.
  fn start(&self) -> u64 {
    if let Self::Host(
      _,
      Event {
        payload: Payload::Scope { start, .. },
        ..
      },
    ) = self
    {
      return start.0;
    }
    return self.origin().1 .0;
  }
}

impl SegmentHeader {
  /// Link device-only and cross-boundary work to the same frame lookup
  /// used by manual and rolling captures.
  ///
  /// # Returns
  /// Session index entry derived from this segment's identity and ranges.
  pub(crate) fn entry(&self) -> crate::CaptureEntry {
    return crate::CaptureEntry {
      path: format!("segments/{}.lps", self.number),
      start_ns: self.start_ns,
      end_ns: self.end_ns,
      first_frame: self.first_frame,
      last_frame: self.last_frame,
      complete: true,
      gpu_pending: false,
    };
  }
}

/// A single verified file with records in their original emission order.
#[derive(Debug, Clone)]
pub struct Segment {
  /// Independent interpretation and lookup data.
  pub header: SegmentHeader,
  /// Ordered host events and late device results.
  pub records: Vec<SegmentRecord>,
}

type SegmentBounds = (u64, u64, Option<FrameId>, Option<FrameId>);

/// Derive ranges from the contents, including scopes completed in a later
/// segment. A zero-duration event still occupies one nanosecond in the index.
///
/// # Arguments
/// - `records` - Records sharing a segment, including scopes and device
///   results.
///
/// # Returns
/// Half-open time range in nanoseconds and optional frame extrema, or `None`
/// for empty input or an unrepresentable end.
pub(crate) fn bounds(records: &[SegmentRecord]) -> Option<SegmentBounds> {
  let first = records.iter().map(SegmentRecord::start).min()?;
  let last = records
    .iter()
    .map(|record| record.origin().1 .0)
    .max()?
    .checked_add(1)?;
  let frames = records.iter().filter_map(SegmentRecord::frame);
  return Some((first, last, frames.clone().min(), frames.max()));
}

/// Adler-32 covers the envelope, dictionary, lengths and payload. Reduce
/// both sums in blocks small enough to avoid 32-bit overflow.
///
/// # Arguments
/// - `data` - Encoded bytes preceding the stored checksum.
///
/// # Returns
/// Adler-32 value for the supplied bytes.
fn checksum(data: &[u8]) -> u32 {
  let (mut low, mut high) = (1_u32, 0_u32);
  for block in data.chunks(4096) {
    for &byte in block {
      low += u32::from(byte);
      high += low;
    }
    low %= 65_521;
    high %= 65_521;
  }
  return high << 16 | low;
}

/// Describe malformed segment data to the reader.
///
/// # Arguments
/// - `message` - Reason decoding cannot proceed.
///
/// # Returns
/// An invalid-data error carrying the diagnostic.
fn invalid(message: &str) -> io::Error {
  return io::Error::new(io::ErrorKind::InvalidData, message);
}

/// Consume a fixed-width field without aligning or casting the input.
///
/// # Arguments
/// - `data` - Unread input advanced past the requested field.
///
/// # Returns
/// The next `N` bytes copied into a fixed-size array.
///
/// # Errors
/// Reports a truncated field if fewer than `N` bytes remain.
fn field<const N: usize>(data: &mut &[u8]) -> io::Result<[u8; N]> {
  let mut value = [0; N];
  data.read_exact(&mut value)?;
  return Ok(value);
}

/// Decode a little-endian 64-bit field and advance the input.
///
/// # Arguments
/// - `data` - Unread bytes in the segment.
///
/// # Returns
/// The decoded unsigned value.
///
/// # Errors
/// Reports a truncated field if fewer than eight bytes remain.
fn integer(data: &mut &[u8]) -> io::Result<u64> {
  return Ok(u64::from_le_bytes(field(data)?));
}

/// Decode a little-endian 32-bit field and advance the input.
///
/// # Arguments
/// - `data` - Unread bytes in the segment.
///
/// # Returns
/// The decoded unsigned value.
///
/// # Errors
/// Reports a truncated field if fewer than four bytes remain.
fn small(data: &mut &[u8]) -> io::Result<u32> {
  return Ok(u32::from_le_bytes(field(data)?));
}

/// Reject declared lengths outside the enclosing slice before decoding.
///
/// # Arguments
/// - `data` - Unread input advanced past the selected block.
/// - `size` - Number of bytes required.
///
/// # Returns
/// A slice borrowing the next block of input.
///
/// # Errors
/// Reports a length exceeding the remaining bytes.
fn block<'a>(data: &mut &'a [u8], size: usize) -> io::Result<&'a [u8]> {
  let (value, remainder) = data
    .split_at_checked(size)
    .ok_or_else(|| invalid("truncated segment field"))?;
  *data = remainder;
  return Ok(value);
}

/// Resolve a metric using this file's dictionary, preserving f64 bits and
/// optional identifiers even when a producer uses zero as an identifier.
///
/// # Arguments
/// - `data` - Bytes belonging to a single length-delimited record.
/// - `metrics` - Definitions indexed by session metric identifier.
/// - `header` - Segment metadata used to validate thread and record identities.
///
/// # Returns
/// A validated host or device observation.
///
/// # Errors
/// Reports truncated fields, unknown identifiers, incompatible payloads or
/// trailing bytes.
fn decode_record(
  mut data: &[u8],
  metrics: &BTreeMap<MetricId, &MetricDefinition>,
  header: &SegmentHeader,
) -> io::Result<SegmentRecord> {
  let [kind] = field(&mut data)?;
  let thread = ThreadId(small(&mut data)?);
  let time = Timestamp(integer(&mut data)?);
  if !header.threads.contains_key(&thread) {
    return Err(invalid("unknown thread"));
  }

  if kind == 3 {
    let mut value: Value = serde_json::from_slice(data)?;
    let object = value
      .as_object_mut()
      .ok_or_else(|| invalid("invalid device result"))?;
    object.insert("thread".into(), json!(thread));
    object.insert("submitted".into(), json!(time));
    let pass: GpuPass = serde_json::from_value(value)?;
    if !pass.valid_identity()
      || pass.session != header.session
      || pass.label.is_empty()
      || pass.label.len() > 256
    {
      return Err(invalid("invalid device session or label"));
    }
    return Ok(SegmentRecord::Device(pass));
  }

  let [flags] = field(&mut data)?;
  let frame = integer(&mut data)?;
  let metric = MetricId(small(&mut data)?);
  let definition = metrics
    .get(&metric)
    .ok_or_else(|| invalid("unknown metric"))?;

  let payload = match (kind, definition.kind) {
    (0, MetricKind::Marker) => Payload::Marker,
    (4, MetricKind::Marker) if definition.stream == crate::Stream::Runtime => {
      let submission = integer(&mut data)?;
      if submission == 0 {
        return Err(invalid("invalid submission identifier"));
      }
      let presentation = integer(&mut data)?;
      Payload::Queue {
        submission,
        presentation: (presentation != 0).then_some(presentation),
      }
    }
    (1, MetricKind::Counter) => {
      let value = f64::from_le_bytes(field(&mut data)?);
      if !value.is_finite() {
        return Err(invalid("nonfinite sample"));
      }
      Payload::Counter(value)
    }
    (2, MetricKind::Scope) => {
      let id = ScopeId(integer(&mut data)?);
      let parent = integer(&mut data)?;
      let start = Timestamp(integer(&mut data)?);
      let child_count = small(&mut data)?;
      let component = usize::try_from(integer(&mut data)?)
        .map_err(|_| invalid("component out of range"))?;
      if start > time {
        return Err(invalid("scope starts after its end"));
      }
      Payload::Scope {
        id,
        start,
        child_count,
        parent: (flags & 2 != 0).then_some(ScopeId(parent)),
        component: (flags & 4 != 0).then_some(component),
      }
    }
    _ => return Err(invalid("incompatible payload and metric")),
  };

  if !data.is_empty() || flags > 7 || (kind != 2 && flags > 1) {
    return Err(invalid("invalid record size or flags"));
  }

  return Ok(SegmentRecord::Host(
    thread,
    Event {
      metric,
      frame: (flags & 1 != 0).then_some(FrameId(frame)),
      stream: definition.stream,
      time,
      payload,
    },
  ));
}

impl Segment {
  /// Read and verify one binary segment without opening its parent session.
  ///
  /// # Arguments
  /// - `path` - Path to the segment.
  ///
  /// # Returns
  /// The dictionary, ranges and measurements from this file.
  ///
  /// # Errors
  /// Reports a missing, unsupported, oversized or inconsistent segment.
  pub fn open(path: impl AsRef<Path>) -> Result<Self, ReadError> {
    let path = path.as_ref();
    let data = crate::session::bytes(path, MAX_BYTES)?
      .ok_or_else(|| ReadError::new(path, "missing segment"))?;
    return Self::decode(path, &data);
  }

  /// Parse a bounded file and retain the offset of the failing field.
  ///
  /// # Arguments
  /// - `path` - Source file used to locate decoding failures.
  /// - `data` - Complete bounded segment contents.
  ///
  /// # Returns
  /// A segment with validated header, dictionary and observations.
  ///
  /// # Errors
  /// Reports envelope, version, length, checksum or record errors with their
  /// location.
  pub(crate) fn decode(path: &Path, data: &[u8]) -> Result<Self, ReadError> {
    let mut input = data;
    let mut offset = 0;

    let mut parse = || -> io::Result<Self> {
      if field::<4>(&mut input)? != *MAGIC {
        return Err(invalid("bad segment signature"));
      }
      offset = 4;
      let version = small(&mut input)?;
      if version != VERSION {
        return Err(invalid(&format!("unsupported segment version {version}")));
      }

      offset = 8;
      let header_bytes = small(&mut input)? as usize;
      let body_bytes = small(&mut input)? as usize;
      // Limit each variable-sized section before invoking a decoder.
      if header_bytes > 24 * 1024 * 1024 || body_bytes > MAX_RECORDS * 4100 {
        return Err(invalid("segment section exceeds size limit"));
      }

      let dictionary = block(&mut input, header_bytes)?;
      let mut body = block(&mut input, body_bytes)?;
      offset = data.len() - input.len();
      let stored = small(&mut input)?;
      if !input.is_empty() || checksum(&data[..offset]) != stored {
        return Err(invalid("invalid segment length or checksum"));
      }

      offset = 16;
      let header: SegmentHeader = serde_json::from_slice(dictionary)?;
      if header.number == 0
        || header.number > crate::session::INDEX_LIMIT as u64
        || header
          .threads
          .values()
          .any(|name| name.trim().is_empty() || name.len() > 256)
        || !(1..=MAX_RECORDS).contains(&header.count)
        || header.time_unit != "ns"
        || header.metrics.len() > header.count
        || header.threads.len() > header.count
        || header
          .first_record
          .checked_add(header.count as u64)
          .is_none()
      {
        return Err(invalid("invalid segment header"));
      }

      let mut metrics = BTreeMap::new();
      for metric in &header.metrics {
        if metric.key.trim().is_empty()
          || metric.key.len() > 256
          || metric.unit.trim().is_empty()
          || metric.unit.len() > 256
          || metrics.insert(metric.id, metric).is_some()
        {
          return Err(invalid("invalid segment dictionary"));
        }
      }

      let mut records = Vec::with_capacity(header.count);
      for _ in 0..header.count {
        offset = 16 + header_bytes + body_bytes - body.len();
        let length = small(&mut body)? as usize;
        if length > 4096 {
          return Err(invalid("record exceeds 4096 bytes"));
        }
        records.push(decode_record(
          block(&mut body, length)?,
          &metrics,
          &header,
        )?);
      }

      if !body.is_empty()
        || bounds(&records)
          != Some((
            header.start_ns,
            header.end_ns,
            header.first_frame,
            header.last_frame,
          ))
      {
        return Err(invalid("segment count or bounds mismatch"));
      }

      return Ok(Self { header, records });
    };

    return parse().map_err(|cause| {
      ReadError::new(path, format!("byte {offset}: {cause}"))
    });
  }

  /// Reuse the short-capture interpretation without writing intermediate
  /// JSON. Distinct ordinals prevent duplicate markers from collapsing.
  ///
  /// # Returns
  /// A trace document with session metadata and stable record ordinals.
  pub(crate) fn trace(&self) -> Value {
    let metrics: BTreeMap<_, _> = self
      .header
      .metrics
      .iter()
      .map(|item| (item.id, item.key.as_str()))
      .collect();
    let mut events = Vec::new();
    for (thread, name) in &self.header.threads {
      events.push(json!({
        "ph": "M", "name": "thread_name", "pid": 1, "tid": thread,
        "args": {"name": name}
      }));
    }
    let mut passes = Vec::new();
    let mut draws = Vec::new();
    for (position, record) in self.records.iter().enumerate() {
      match record {
        SegmentRecord::Host(thread, event) => {
          let mut entry = trace_event(*thread, *event, metrics[&event.metric]);
          entry["lambda"]["ordinal"] =
            json!(self.header.first_record + position as u64);
          events.push(entry);
        }
        SegmentRecord::Device(pass) if pass.draw.is_some() => {
          draws.push(pass.trace_value())
        }
        SegmentRecord::Device(pass) => passes.push(pass.trace_value()),
      }
    }
    return json!({
      "traceEvents": events,
      "lambda": {"gpu_passes": passes, "gpu_draws": draws}
    });
  }
}

#[cfg(feature = "segments")]
mod encode;
