//! The recorder consumer hands off whole batches without waiting for disk.
//! The writer resolves only referenced names and emits files in queue order.

use std::{
  collections::{
    BTreeMap,
    BTreeSet,
  },
  fs,
  io::Write,
  path::Path,
  sync::mpsc::{
    sync_channel,
    SyncSender,
    TrySendError,
  },
  thread::JoinHandle,
};

use super::{
  manual::Names,
  spawn_worker,
  trace,
  RecorderError,
  SessionError,
};
use crate::{
  event::Payload,
  segment::{
    bounds,
    MAX_RECORDS,
  },
  session::INDEX_LIMIT,
  CaptureEntry,
  MetricDefinition,
  MetricId,
  MetricKind,
  Segment,
  SegmentHeader,
  SegmentRecord,
  SegmentStatistics,
  SessionId,
  Summary,
};

const WAITING: usize = 4;

struct Batch {
  first_record: u64,
  records: Vec<SegmentRecord>,
  // Definitions only grow. Send each addition once after admission.
  additions: Vec<MetricDefinition>,
}

#[derive(Default)]
struct Catalog {
  entries: Vec<CaptureEntry>,
  written: u64,
  bytes: u64,
}

pub(super) struct Continuous {
  capacity: usize,
  first_record: u64,
  definitions: usize,
  records: Vec<SegmentRecord>,
  sender: SyncSender<Batch>,
  writer: JoinHandle<Result<Catalog, SessionError>>,
}

impl Continuous {
  /// Prepare one isolated writer before any measured allocation.
  pub(super) fn prepare(
    root: &Path,
    names: Names,
    summary: &mut Summary,
    max_events: usize,
    heap: bool,
  ) -> Result<Self, SessionError> {
    let session = summary.session;
    let directory = root.join(session.0.to_string());
    let capacity = max_events.min(MAX_RECORDS);
    let (sender, receiver) = sync_channel::<Batch>(WAITING);
    let writer = spawn_worker("lambda-segments", heap, move || {
      let mut catalog = Catalog::default();
      let mut definitions = BTreeMap::new();
      for batch in receiver {
        catalog.write(&directory, session, &names, &mut definitions, batch)?;
      }
      return Ok(catalog);
    })
    .map_err(SessionError::Recorder)?;
    summary.continuous = Some(SegmentStatistics {
      capacity,
      queue_capacity: WAITING,
      ..Default::default()
    });
    return Ok(Self {
      capacity,
      first_record: 0,
      definitions: 0,
      records: Vec::with_capacity(capacity),
      sender,
      writer,
    });
  }

  /// Move records once. Only advance the dictionary watermark after a
  /// successful handoff, even if new labels first appeared in a lost batch.
  fn batch(&mut self, summary: &Summary) -> Batch {
    let first_record = self.first_record;
    self.first_record += self.records.len() as u64;
    return Batch {
      first_record,
      records: std::mem::take(&mut self.records),
      additions: summary.metrics[self.definitions..].to_vec(),
    };
  }

  /// Return rejected records to the consumer for normal gap accounting.
  pub(super) fn push(
    &mut self,
    record: SegmentRecord,
    summary: &mut Summary,
  ) -> Option<Vec<SegmentRecord>> {
    if self.records.is_empty() {
      self.records.reserve_exact(self.capacity);
    }
    self.records.push(record);
    if self.records.len() < self.capacity {
      return None;
    }
    let batch = self.batch(summary);
    if let Err(error) = self.sender.try_send(batch) {
      let records = match error {
        TrySendError::Full(batch) | TrySendError::Disconnected(batch) => {
          batch.records
        }
      };
      if let Some(statistics) = &mut summary.continuous {
        statistics.dropped += records.len() as u64;
      }
      return Some(records);
    }
    self.definitions = summary.metrics.len();
    return None;
  }

  /// Only the finalizing consumer waits for a partial tail and disk flush.
  pub(super) fn finish(
    mut self,
    summary: &mut Summary,
  ) -> Result<Vec<CaptureEntry>, SessionError> {
    if !self.records.is_empty() {
      let batch = self.batch(summary);
      // A disconnected receiver returns its original error through join.
      let _ = self.sender.send(batch);
    }
    drop(self.sender);
    let catalog = self
      .writer
      .join()
      .map_err(|_| SessionError::Recorder(RecorderError::ConsumerFailed))??;
    if let Some(statistics) = &mut summary.continuous {
      statistics.bytes = catalog.bytes;
      statistics.written = catalog.written;
    }
    return Ok(catalog.entries);
  }
}

impl Catalog {
  /// Keep only the index in memory after writing each segment.
  fn write(
    &mut self,
    directory: &Path,
    session: SessionId,
    names: &Names,
    definitions: &mut BTreeMap<MetricId, MetricDefinition>,
    batch: Batch,
  ) -> Result<(), SessionError> {
    if self.entries.len() >= INDEX_LIMIT {
      return Err(SessionError::Invalid(
        "continuous segment index capacity reached",
      ));
    }
    if self.entries.is_empty() {
      let path = directory.join("segments");
      fs::create_dir_all(directory).map_err(|cause| SessionError::Storage {
        path: directory.to_owned(),
        cause,
      })?;
      fs::create_dir(&path)
        .map_err(|cause| SessionError::Storage { path, cause })?;
    }
    for metric in batch.additions {
      definitions.insert(metric.id, metric);
    }
    let mut required = BTreeSet::new();
    let mut producers = BTreeSet::new();
    for record in &batch.records {
      producers.insert(record.origin().0);
      if let SegmentRecord::Host(_, event) = record {
        let definition = definitions
          .get(&event.metric)
          .ok_or(SessionError::Invalid("unknown segment metric"))?;
        let valid = match (event.payload, definition.kind) {
          (Payload::Marker, MetricKind::Marker) => true,
          (Payload::Counter(value), MetricKind::Counter) => value.is_finite(),
          (Payload::Scope { start, .. }, MetricKind::Scope) => {
            start <= event.time
          }
          _ => false,
        };
        if !valid || definition.stream != event.stream {
          return Err(SessionError::Invalid("incompatible segment payload"));
        }
        required.insert(event.metric);
      }
    }
    let threads = {
      let registry = names
        .lock()
        .map_err(|_| SessionError::Invalid("thread registry unavailable"))?;
      producers
        .into_iter()
        .map(|thread| {
          let name = registry
            .get(&thread)
            .cloned()
            .unwrap_or_else(|| format!("Thread {}", thread.0));
          (thread, name)
        })
        .collect()
    };
    let (start_ns, end_ns, first_frame, last_frame) = bounds(&batch.records)
      .ok_or(SessionError::Invalid("invalid continuous time range"))?;
    let segment = Segment {
      header: SegmentHeader {
        session,
        number: self.entries.len() as u64 + 1,
        first_record: batch.first_record,
        count: batch.records.len(),
        time_unit: "ns".into(),
        start_ns,
        end_ns,
        first_frame,
        last_frame,
        metrics: required
          .into_iter()
          .filter_map(|metric| definitions.get(&metric).cloned())
          .collect(),
        threads,
      },
      records: batch.records,
    };
    let entry = segment.header.entry();
    let path = directory.join(&entry.path);
    let bytes = segment.encode().map_err(|cause| SessionError::Storage {
      path: path.clone(),
      cause,
    })?;
    trace::publish(&path, |output| output.write_all(&bytes))?;
    self.bytes += bytes.len() as u64;
    self.written += segment.header.count as u64;
    self.entries.push(entry);
    return Ok(());
  }
}
