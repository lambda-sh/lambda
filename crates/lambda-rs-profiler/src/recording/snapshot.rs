//! Bounded publication from the consumer to independent readers.
//!
//! Only aggregate values cross this boundary. A reader holds neither event
//! buffers nor the publication lock while inspecting a snapshot.

mod self_time;

use std::{
  collections::BTreeMap,
  sync::{
    Arc,
    Mutex,
    Weak,
  },
};

use super::{
  dictionary::Dictionary,
  trace,
  Event,
  GpuPass,
  Payload,
};
use crate::{
  GpuTotals,
  MetricId,
  ScopeTotals,
  SessionId,
  Stream,
  Summary,
};

/// A live view updates at most ten times a second, independently of frames.
const PERIOD_NS: u64 = 100_000_000;
/// Bound distinct historical versions held through a single shared handle.
const MAX_VERSIONS: usize = 3;

pub use crate::Recent;

/// One immutable publication from a session's background consumer.
pub struct Snapshot {
  /// Publication number starting at one within this session.
  pub sequence: u64,
  /// True after the final device drain and scope reconciliation.
  pub finalized: bool,
  /// True while unresolved submissions can still change pass totals.
  pub gpu_pending: bool,
  /// Cumulative measurements through this publication.
  pub summary: Summary,
  /// Measurements processed since the preceding publication.
  pub recent: Recent,
}

/// One session's snapshot mailbox with bounded reader-held versions.
#[derive(Default)]
struct Slot {
  /// Owner permitted to replace the published snapshot.
  session: Option<SessionId>,
  /// Most recent immutable view available to new readers.
  latest: Option<Arc<Snapshot>>,
  /// Weak references used to bound publications without pinning old views.
  issued: [Weak<Snapshot>; MAX_VERSIONS],
}

/// A reusable single-publication mailbox shared by all profiler clones.
#[derive(Clone, Default)]
pub struct Snapshots(Arc<Mutex<Slot>>);

impl Snapshots {
  /// Read the most recent version without waiting for the worker.
  ///
  /// # Returns
  /// A shared view, or `None` before publication, during replacement, or
  /// while three distinct older versions remain held. Repeated reads of
  /// the same publication share one allocation.
  pub fn latest(&self) -> Option<Arc<Snapshot>> {
    let mut slot = self.0.try_lock().ok()?;
    let current = slot.latest.as_ref()?.clone();
    let version = Arc::downgrade(&current);
    if !slot.issued.iter().any(|old| old.ptr_eq(&version)) {
      let available =
        slot.issued.iter_mut().find(|old| old.strong_count() == 0)?;
      *available = version;
    }
    return Some(current);
  }

  /// Replace the current snapshot unless a newer recording took ownership.
  ///
  /// # Arguments
  /// - `snapshot` - Completed view, shared immutably with readers.
  fn replace(&self, snapshot: Arc<Snapshot>) {
    let previous = {
      let mut slot = self.0.lock().unwrap_or_else(|error| error.into_inner());
      if slot.session != Some(snapshot.summary.session) {
        return;
      }
      slot.latest.replace(snapshot)
    };
    drop(previous);
  }

  /// Invalidate the previous session before accepting any new work.
  ///
  /// # Arguments
  /// - `session` - Identity of the new recording.
  /// - `enabled` - Measurement streams selected at startup.
  ///
  /// # Returns
  /// Fresh aggregates targeting this reader and session.
  pub(super) fn begin(
    &self,
    session: SessionId,
    enabled: &[Stream],
  ) -> Aggregates {
    let previous = {
      let mut slot = self.0.lock().unwrap_or_else(|error| error.into_inner());
      slot.session = Some(session);
      slot.latest.take()
    };
    drop(previous);
    return Aggregates {
      destination: Some(self.clone()),
      enabled: enabled.to_vec(),
      ..Aggregates::default()
    };
  }
}

/// Worker-only aggregates. Registered metrics, pass labels and a bounded
/// set of unresolved scope links determine storage, independent of runtime.
#[derive(Default)]
pub(super) struct Aggregates {
  /// Optional mailbox. Saved intervals do not require a live reader.
  destination: Option<Snapshots>,
  /// Streams selected for the lifetime of this recording.
  pub(super) enabled: Vec<Stream>,
  /// Monotonic publication number within the current session.
  sequence: u64,
  /// Beginning of the recent statistics window in session nanoseconds.
  start_ns: u64,
  /// Whether device measurements remain outstanding at the last poll.
  pending: bool,
  /// Parent and child intervals needed to determine complete self time.
  self_times: self_time::SelfTimes,
  /// Scope aggregates accumulated since the recording began.
  scopes: BTreeMap<MetricId, ScopeTotals>,
  /// Scope aggregates for the current publication window.
  recent_scopes: BTreeMap<MetricId, ScopeTotals>,
  /// Pass totals by label for the current publication window.
  recent_gpu: BTreeMap<String, GpuTotals>,
}

impl Aggregates {
  /// Child scopes can cross publications. Defer exclusive time until all
  /// available children have been reconciled at finalization.
  ///
  /// # Arguments
  /// - `event` - Resolved observation contributing to recent and cumulative
  ///   statistics.
  pub(super) fn observe(&mut self, event: Event) {
    let Payload::Scope { start, .. } = event.payload else {
      return;
    };
    let duration = event.time.0.saturating_sub(start.0);
    for values in [&mut self.scopes, &mut self.recent_scopes] {
      let totals = values.entry(event.metric).or_insert(ScopeTotals {
        metric: event.metric,
        count: 0,
        inclusive_ns: 0,
        self_ns: None,
      });
      totals.count += 1;
      totals.inclusive_ns = totals.inclusive_ns.saturating_add(duration);
    }
  }

  /// Resolve nesting before rolling history can expire or a continuous
  /// segment can leave memory. Manual captures retain all accepted events
  /// for a single reconciliation at stop.
  ///
  /// # Arguments
  /// - `thread` - Owner of the scope identifiers in the observation.
  /// - `event` - Observation to aggregate before releasing its detail.
  pub(super) fn observe_streamed(
    &mut self,
    thread: crate::ThreadId,
    event: Event,
  ) {
    self.observe(event);
    self.self_times.observe(thread, event);
  }

  /// Reconcile every completed call before publishing the final snapshot.
  ///
  /// # Returns
  /// Per-metric cumulative scope totals with self time where all links resolve.
  pub(super) fn final_scope_totals(&self) -> Vec<ScopeTotals> {
    return self
      .scopes
      .values()
      .cloned()
      .map(|mut scope| {
        scope.self_ns = self.self_times.total(scope.metric, scope.count);
        return scope;
      })
      .collect();
  }

  /// Accumulate each terminal pass once, including unavailable outcomes.
  ///
  /// # Arguments
  /// - `pass` - Completed device result to include in the current interval.
  pub(super) fn pass(&mut self, pass: &GpuPass) {
    pass.accumulate(&mut self.recent_gpu);
  }

  /// Copy aggregates at a fixed cadence. Never scan the detailed trace
  /// or block an application thread to assemble the live view.
  ///
  /// # Arguments
  /// - `elapsed_ns` - Time since recording began in nanoseconds.
  /// - `pending` - Whether outstanding GPU results can change the aggregate.
  /// - `summary` - Current cumulative session measurements.
  /// - `dictionary` - Counter aggregates whose interval values reset on
  ///   publication.
  pub(super) fn poll(
    &mut self,
    elapsed_ns: u64,
    pending: bool,
    summary: &Summary,
    dictionary: &mut Dictionary,
  ) {
    if elapsed_ns.saturating_sub(self.start_ns) < PERIOD_NS
      && (self.sequence > 0 || !pending)
    {
      return;
    }
    self.pending = pending;
    let end = summary
      .gaps
      .iter()
      .fold(elapsed_ns, |end, gap| end.max(gap.last.0.saturating_add(1)));
    if self.destination.is_none() {
      // Match saved interval boundaries without cloning a cumulative view.
      self.interval(end, dictionary);
      return;
    }
    let mut cumulative = summary.clone();
    cumulative.elapsed_ns = end;
    cumulative.scopes = self.scopes.values().cloned().collect();
    cumulative.counters = dictionary.counters();
    cumulative.coverage = trace::coverage(&cumulative, &self.enabled, pending);
    let _ = self.publish(cumulative, dictionary, false);
  }

  /// Drain recent statistics once for each live or saved interval.
  ///
  /// # Arguments
  /// - `elapsed_ns` - Exclusive end of the sampling interval.
  /// - `dictionary` - Counter totals to reset for the next interval.
  ///
  /// # Returns
  /// The interval just completed, including its sequence and start time.
  fn interval(
    &mut self,
    elapsed_ns: u64,
    dictionary: &mut Dictionary,
  ) -> Recent {
    self.sequence += 1;
    let recent = Recent {
      sequence: self.sequence,
      start_ns: self.start_ns.min(elapsed_ns),
      counters: dictionary.take_recent(),
      scopes: std::mem::take(&mut self.recent_scopes)
        .into_values()
        .collect(),
      gpu: std::mem::take(&mut self.recent_gpu),
    };
    self.start_ns = elapsed_ns;

    return recent;
  }

  /// Publish the exact summary used by the file writer on the last update.
  ///
  /// # Arguments
  /// - `summary` - Owned cumulative summary for the publication.
  /// - `dictionary` - Counter aggregates contributing to the completed
  ///   interval.
  /// - `finalized` - Whether the session has finished draining.
  ///
  /// # Returns
  /// The last interval for persistence on finalization, or `None` for a live
  /// update.
  pub(super) fn publish(
    &mut self,
    mut summary: Summary,
    dictionary: &mut Dictionary,
    finalized: bool,
  ) -> Option<Arc<Recent>> {
    let recent = self.interval(summary.elapsed_ns, dictionary);
    let last = finalized.then(|| Arc::new(recent.clone()));
    let Some(destination) = &self.destination else {
      return last;
    };
    summary.last_publication = last.clone();
    let snapshot = Arc::new(Snapshot {
      sequence: self.sequence,
      finalized,
      gpu_pending: !finalized && self.pending,
      summary,
      recent,
    });

    destination.replace(snapshot);
    return last;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    SessionId,
    Timestamp,
    SUMMARY_VERSION,
  };

  /// A stalled reader may pin three versions, regardless of how many
  /// subsequent publications and restarts the worker processes.
  #[test]
  fn stalled_reader_does_not_pin_history_or_mix_intervals() {
    let snapshots = Snapshots::default();
    let mut summary = Summary {
      buffers: None,
      version: SUMMARY_VERSION,
      session: SessionId(5),
      elapsed_ns: 0,
      metrics: Vec::new(),
      coverage: Vec::new(),
      gaps: Vec::new(),
      scopes: Vec::new(),
      counters: Vec::new(),
      heap: None,
      allocation_scopes: None,
      allocation_stacks: None,
      metadata: None,
      frames: crate::FrameHistory::default(),
      last_publication: None,
      capture_count: 0,
      continuous: None,
      process_memory: None,
      gpu: BTreeMap::new(),
    };
    let mut dictionary = Dictionary::new(&[]);
    let mut writer = snapshots.begin(summary.session, &[Stream::Application]);

    let mut held = Vec::new();
    for period in 1..=1000 {
      let end = period * PERIOD_NS;
      let sample = dictionary
        .resolve(
          &mut summary.metrics,
          Event {
            stream: Stream::Application,
            metric: "game.steps",
            frame: None,
            time: Timestamp(end - 1),
            payload: Payload::Counter(period as f64),
          },
        )
        .unwrap();
      dictionary.sample(sample);
      writer.poll(end, false, &summary, &mut dictionary);
      if period <= MAX_VERSIONS as u64 {
        let next = snapshots.latest().unwrap();
        assert!(Arc::ptr_eq(&next, &snapshots.latest().unwrap()));
        held.push(next);
      } else {
        assert!(snapshots.latest().is_none());
      }
    }

    assert_eq!(held[0].summary.counters[0].value, 1.0);
    held.pop();

    let latest = snapshots.latest().unwrap();
    assert_eq!(latest.sequence, 1000);
    assert_eq!(latest.summary.counters[0].samples, 1000);
    assert_eq!(latest.recent.counters[0].samples, 1);
    assert_eq!(latest.recent.counters[0].value, 1000.0);
    assert_eq!(latest.recent.start_ns, 999 * PERIOD_NS);
    assert_eq!(latest.summary.coverage[0].start_ns, Timestamp(0));
    assert_eq!(
      latest.summary.coverage[0].end_ns,
      Timestamp(1000 * PERIOD_NS)
    );

    let _next = snapshots.begin(SessionId(6), &[Stream::Runtime]);
    let _ = writer.publish(summary, &mut dictionary, true);
    drop(held);
    assert!(snapshots.latest().is_none());
  }
}
