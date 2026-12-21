//! Bounded publication from the consumer to independent readers.
//!
//! Only aggregate values cross this boundary. A reader holds neither event
//! buffers nor the publication lock while inspecting a snapshot.

#[cfg(feature = "segments")]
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

#[derive(Default)]
struct Slot {
  session: Option<SessionId>,
  latest: Option<Arc<Snapshot>>,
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

  /// Invalidate the previous session before accepting any new work.
  pub(super) fn begin(
    &self,
    session: SessionId,
    enabled: &[Stream],
  ) -> Publisher {
    let previous = {
      let mut slot = self.0.lock().unwrap_or_else(|error| error.into_inner());
      slot.session = Some(session);
      slot.latest.take()
    };
    drop(previous);
    return Publisher {
      destination: self.clone(),
      enabled: enabled.to_vec(),
      ..Publisher::default()
    };
  }
}

/// Worker-only aggregates. The size depends on registered metrics and
/// pass labels, independent of elapsed time or the number of publications.
#[derive(Default)]
pub(super) struct Publisher {
  destination: Snapshots,
  pub(super) enabled: Vec<Stream>,
  sequence: u64,
  start_ns: u64,
  pending: bool,
  #[cfg(feature = "segments")]
  self_times: self_time::SelfTimes,
  scopes: BTreeMap<MetricId, ScopeTotals>,
  recent_scopes: BTreeMap<MetricId, ScopeTotals>,
  recent_gpu: BTreeMap<String, GpuTotals>,
}

impl Publisher {
  /// Child scopes can cross publications. Defer exclusive time until all
  /// available children have been reconciled at finalization.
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

  /// Retain only outstanding nesting links across segment rotations.
  #[cfg(feature = "segments")]
  pub(super) fn observe_continuous(
    &mut self,
    thread: crate::ThreadId,
    event: Event,
  ) {
    self.observe(event);
    self.self_times.observe(thread, event);
  }

  /// Reconcile every completed call before publishing the final snapshot.
  #[cfg(feature = "segments")]
  pub(super) fn continuous_totals(&self) -> Vec<ScopeTotals> {
    let mut totals = self.scope_totals();
    for scope in &mut totals {
      scope.self_ns = self.self_times.total(scope.metric, scope.count);
    }
    return totals;
  }

  /// Accumulate each terminal pass once, including unavailable outcomes.
  pub(super) fn pass(&mut self, pass: &GpuPass) {
    pass.accumulate(&mut self.recent_gpu);
  }

  /// Copy aggregates at a fixed cadence. Never scan the detailed trace
  /// or block an application thread to assemble the live view.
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
    let mut cumulative = summary.clone();
    cumulative.elapsed_ns = cumulative
      .gaps
      .iter()
      .fold(elapsed_ns, |end, gap| end.max(gap.last.0.saturating_add(1)));
    cumulative.scopes = self.scopes.values().cloned().collect();
    cumulative.counters = dictionary.counters();
    cumulative.coverage = trace::coverage(&cumulative, &self.enabled, pending);
    let _ = self.publish(cumulative, dictionary, false);
  }

  /// Rolling sessions keep aggregate inclusive times after detail expires.
  pub(super) fn scope_totals(&self) -> Vec<ScopeTotals> {
    return self.scopes.values().cloned().collect();
  }

  /// Publish the exact summary used by the file writer on the last update.
  pub(super) fn publish(
    &mut self,
    mut summary: Summary,
    dictionary: &mut Dictionary,
    finalized: bool,
  ) -> Option<Arc<Recent>> {
    self.sequence += 1;
    let recent = Recent {
      sequence: self.sequence,
      start_ns: self.start_ns.min(summary.elapsed_ns),
      counters: dictionary.take_recent(),
      scopes: std::mem::take(&mut self.recent_scopes)
        .into_values()
        .collect(),
      gpu: std::mem::take(&mut self.recent_gpu),
    };
    self.start_ns = summary.elapsed_ns;
    let session = summary.session;
    let last = finalized.then(|| Arc::new(recent.clone()));
    summary.last_publication = last.clone();
    let snapshot = Arc::new(Snapshot {
      sequence: self.sequence,
      finalized,
      gpu_pending: !finalized && self.pending,
      summary,
      recent,
    });
    let previous = {
      let mut slot = self
        .destination
        .0
        .lock()
        .unwrap_or_else(|error| error.into_inner());
      if slot.session != Some(session) {
        return last;
      }
      slot.latest.replace(snapshot)
    };
    drop(previous);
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
