//! The recorder consumer hands off whole batches without waiting for disk.
//! The writer resolves only referenced names and emits files in queue order.

use std::{
  collections::{
    BTreeMap,
    BTreeSet,
  },
  fs,
  io::{
    self,
  },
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
  Gap,
  MetricDefinition,
  MetricId,
  MetricKind,
  SegmentHeader,
  SegmentRecord,
  SegmentStatistics,
  SessionId,
  Stream,
  Summary,
  ThreadId,
};

const WAITING: usize = 4;

/// Owned records handed to the writer with their dictionary updates.
struct Batch {
  /// Zero-based position of the first record in the recording.
  first_record: u64,
  /// Records in submission order, moved into the writer queue.
  records: Vec<SegmentRecord>,
  /// New definitions sent once, after the batch is admitted.
  additions: Vec<MetricDefinition>,
}

/// Writer-owned publication results consumed during session finalization.
#[derive(Default)]
pub(super) struct Catalog {
  /// Index entries for segments published successfully.
  pub(super) entries: Vec<CaptureEntry>,
  /// Per-segment counter lookup, omitted when its bounded budget fills.
  pub(super) counter_tracks: Vec<crate::session::SegmentTracks>,
  /// Number of indexed producer and counter entries across all segments.
  track_count: usize,
  /// Write failure reported when the worker finishes, if any.
  pub(super) error: Option<SessionError>,
  /// Unwritten ranges grouped by producer and stream key.
  pub(super) losses: BTreeMap<(ThreadId, u8), Gap>,
  /// Maximum cumulative segment bytes, or no explicit disk budget.
  byte_limit: Option<u64>,
  /// Records the writer could not publish.
  unsaved: u64,
  /// Records preserved in completed segments.
  written: u64,
  /// Total bytes in published segments.
  bytes: u64,
}

/// Collect bounded batches and hand them to a dedicated storage thread.
pub(super) struct Continuous {
  /// Maximum records held in one batch before a flush.
  capacity: usize,
  /// Stream offset assigned to the next batch, including preceding gaps.
  first_record: u64,
  /// Number of dictionary entries already handed to the writer.
  definitions: usize,
  /// Current batch owned exclusively by the consumer until handoff.
  records: Vec<SegmentRecord>,
  /// Bounded queue used for nonblocking transfers to the writer.
  sender: SyncSender<Batch>,
  /// Join handle returning published segments and storage failures.
  writer: JoinHandle<Catalog>,
}

impl Continuous {
  /// Prepare one isolated writer before any measured allocation.
  ///
  /// # Arguments
  /// - `root` - Session directory for the segment files.
  /// - `names` - Shared registry of producer labels.
  /// - `summary` - Session summary receiving the initial writer statistics.
  /// - `max_events` - Upper bound on records buffered in one batch.
  /// - `byte_limit` - Optional cumulative limit on published segment bytes.
  /// - `heap` - Whether to exclude the writer from heap accounting.
  ///
  /// # Returns
  /// A bounded batch producer connected to the background writer.
  ///
  /// # Errors
  /// Reports failure to start the isolated writer.
  pub(super) fn prepare(
    root: &Path,
    names: Names,
    summary: &mut Summary,
    max_events: usize,
    byte_limit: Option<u64>,
    heap: bool,
  ) -> Result<Self, SessionError> {
    let session = summary.session;
    let directory = root.join(session.0.to_string());
    let capacity = max_events.min(MAX_RECORDS);
    if let Some(buffers) = &mut summary.buffers {
      buffers.detail_capacity = capacity;
      buffers.detail_bytes = (capacity * size_of::<SegmentRecord>()) as u64;
    }

    let (sender, receiver) = sync_channel::<Batch>(WAITING);
    let writer = spawn_worker("lambda-segments", heap, move || {
      let mut catalog = Catalog {
        byte_limit,
        ..Default::default()
      };
      let mut definitions = BTreeMap::new();

      for mut batch in receiver {
        if catalog.error.is_none() {
          match catalog.write(
            &directory,
            session,
            &names,
            &mut definitions,
            &mut batch,
          ) {
            Ok(()) => {
              // Checkpoint at powers of two. The total number of entries
              // rewritten over the run stays linear in the file count.
              if catalog.entries.len().is_power_of_two() {
                catalog.error = trace::save_index(
                  &directory,
                  session,
                  catalog.entries.clone(),
                  &[],
                )
                .err();
              }
              continue;
            }
            Err(error) => catalog.error = Some(error),
          }
        }
        catalog.discard(&batch.records);
      }

      return catalog;
    })
    .map_err(SessionError::Recorder)?;

    summary.continuous = Some(SegmentStatistics {
      capacity,
      queue_capacity: WAITING,
      byte_limit,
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
  ///
  /// # Arguments
  /// - `summary` - Source of definitions added since the last successful
  ///   handoff.
  ///
  /// # Returns
  /// The buffered records and any new definitions needed to decode them.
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
  ///
  /// # Arguments
  /// - `record` - Next event or device measurement in session order.
  /// - `summary` - Recording statistics and metric dictionary for the batch.
  ///
  /// # Returns
  /// Rejected records when handoff fails, or `None` when buffered or accepted.
  pub(super) fn push(
    &mut self,
    record: SegmentRecord,
    summary: &mut Summary,
  ) -> Option<Vec<SegmentRecord>> {
    if self.records.is_empty() {
      self.records.reserve_exact(self.capacity);
    }
    self.records.push(record);
    if let Some(buffers) = &mut summary.buffers {
      buffers.detail_peak = buffers.detail_peak.max(self.records.len());
      buffers.detail_bytes = buffers
        .detail_bytes
        .max((self.records.capacity() * size_of::<SegmentRecord>()) as u64);
    }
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
  ///
  /// # Arguments
  /// - `summary` - Destination for final byte, record and unsaved counts.
  ///
  /// # Returns
  /// Catalog of published segments, including any storage failure.
  ///
  /// # Errors
  /// Reports a failed writer thread if its catalog cannot be recovered.
  pub(super) fn finish(
    mut self,
    summary: &mut Summary,
  ) -> Result<Catalog, SessionError> {
    if !self.records.is_empty() {
      let batch = self.batch(summary);
      // A disconnected receiver returns its original error through join.
      let _ = self.sender.send(batch);
    }
    drop(self.sender);
    let catalog = self
      .writer
      .join()
      .map_err(|_| SessionError::Recorder(RecorderError::ConsumerFailed))?;
    if let Some(statistics) = &mut summary.continuous {
      statistics.bytes = catalog.bytes;
      statistics.written = catalog.written;
      statistics.unsaved = catalog.unsaved;
    }
    return Ok(catalog);
  }
}

impl Catalog {
  /// Drain the bounded channel after a storage failure without attempting
  /// another detail write. Retain one loss range per producer and stream.
  ///
  /// # Arguments
  /// - `records` - Unwritten records whose thread and stream losses need
  ///   accounting.
  fn discard(&mut self, records: &[SegmentRecord]) {
    self.unsaved += records.len() as u64;
    for record in records {
      let (thread, time) = record.origin();
      let stream = match record {
        SegmentRecord::Host(_, event) => event.stream,
        SegmentRecord::Device(pass) => {
          if pass.missing() {
            continue;
          }
          Stream::Gpu
        }
      };
      // Once the writer fails, the remaining suffix is one interruption.
      let gap = Gap {
        reason: None,
        thread,
        stream,
        first: time,
        last: time,
        count: 1,
      };
      self
        .losses
        .entry((thread, stream as u8))
        .and_modify(|previous| super::loss::extend(previous, gap))
        .or_insert(gap);
    }
  }

  /// Keep only the index in memory after writing each segment.
  ///
  /// # Arguments
  /// - `directory` - Directory for independently readable segments.
  /// - `session` - Recording identity written into the segment header.
  /// - `names` - Shared registry used to resolve producer names.
  /// - `definitions` - Writer dictionary extended by this batch.
  /// - `batch` - Records and definitions to encode and publish.
  ///
  /// # Returns
  /// Success once the segment is published and indexed.
  ///
  /// # Errors
  /// Reports invalid records, registry failures, storage limits or file errors.
  fn write(
    &mut self,
    directory: &Path,
    session: SessionId,
    names: &Names,
    definitions: &mut BTreeMap<MetricId, MetricDefinition>,
    batch: &mut Batch,
  ) -> Result<(), SessionError> {
    if self.entries.len() >= INDEX_LIMIT {
      return Err(SessionError::Storage {
        path: directory.join("index.json"),
        cause: io::Error::other("continuous segment index capacity reached"),
      });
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

    for metric in batch.additions.drain(..) {
      definitions.insert(metric.id, metric);
    }

    let mut required = BTreeSet::new();
    let mut producers = BTreeSet::new();
    let mut latest = BTreeMap::new();
    for record in &batch.records {
      producers.insert(record.origin().0);
      if let SegmentRecord::Host(thread, event) = record {
        let definition = definitions
          .get(&event.metric)
          .ok_or(SessionError::Invalid("unknown segment metric"))?;
        let valid = match (event.payload, definition.kind) {
          (Payload::Marker | Payload::Queue { .. }, MetricKind::Marker) => true,
          (Payload::Counter(value), MetricKind::Counter) => {
            if self.track_count <= INDEX_LIMIT {
              let time =
                latest.entry((*thread, event.metric)).or_insert(event.time);
              *time = (*time).max(event.time);
            }
            value.is_finite()
          }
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
    let header = SegmentHeader {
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
    };
    let entry = header.entry();

    let path = directory.join(&entry.path);
    let bytes =
      header
        .encode(&batch.records)
        .map_err(|cause| SessionError::Storage {
          path: path.clone(),
          cause,
        })?;

    if let Some(limit) = self.byte_limit {
      if bytes.len() as u64 > limit.saturating_sub(self.bytes) {
        return Err(SessionError::Storage {
          path,
          cause: io::Error::other(format!(
            "segment byte limit {limit} reached after {} bytes",
            self.bytes
          )),
        });
      }
    }

    trace::publish(&path, crate::segment::MAX_BYTES, |output| {
      output.write_all(&bytes)
    })?;

    self.bytes += bytes.len() as u64;
    self.written += header.count as u64;
    if self.track_count <= INDEX_LIMIT {
      let mut tracks = Vec::new();
      let mut producers: BTreeSet<_> = header.threads.keys().copied().collect();
      for ((thread, metric), time) in latest {
        producers.remove(&thread);
        tracks.push((thread, Some(metric), time));
      }
      for thread in producers {
        tracks.push((thread, None, crate::Timestamp(entry.start_ns)));
      }
      self.track_count += tracks.len();
      if self.track_count <= INDEX_LIMIT {
        self.counter_tracks.push(tracks);
      } else {
        // Keep the entire version-one file inventory on large recordings.
        self.counter_tracks.clear();
      }
    }
    self.entries.push(entry);
    return Ok(());
  }
}
