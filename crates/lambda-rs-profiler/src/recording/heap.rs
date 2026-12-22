//! Publish cumulative heap activity from the recorder consumer.

use super::{
  Event,
  Observation,
  Payload,
  ProcessSampler,
  SampleSource,
};
use crate::{
  Gap,
  HeapReport,
  HeapTotals,
  Stream,
  ThreadId,
  Timestamp,
};

/// Session inputs that operate independently of application thread buffers.
#[derive(Default)]
pub struct BackgroundSources {
  /// Preallocated audio callback summaries.
  pub callbacks: Option<Box<dyn SampleSource>>,
  /// An isolated process memory worker.
  pub process: Option<ProcessSampler>,
  /// Heap counters updated directly by the installed allocator.
  pub heap: Option<Box<dyn HeapSource>>,
}

/// Independently selected observations collected by the background worker.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HeapSample {
  /// Latest totals when that stream is selected.
  pub totals: Option<HeapReport>,
  /// Refreshed allocation groups, absent when unchanged or disabled.
  pub scopes: Option<crate::AllocationReport>,
}

/// A session lease on bounded counters. No allocator call waits for a read.
pub trait HeapSource: Send {
  /// Read a consistent aggregate without blocking active writers.
  ///
  /// # Returns
  /// The latest report, or `None` if an overlapping update requires a retry.
  fn read(&self) -> Option<HeapSample>;

  /// Resolve newly retained stack samples on the recorder worker.
  ///
  /// # Arguments
  /// - `_output` - Previous publication, extended only with complete samples.
  ///
  /// # Returns
  /// False when a concurrent allocator transaction requires another poll.
  fn read_stacks(&self, _output: &mut Option<crate::StackReport>) -> bool {
    return true;
  }
}

/// Reserved separately from application, audio, and process tracks.
pub(super) const TRACK: ThreadId = ThreadId(u32::MAX - 1);

/// Cumulative gauges. Register before the first operation in a session.
pub const HEAP_METRICS: [(&str, &str); 7] = [
  ("heap.allocations", "count"),
  ("heap.zeroed_allocations", "count"),
  ("heap.reallocations", "count"),
  ("heap.frees", "count"),
  ("heap.allocated_bytes", "bytes"),
  ("heap.freed_bytes", "bytes"),
  ("heap.net_bytes", "bytes"),
];

/// Trace only changed batches. A timestamp describes the observation of
/// cumulative activity, never a reconstructed individual allocation time.
///
/// # Arguments
/// - `totals` - Current cumulative heap accounting.
/// - `previous` - Last reported totals or status, if any.
/// - `time` - Session timestamp of the current sample.
/// - `submit` - Consumer receiving changed heap observations.
pub(super) fn publish(
  totals: HeapTotals,
  previous: Option<HeapReport>,
  time: Timestamp,
  mut submit: impl FnMut(Observation),
) {
  let skipped = match previous {
    Some(HeapReport::Measured(earlier)) => earlier.skipped,
    _ => 0,
  };
  if totals.skipped > skipped {
    submit(Observation::Gap(Gap {
      reason: None,
      thread: TRACK,
      stream: Stream::Allocations,
      first: time,
      last: time,
      count: totals.skipped - skipped,
    }));
  }

  let values = [
    totals.allocations as f64,
    totals.zeroed_allocations as f64,
    totals.reallocations as f64,
    totals.frees as f64,
    totals.allocated_bytes as f64,
    totals.freed_bytes as f64,
    totals.net_bytes as f64,
  ];
  for ((metric, _), value) in HEAP_METRICS.into_iter().zip(values) {
    submit(Observation::Named(
      TRACK,
      Event {
        metric,
        stream: Stream::Allocations,
        frame: None,
        time,
        payload: Payload::Counter(value),
      },
    ));
  }
}
