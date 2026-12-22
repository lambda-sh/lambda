//! Verify the versioned reader independently of the recording feature.

#![allow(clippy::needless_return)]

use lambda_profiler::{
  summarize_scopes,
  FrameId,
  MetricId,
  ScopeId,
  ScopeSpan,
  SessionId,
  Stream,
  Summary,
  SummaryError,
  ThreadId,
  Timestamp,
};

const FIXTURE: &str = include_str!("fixtures/summary.json");

/// A worker reuses the main thread's local scope number while running
/// concurrently with part of the nine-millisecond physics step.
///
/// # Returns
/// Three scope intervals with nested work and a concurrent worker.
fn update() -> [ScopeSpan; 3] {
  let parent = ScopeSpan {
    thread: ThreadId(1),
    frame: Some(FrameId(41)),
    metric: MetricId(1),
    id: ScopeId(1),
    parent: None,
    start_ns: Timestamp(0),
    end_ns: Timestamp(12_000_000),
    child_count: 1,
  };
  let physics = ScopeSpan {
    metric: MetricId(2),
    id: ScopeId(2),
    parent: Some(parent.id),
    start_ns: Timestamp(1_000_000),
    end_ns: Timestamp(10_000_000),
    child_count: 0,
    ..parent
  };
  let worker = ScopeSpan {
    thread: ThreadId(2),
    metric: MetricId(3),
    start_ns: Timestamp(2_000_000),
    end_ns: Timestamp(10_000_000),
    child_count: 0,
    ..parent
  };
  return [physics, worker, parent];
}

/// A summary must be readable without its original trace or an engine.
#[test]
fn known_summary_matches_unsorted_scopes() {
  let summary = Summary::read(FIXTURE.as_bytes()).unwrap();
  assert_eq!(summary.session, SessionId(73));
  assert_eq!(summary.elapsed_ns, 12_000_000);
  assert_eq!(summary.coverage[1].stream, Stream::Physics);
  assert_eq!(summary.scopes, summarize_scopes(&update()).unwrap());
  assert_eq!(summary.scopes[0].self_ns, Some(3_000_000));
}

/// A lost child makes self time unknown while inclusive time survives.
#[test]
fn missing_child_is_not_charged_to_the_parent() {
  let spans = update();
  let totals = summarize_scopes(&spans[1..]).unwrap();
  assert_eq!(totals[0].inclusive_ns, 12_000_000);
  assert_eq!(totals[0].self_ns, None);
}

/// Overlap and nested grandchildren must be subtracted only once.
#[test]
fn direct_children_contribute_their_union() {
  let [mut physics, _, mut parent] = update();
  parent.child_count = 2;
  physics.child_count = 1;
  let nested = ScopeSpan {
    id: ScopeId(3),
    parent: Some(physics.id),
    child_count: 0,
    start_ns: Timestamp(2_000_000),
    end_ns: Timestamp(4_000_000),
    ..physics
  };
  let overlap = ScopeSpan {
    id: ScopeId(4),
    start_ns: Timestamp(8_000_000),
    end_ns: Timestamp(11_000_000),
    child_count: 0,
    ..physics
  };
  let totals = summarize_scopes(&[overlap, nested, physics, parent]).unwrap();
  assert_eq!(totals[0].self_ns, Some(2_000_000));
  assert_eq!(totals[1].count, 3);
  assert_eq!(totals[1].self_ns, Some(12_000_000));
}

/// Reject an unknown version before trying to decode its payload.
#[test]
fn future_version_has_a_specific_error() {
  assert!(matches!(
    Summary::read(br#"{"version":2}"#.as_slice()),
    Err(SummaryError::UnsupportedVersion(2))
  ));
}

/// Names, units, bounds, and references in persisted data must agree.
#[test]
fn inconsistent_measurements_are_rejected() {
  for invalid in [
    FIXTURE.replace("physics.step", "game.update"),
    FIXTURE.replacen(r#""unit": "ns""#, r#""unit": "bytes""#, 1),
    FIXTURE.replace(r#""metric": 3"#, r#""metric": 44"#),
    FIXTURE.replacen(r#""end_ns": 12000000"#, r#""end_ns": 13000000"#, 1),
    FIXTURE.replace(r#""self_ns": 3000000"#, r#""self_ns": 30000000"#),
  ] {
    assert!(Summary::read(invalid.as_bytes()).is_err());
  }
}

/// Invalid timer ordering and reused identifiers cannot yield valid totals.
#[test]
fn malformed_spans_are_rejected() {
  let [mut physics, _, parent] = update();
  assert!(summarize_scopes(&[parent, parent]).is_err());
  physics.end_ns = Timestamp(0);
  assert!(summarize_scopes(&[physics, parent]).is_err());
}

/// Gap counts must describe a nonempty loss within the session bounds.
/// Summaries written before gap counts were added still load normally.
#[test]
fn loss_reports_respect_session_bounds() {
  let original = Summary::read(FIXTURE.as_bytes()).unwrap();
  assert!(original.gaps.is_empty());
  for (first, last, count) in [(1, 0, 1), (0, 12_000_000, 1), (0, 0, 0)] {
    let mut summary = original.clone();
    summary.gaps.push(lambda_profiler::Gap {
      reason: None,
      thread: ThreadId(1),
      stream: Stream::Physics,
      first: Timestamp(first),
      last: Timestamp(last),
      count,
    });
    let bytes = serde_json::to_vec(&summary).unwrap();
    assert!(matches!(
      Summary::read(bytes.as_slice()),
      Err(SummaryError::Invalid(_))
    ));
  }
}
