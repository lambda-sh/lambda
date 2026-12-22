//! Scope accounting through the real continuous consumer and segment writer.

#![cfg(feature = "segments")]
#![allow(clippy::needless_return)]

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    Snapshots,
  },
  FrameId,
  ScopeId,
  SessionReader,
  Stream,
  Timestamp,
};

/// A child and parent can land in separate segments. A second parent
/// with a missing child must stay incomplete, including after reopening.
#[test]
fn continuous_self_time_survives_rotation() {
  let directory = std::env::temp_dir()
    .join(format!("lambda-continuous-scopes-{}", std::process::id()));
  let snapshots = Snapshots::default();
  let session = ManualSession::start_publishing(
    ManualConfig {
      directory: directory.clone(),
      continuous: true,
      threads: 1,
      capacity: 16,
      max_events: 1,
      ..Default::default()
    },
    None,
    None,
    Some((&snapshots, &[Stream::Application])),
    None,
  )
  .unwrap();

  let mut producer = session.register("game").unwrap();
  for (metric, id, parent, start, end, child_count) in [
    ("physics.step", 2, Some(ScopeId(1)), 1, 10, 0),
    ("game.update", 1, None, 0, 12, 1),
    ("game.incomplete", 3, None, 12, 14, 1),
  ] {
    assert!(producer.record_named(Event {
      stream: Stream::Application,
      frame: Some(FrameId(1)),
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

  drop(producer);
  let path = session.stop().wait().unwrap();

  let reader = SessionReader::open(path).unwrap();
  let summary = reader.summary();
  let final_view = snapshots.latest().unwrap();
  assert!(final_view.finalized);
  assert_eq!(final_view.summary.scopes, summary.scopes);
  assert_eq!(reader.index().captures.len(), 3);
  assert!(summary.gaps.is_empty());

  let scope = |key: &str| {
    let metric = summary.metrics.iter().find(|item| item.key == key).unwrap();
    return summary
      .scopes
      .iter()
      .find(|item| item.metric == metric.id)
      .unwrap();
  };
  assert_eq!(scope("game.update").inclusive_ns, 12_000_000);
  assert_eq!(scope("game.update").self_ns, Some(3_000_000));
  assert_eq!(scope("physics.step").self_ns, Some(9_000_000));
  assert_eq!(scope("game.incomplete").self_ns, None);

  std::fs::remove_dir_all(directory).unwrap();
}
