//! Convert bounded manual captures into a summary and Chrome Trace events.

use std::{
  collections::BTreeMap,
  fs::{
    self,
    File,
  },
  io::{
    self,
    BufWriter,
    Write,
  },
  path::{
    Path,
    PathBuf,
  },
};

use serde_json::{
  json,
  Value,
};

use super::{
  Event,
  GpuPass,
  Payload,
  SessionError,
  STREAMS,
};
use crate::{
  event::trace_event,
  summarize_scopes,
  Coverage,
  CoverageStatus,
  MetricKind,
  ScopeSpan,
  Stream,
  Summary,
  ThreadId,
  Timestamp,
};

/// Reconcile complete scopes and coverage once for both final readers.
pub(super) fn finalize(
  summary: &mut Summary,
  events: &[(ThreadId, Event)],
  enabled: &[Stream],
) -> Result<(), SessionError> {
  let mut metrics = BTreeMap::new();
  for metric in &summary.metrics {
    metrics
      .insert(metric.id, (metric.key.as_str(), metric.kind, metric.stream));
  }
  let mut scopes = Vec::new();
  for &(thread, event) in events.iter() {
    let Some(&(_, kind, stream)) = metrics.get(&event.metric) else {
      return Err(SessionError::Invalid("unregistered capture metric"));
    };
    if stream != event.stream {
      return Err(SessionError::Invalid("metric stream mismatch"));
    }
    match (event.payload, kind) {
      (Payload::Marker | Payload::Queue { .. }, MetricKind::Marker) => {}
      (Payload::Counter(value), MetricKind::Counter) if value.is_finite() => {}
      (
        Payload::Scope {
          id,
          parent,
          start,
          child_count,
          ..
        },
        MetricKind::Scope,
      ) => {
        scopes.push(ScopeSpan {
          thread,
          frame: event.frame,
          metric: event.metric,
          id,
          parent,
          start_ns: start,
          end_ns: event.time,
          child_count,
        });
      }
      _ => {
        return Err(SessionError::Invalid(
          "incompatible metric payload or nonfinite counter",
        ))
      }
    }
    summary.elapsed_ns = summary.elapsed_ns.max(after(event.time)?);
  }
  summary.scopes = summarize_scopes(&scopes).map_err(SessionError::Summary)?;
  for gap in &summary.gaps {
    summary.elapsed_ns = summary.elapsed_ns.max(after(gap.last)?);
  }
  summary.coverage = coverage(summary, enabled, false);
  summary.validate().map_err(SessionError::Summary)?;

  return Ok(());
}

/// A manual trace owns each record once. Rolling history assigns a
/// session-wide ordinal before an observation can appear in multiple saves.
pub(super) trait HostRecord {
  fn parts(&self) -> (ThreadId, Event, Option<u64>);
}

impl HostRecord for (ThreadId, Event) {
  fn parts(&self) -> (ThreadId, Event, Option<u64>) {
    return (self.0, self.1, None);
  }
}

impl HostRecord for (ThreadId, Event, u64) {
  fn parts(&self) -> (ThreadId, Event, Option<u64>) {
    return (self.0, self.1, Some(self.2));
  }
}

/// Include device-only frames in the index even without host timings.
pub(super) fn descriptor(
  path: String,
  start_ns: u64,
  end_ns: u64,
  gpu_pending: bool,
  events: &[impl HostRecord],
  passes: &[GpuPass],
) -> crate::CaptureEntry {
  let frames = events
    .iter()
    .filter_map(|record| record.parts().1.frame)
    .chain(passes.iter().map(|pass| pass.frame));
  return crate::CaptureEntry {
    path,
    start_ns,
    end_ns,
    first_frame: frames.clone().min(),
    last_frame: frames.max(),
    complete: true,
    gpu_pending,
  };
}

/// Finalize in the background and publish the summary last. A new directory
/// prevents an existing session from being overwritten on a name collision.
pub(super) fn save(
  root: &Path,
  summary: Summary,
  names: &BTreeMap<ThreadId, String>,
  events: &mut [(ThreadId, Event)],
  passes: &[GpuPass],
) -> Result<PathBuf, SessionError> {
  let directory = root.join(summary.session.0.to_string());
  write_trace(&directory, &summary, names, events, passes, None)?;
  let entry = descriptor(
    "trace.json".into(),
    0,
    summary.elapsed_ns,
    false,
    events,
    passes,
  );
  save_summary(root, &summary, vec![entry])?;
  return Ok(directory);
}

/// Publish a session overview separately from selected detail.
pub(super) fn save_summary(
  root: &Path,
  summary: &Summary,
  captures: Vec<crate::CaptureEntry>,
) -> Result<PathBuf, SessionError> {
  let directory = root.join(summary.session.0.to_string());
  fs::create_dir_all(&directory).map_err(|cause| SessionError::Storage {
    path: directory.clone(),
    cause,
  })?;
  if directory.join("summary.json").exists() {
    return Err(SessionError::Invalid("session summary already exists"));
  }
  save_index(&directory, summary.session, captures)?;
  publish(
    &directory.join("summary.json"),
    crate::summary::MAXIMUM_SUMMARY_BYTES,
    |writer| {
      serde_json::to_writer(&mut *writer, &summary)?;
      return writer.write_all(b"\n");
    },
  )?;
  return Ok(directory);
}

/// Publish an index only after all referenced files are complete.
pub(super) fn save_index(
  directory: &Path,
  session: crate::SessionId,
  captures: Vec<crate::CaptureEntry>,
) -> Result<(), SessionError> {
  let index = crate::SessionIndex {
    version: 1,
    session,
    captures,
  };
  return publish(
    &directory.join("index.json"),
    crate::session::INDEX_BYTES,
    |writer| {
      serde_json::to_writer(writer, &index)?;
      return Ok(());
    },
  );
}

/// Write one trace to a new directory without replacing an older save.
pub(super) fn write_trace(
  directory: &Path,
  summary: &Summary,
  names: &BTreeMap<ThreadId, String>,
  events: &mut [impl HostRecord],
  passes: &[GpuPass],
  window: Option<&super::rolling::Window>,
) -> Result<(), SessionError> {
  let mut metrics = BTreeMap::new();
  for metric in &summary.metrics {
    metrics
      .insert(metric.id, (metric.key.as_str(), metric.kind, metric.stream));
  }

  // Scope guards report at exit. Sort on entry, with longer parents first
  // on ties, so viewers see nesting even if all events share a thread.
  events.sort_by_key(|record| {
    let (_, event, _) = record.parts();
    let (time, depth_order) = match event.payload {
      Payload::Scope { start, id, .. } => (start, id.0),
      _ => (event.time, u64::MAX),
    };
    return (time, depth_order);
  });

  if let Some(root) = directory.parent() {
    fs::create_dir_all(root).map_err(|cause| SessionError::Storage {
      path: root.to_owned(),
      cause,
    })?;
  }
  fs::create_dir(directory).map_err(|cause| SessionError::Storage {
    path: directory.to_owned(),
    cause,
  })?;

  publish(
    &directory.join("trace.json"),
    crate::session::TRACE_BYTES,
    |writer| {
      writer.write_all(b"{\"traceEvents\":[")?;
      let mut first = true;
      let mut emit = |entry: Value| -> io::Result<()> {
        if !first {
          writer.write_all(b",")?;
        }
        first = false;
        serde_json::to_writer(&mut *writer, &entry)?;
        return Ok(());
      };

      for (thread, name) in names {
        emit(json!({
          "ph": "M", "name": "thread_name", "pid": 1, "tid": thread,
          "args": { "name": name }
        }))?;
      }
      for record in events.iter() {
        let (thread, event, ordinal) = record.parts();
        let definition = metrics.get(&event.metric).ok_or_else(|| {
          io::Error::new(
            io::ErrorKind::InvalidData,
            "unregistered capture metric",
          )
        })?;
        let mut value = trace_event(thread, event, definition.0);
        if let Some(identity) = ordinal {
          value["lambda"]["ordinal"] = json!(identity);
        }
        emit(value)?;
      }

      writer.write_all(
        b"],\"lambda\":{\"version\":1,\"time_unit\":\"ns\",\"session\":",
      )?;
      serde_json::to_writer(&mut *writer, &summary.session)?;
      writer.write_all(b",\"gaps\":")?;
      serde_json::to_writer(&mut *writer, &summary.gaps)?;
      writer.write_all(b",\"coverage\":")?;
      serde_json::to_writer(&mut *writer, &summary.coverage)?;

      // Session-wide groups cannot describe a shorter rolling window.
      if let Some(stacks) = &summary.allocation_stacks {
        if window.is_none() {
          writer.write_all(b",\"allocation_stacks\":")?;
          serde_json::to_writer(&mut *writer, stacks)?;
        }
      }
      if let Some(scopes) = &summary.allocation_scopes {
        if window.is_none() {
          writer.write_all(b",\"allocation_scopes\":")?;
          serde_json::to_writer(&mut *writer, scopes)?;
        }
      }
      if let Some(report) = &summary.heap {
        if window.is_none() {
          writer.write_all(b",\"heap\":")?;
          serde_json::to_writer(&mut *writer, report)?;
        }
      }

      if let Some(memory) = &summary.process_memory {
        // The latest reading may fall outside a saved window. Only the
        // sampling policy applies to every range in the session.
        writer.write_all(b",\"process_memory\":")?;
        serde_json::to_writer(
          &mut *writer,
          &json!({
            "measure": memory.measure, "interval_ns": memory.interval_ns,
          }),
        )?;
      }
      if let Some(bounds) = window {
        writer.write_all(b",\"window\":")?;
        serde_json::to_writer(&mut *writer, bounds)?;
      }

      // Keep pass and draw results separate so older viewers cannot add
      // draw times to the enclosing pass. Neither clock implies a CPU span.
      for (draw, key) in [(false, "gpu_passes"), (true, "gpu_draws")] {
        let mut selected =
          passes.iter().filter(|pass| pass.draw.is_some() == draw);
        if let Some(first) = selected.next() {
          write!(writer, r#","{key}":["#)?;
          serde_json::to_writer(&mut *writer, &first.trace_value())?;
          for pass in selected {
            writer.write_all(b",")?;
            serde_json::to_writer(&mut *writer, &pass.trace_value())?;
          }
          writer.write_all(b"]")?;
        }
      }

      return writer.write_all(b"}}\n");
    },
  )?;

  return Ok(());
}

/// Convert inclusive event timestamps to half-open coverage boundaries.
fn after(time: Timestamp) -> Result<u64, SessionError> {
  return time.0.checked_add(1).ok_or(SessionError::Invalid(
    "event timestamp exceeds the session clock",
  ));
}

/// Split coverage at gaps and merge overlapping losses on different threads.
pub(super) fn coverage(
  summary: &Summary,
  enabled: &[Stream],
  pending: bool,
) -> Vec<Coverage> {
  let mut result = Vec::new();

  for stream in STREAMS {
    let device = stream == Stream::Gpu && !summary.gpu.is_empty();
    if !device
      && !enabled.contains(&stream)
      && !summary.metrics.iter().any(|metric| metric.stream == stream)
      && !summary.gaps.iter().any(|gap| gap.stream == stream)
    {
      continue;
    }

    let available = if stream == Stream::AllocationStacks {
      match &summary.allocation_stacks {
        Some(report) if report.status != crate::StackStatus::Available => {
          CoverageStatus::Unsupported
        }
        Some(report) if report.policy.every > 1 => CoverageStatus::Sampled,
        _ => CoverageStatus::Complete,
      }
    } else if stream == Stream::AllocationScopes {
      match &summary.allocation_scopes {
        Some(crate::AllocationReport::MissingAllocator) => {
          CoverageStatus::Unsupported
        }
        Some(crate::AllocationReport::Overflow) => CoverageStatus::Lost,
        _ => CoverageStatus::Complete,
      }
    } else if stream == Stream::Allocations {
      match summary.heap {
        Some(crate::HeapReport::MissingAllocator) => {
          CoverageStatus::Unsupported
        }
        Some(crate::HeapReport::Overflow) => CoverageStatus::Lost,
        _ => CoverageStatus::Complete,
      }
    } else if stream == Stream::Resources && summary.process_memory.is_some() {
      // This describes the collection policy. The latest query has its
      // own status, which must not overwrite earlier successful readings.
      CoverageStatus::Sampled
    } else if pending && stream == Stream::Gpu {
      CoverageStatus::Pending
    } else if device && summary.gpu.values().any(|total| total.unsupported > 0)
    {
      CoverageStatus::Unsupported
    } else if device && summary.gpu.values().any(|total| total.disabled > 0) {
      CoverageStatus::Disabled
    } else {
      CoverageStatus::Complete
    };

    let mut ranges: Vec<_> = summary
      .gaps
      .iter()
      .filter(|gap| gap.stream == stream)
      .map(|gap| (gap.first.0, gap.last.0 + 1))
      .collect();
    ranges.sort_unstable();
    let mut cursor = 0;

    let mut append = |start, end, status| {
      if start < end {
        result.push(Coverage {
          stream,
          start_ns: Timestamp(start),
          end_ns: Timestamp(end),
          status,
        });
      }
    };

    for (start, end) in ranges {
      append(cursor, start, available);
      append(cursor.max(start), end, CoverageStatus::Lost);
      cursor = cursor.max(end);
    }
    append(cursor, summary.elapsed_ns, available);
  }

  return result;
}

/// Limit bytes after JSON escaping and buffering. This keeps writes bounded
/// without retaining a second serialized copy of a large recording.
struct Limited<Destination> {
  /// Underlying writer receiving bytes that fit within the budget.
  destination: Destination,
  /// Maximum number of bytes accepted for this artifact.
  limit: u64,
  /// Bytes already passed to the destination.
  written: u64,
}

impl<Destination: Write> Write for Limited<Destination> {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    if bytes.len() as u64 > self.limit - self.written {
      return Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
          "recording exceeds the {} byte reader limit, reduce \
           metric names or capture size",
          self.limit
        ),
      ));
    }
    let count = self.destination.write(bytes)?;
    self.written += count as u64;
    return Ok(count);
  }

  fn flush(&mut self) -> io::Result<()> {
    return self.destination.flush();
  }
}

/// Reject a dictionary that cannot fit even before runtime measurements.
/// The final publication also checks metadata and dynamically added data.
pub(super) fn check_dictionary(
  metrics: &[crate::MetricDefinition],
) -> Result<(), SessionError> {
  let budget = Limited {
    destination: io::sink(),
    limit: crate::summary::MAXIMUM_SUMMARY_BYTES,
    written: 0,
  };
  return serde_json::to_writer(budget, metrics).map_err(|_| {
    return SessionError::Invalid(
      "metric definitions exceed the 16 MiB summary limit, \
       use fewer or shorter names and units",
    );
  });
}

/// Flush a complete sibling file before making it visible under its final
/// name. An interrupted write leaves only a temporary file.
pub(super) fn publish(
  path: &Path,
  limit: u64,
  write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<(), SessionError> {
  let temporary = path.with_added_extension("partial");
  let failure = |cause| SessionError::Storage {
    path: path.to_owned(),
    cause,
  };
  let file = File::create_new(&temporary).map_err(failure)?;
  let mut writer = BufWriter::new(Limited {
    destination: file,
    limit,
    written: 0,
  });
  write(&mut writer).map_err(failure)?;
  writer.flush().map_err(failure)?;
  drop(writer);
  fs::rename(temporary, path).map_err(failure)?;
  return Ok(());
}

/// Check the inclusive byte boundary with an escaped newline and verify
/// that a failed replacement leaves the previous checkpoint readable.
#[test]
fn publication_respects_encoded_reader_limit() {
  let root =
    std::env::temp_dir().join(format!("lambda-budget-{}", std::process::id()));
  fs::create_dir_all(&root).unwrap();
  let path = root.join("index.json");
  for (label, length) in [("a\n", 5), ("ab\n", 6), ("abc\n", 7)] {
    let result = publish(&path, 6, |writer| {
      serde_json::to_writer(writer, label)?;
      return Ok(());
    });
    if length <= 6 {
      result.unwrap();
      assert_eq!(fs::metadata(&path).unwrap().len(), length);
    } else {
      assert!(result.unwrap_err().to_string().contains("reader limit"));
      assert_eq!(
        fs::read(&path).unwrap(),
        serde_json::to_vec("ab\n").unwrap()
      );
    }
  }
  fs::remove_dir_all(root).unwrap();
}

/// Simulate a full disk after a prefix has reached the temporary file.
/// The prior checkpoint must stay readable and no partial segment may
/// become visible under its final name.
#[test]
fn full_disk_cannot_replace_a_complete_file() {
  let root =
    std::env::temp_dir().join(format!("lambda-full-{}", std::process::id()));
  fs::create_dir_all(&root).unwrap();
  let index = root.join("index.json");
  publish(&index, crate::session::INDEX_BYTES, |writer| {
    writer.write_all(b"previous checkpoint")
  })
  .unwrap();
  let segment = root.join("1.lps");
  for path in [&index, &segment] {
    let error = publish(path, crate::session::INDEX_BYTES, |writer| {
      writer.write_all(b"prefix")?;
      writer.flush()?;
      return Err(io::Error::from(io::ErrorKind::StorageFull));
    })
    .unwrap_err();
    let SessionError::Storage {
      path: failed,
      cause,
    } = error
    else {
      panic!("expected storage error")
    };
    assert_eq!(failed, *path);
    assert_eq!(cause.kind(), io::ErrorKind::StorageFull);
    assert_eq!(
      fs::read(path.with_added_extension("partial")).unwrap(),
      b"prefix"
    );
    assert_eq!(fs::read(&index).unwrap(), b"previous checkpoint");
    assert!(!segment.exists());
  }
  fs::remove_dir_all(root).unwrap();
}
