//! Compare final aggregates independently of retention and live publication.
#![cfg(feature = "record")]

use std::{
  sync::atomic::{
    AtomicU64,
    Ordering,
  },
  time::Duration,
};

use lambda_profiler::{
  recording::{
    Event,
    HistoryLimits,
    Hitch,
    HitchBasis,
    ManualConfig,
    ManualSession,
    Payload,
    Snapshots,
  },
  FrameId,
  ScopeId,
  SessionMetadata,
  SessionReader,
  Stream,
  Timestamp,
};

/// The deterministic session clock starts at zero for each recording.
static NOW: AtomicU64 = AtomicU64::new(0);

/// Replay one nested update through every storage strategy. A live reader
/// must never affect coverage, counter values or the final self time.
#[test]
fn modes_agree_with_and_without_live_publication() {
  let mut reference = None;
  for mode in ["manual", "rolling", "automatic", "continuous"] {
    if mode == "continuous" && !cfg!(feature = "segments") {
      continue;
    }
    for live in [false, true] {
      let root = std::env::temp_dir().join(format!(
        "lambda-retention-{mode}-{live}-{}",
        std::process::id()
      ));
      let snapshots = Snapshots::default();
      let streams = [Stream::Application];
      let rolling = matches!(mode, "rolling" | "automatic");
      NOW.store(0, Ordering::Release);
      let session = ManualSession::start_publishing(
        ManualConfig {
          directory: root.clone(),
          threads: 1,
          capacity: 16,
          max_events: 8,
          continuous: mode == "continuous",
          metadata: SessionMetadata {
            mode: mode.into(),
            ..Default::default()
          },
          ..Default::default()
        },
        Some(|| NOW.load(Ordering::Acquire)),
        None,
        live.then_some((&snapshots, &streams[..])),
        rolling.then_some(HistoryLimits {
          duration: Duration::from_secs(1),
          bytes: 8192,
        }),
      )
      .unwrap();

      let mut producer = session.register("game").unwrap();
      for (metric, time, payload) in [
        (
          "step",
          9,
          Payload::Scope {
            id: ScopeId(2),
            parent: Some(ScopeId(1)),
            start: Timestamp(2),
            child_count: 0,
            component: None,
          },
        ),
        (
          "update",
          12,
          Payload::Scope {
            id: ScopeId(1),
            parent: None,
            start: Timestamp(0),
            child_count: 1,
            component: None,
          },
        ),
        ("steps", 13, Payload::Counter(4.0)),
      ] {
        NOW.store(time, Ordering::Release);
        assert!(producer.record_named(Event {
          metric,
          time: Timestamp(time),
          frame: Some(FrameId(1)),
          stream: Stream::Application,
          payload,
        }));
      }
      NOW.store(14, Ordering::Release);
      if mode == "automatic" {
        assert!(producer.trigger(Hitch {
          frame: FrameId(1),
          at_ns: 14,
          interval_ns: 14,
          measured_ns: 14,
          basis: HitchBasis::Interval,
          threshold_ns: 10,
          tail_ns: 5,
        }));
      }
      NOW.store(20, Ordering::Release);
      drop(producer);
      let save = (mode == "rolling")
        .then(|| session.saver().unwrap().save_recent().unwrap());
      let reader = SessionReader::open(session.stop().wait().unwrap()).unwrap();
      if let Some(save) = save {
        save.wait().unwrap();
      }

      let summary = reader.summary();
      assert_eq!(summary.capture_count, 1);
      assert!(summary.gaps.is_empty());
      assert_eq!(summary.scopes.len(), 2);
      assert_eq!(summary.scopes[1].self_ns, Some(5));
      assert_eq!(summary.counters[0].value, 4.0);
      let totals = (
        summary.scopes.clone(),
        summary.counters.clone(),
        summary.coverage.clone(),
      );
      assert_eq!(reference.get_or_insert_with(|| totals.clone()), &totals);
      assert_eq!(snapshots.latest().is_some(), live);
      if let Some(view) = snapshots.latest() {
        assert!(view.finalized);
        assert_eq!(view.summary.scopes, summary.scopes);
        assert_eq!(view.summary.counters, summary.counters);
        assert_eq!(view.summary.coverage, summary.coverage);
      }
      std::fs::remove_dir_all(root).unwrap();
    }
  }
}
