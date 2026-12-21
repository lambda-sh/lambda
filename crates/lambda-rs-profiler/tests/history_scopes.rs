//! Session totals must outlive the detailed events in a history window.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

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

const SECOND: u64 = 1_000_000_000;
static NOW: AtomicU64 = AtomicU64::new(0);

/// Run sequentially because the recorder and the test clock are process-wide.
/// The first update expires before the save. The second is still inspectable.
/// Both must contribute to the session totals exactly once.
#[test]
fn self_time_survives_rolling_expiry_and_automatic_capture() {
  let mut observed = Vec::new();
  for mode in ["rolling", "automatic"] {
    let root = std::env::temp_dir()
      .join(format!("lambda-{mode}-scopes-{}", std::process::id()));
    NOW.store(0, Ordering::Release);
    let snapshots = Snapshots::default();
    let session = ManualSession::start_publishing(
      ManualConfig {
        directory: root.clone(),
        threads: 1,
        capacity: 16,
        max_events: 32,
        metadata: SessionMetadata {
          mode: mode.into(),
          ..Default::default()
        },
        ..Default::default()
      },
      Some(|| NOW.load(Ordering::Acquire)),
      None,
      Some((&snapshots, &[Stream::Application])),
      Some(HistoryLimits {
        duration: Duration::from_secs(5),
        bytes: 16_384,
      }),
    )
    .unwrap();
    let mut producer = session.register("game").unwrap();
    for (frame, metric, id, parent, start, end, child_count) in [
      (1, "physics.step", 2, Some(ScopeId(1)), 1, 10, 0),
      (1, "game.update", 1, None, 0, 12, 1),
      (2, "physics.step", 4, Some(ScopeId(3)), 6001, 6010, 0),
      (2, "game.update", 3, None, 6000, 6080, 1),
      (2, "game.incomplete", 5, None, 6080, 6081, 1),
    ] {
      NOW.store(end * 1_000_000, Ordering::Release);
      assert!(producer.record_named(Event {
        stream: Stream::Application,
        frame: Some(FrameId(frame)),
        metric,
        time: Timestamp(end * 1_000_000),
        payload: Payload::Scope {
          id: ScopeId(id),
          parent,
          start: Timestamp(start * 1_000_000),
          component: None,
          child_count,
        },
      }));
    }
    NOW.store(7 * SECOND, Ordering::Release);
    if mode == "automatic" {
      assert!(producer.trigger(Hitch {
        frame: FrameId(2),
        at_ns: 7 * SECOND,
        interval_ns: 80_000_000,
        measured_ns: 80_000_000,
        threshold_ns: 50_000_000,
        tail_ns: SECOND,
        basis: HitchBasis::Interval,
      }));
      NOW.store(8 * SECOND, Ordering::Release);
    } else {
      session
        .saver()
        .unwrap()
        .save_recent()
        .unwrap()
        .wait()
        .unwrap();
    }
    drop(producer);
    let reader = SessionReader::open(session.stop().wait().unwrap()).unwrap();
    let summary = reader.summary();
    let latest = snapshots.latest().unwrap();
    assert!(latest.finalized);
    assert!(summary.gaps.is_empty());
    assert_eq!(latest.summary.scopes, summary.scopes);
    assert_eq!(reader.index().captures.len(), 1);
    assert!(!reader
      .frame(summary.session, FrameId(1))
      .unwrap()
      .available());
    assert!(reader
      .frame(summary.session, FrameId(2))
      .unwrap()
      .available());
    let scope = |key: &str| {
      let metric = summary.metrics.iter().find(|item| item.key == key).unwrap();
      return summary
        .scopes
        .iter()
        .find(|item| item.metric == metric.id)
        .unwrap();
    };
    assert_eq!(scope("game.update").inclusive_ns, 92_000_000);
    assert_eq!(scope("game.incomplete").self_ns, None);
    observed.push((
      mode,
      scope("game.update").self_ns,
      scope("physics.step").self_ns,
    ));
    std::fs::remove_dir_all(root).unwrap();
  }

  assert_eq!(
    observed,
    [
      ("rolling", Some(74_000_000), Some(18_000_000)),
      ("automatic", Some(74_000_000), Some(18_000_000)),
    ]
  );
}
