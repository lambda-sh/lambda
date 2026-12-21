//! Exercise process-wide session ownership and reopen a manual capture.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

use std::{
  fs::{
    self,
    File,
  },
  path::PathBuf,
  sync::atomic::{
    AtomicU64,
    Ordering,
  },
};

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    SessionError,
  },
  Aggregation,
  CoverageStatus,
  FrameId,
  MetricDefinition,
  MetricId,
  MetricKind,
  ScopeId,
  Stream,
  Summary,
  Timestamp,
};
use serde_json::{
  json,
  Value,
};

/// Reuse the reader fixture's definitions and register application probes.
///
/// # Arguments
/// - `directory` - Temporary recording parent for the manual session.
///
/// # Returns
/// A two-thread configuration with the fixture metrics and a four-event limit.
///
/// # Panics
/// If the embedded summary cannot be decoded.
fn configuration(directory: PathBuf) -> ManualConfig {
  let mut metrics =
    Summary::read(include_bytes!("fixtures/summary.json").as_slice())
      .unwrap()
      .metrics;
  metrics.push(MetricDefinition {
    id: MetricId(4),
    key: "game.steps".into(),
    stream: Stream::Application,
    kind: MetricKind::Counter,
    unit: "steps".into(),
    aggregation: Aggregation::Sum,
  });
  metrics.push(MetricDefinition {
    id: MetricId(5),
    key: "game.catch_up".into(),
    stream: Stream::Application,
    kind: MetricKind::Marker,
    unit: "events".into(),
    aggregation: Aggregation::Count,
  });
  return ManualConfig {
    directory,
    threads: 2,
    capacity: 16,
    max_events: 4,
    metrics,
    ..ManualConfig::default()
  };
}

/// Emit a child before its enclosing update, as real scope guards do.
/// The fifth event exceeds the retention budget independently of timing.
///
/// # Returns
/// Five observations in delivery order, including the event beyond capacity.
fn observations() -> [Event; 5] {
  let marker = Event {
    metric: MetricId(5),
    stream: Stream::Application,
    frame: Some(FrameId(41)),
    time: Timestamp(10_500_250),
    payload: Payload::Marker,
  };

  return [
    Event {
      metric: MetricId(2),
      stream: Stream::Physics,
      time: Timestamp(10_000_000),
      payload: Payload::Scope {
        id: ScopeId(2),
        parent: Some(ScopeId(1)),
        start: Timestamp(1_000_000),
        child_count: 0,
        component: None,
      },
      ..marker
    },
    marker,
    Event {
      metric: MetricId(4),
      time: Timestamp(11_000_000),
      payload: Payload::Counter(4.0),
      ..marker
    },
    Event {
      metric: MetricId(1),
      stream: Stream::Runtime,
      time: Timestamp(12_000_000),
      payload: Payload::Scope {
        id: ScopeId(1),
        parent: None,
        start: Timestamp(0),
        child_count: 1,
        component: None,
      },
      ..marker
    },
    Event {
      time: Timestamp(12_500_000),
      ..marker
    },
  ];
}

/// Inspect only reopened files so assertions cannot use live recorder state.
///
/// # Arguments
/// - `directory` - Finalized session directory containing the summary and
///   trace.
///
/// # Panics
/// If either file cannot be read or the saved events or aggregates disagree.
fn verify_capture(directory: &std::path::Path) {
  let summary =
    Summary::read(File::open(directory.join("summary.json")).unwrap()).unwrap();
  assert_eq!(summary.scopes[0].inclusive_ns, 12_000_000);
  assert_eq!(summary.scopes[0].self_ns, Some(3_000_000));
  assert_eq!(summary.gaps.len(), 1);
  assert_eq!(summary.gaps[0].count, 1);
  assert!(summary.coverage.iter().any(|range| {
    return range.status == CoverageStatus::Lost
      && range.stream == Stream::Application
      && range.start_ns == Timestamp(12_500_000)
      && range.end_ns == Timestamp(12_500_001);
  }));
  let trace: Value =
    serde_json::from_reader(File::open(directory.join("trace.json")).unwrap())
      .unwrap();
  assert_eq!(trace["lambda"]["session"], json!(summary.session));
  assert_eq!(trace["lambda"]["gaps"], json!(summary.gaps));
  assert_eq!(trace["lambda"]["version"], 1);
  let events = trace["traceEvents"].as_array().unwrap();
  assert_eq!(events.len(), 5);
  assert_eq!(events[0]["ph"], "M");
  assert_eq!(events[0]["args"]["name"], "main");
  assert_eq!(events[1]["ph"], "X");
  assert_eq!(events[1]["dur"], 12000.0);
  assert_eq!(events[2]["ts"], 1000.0);
  assert_eq!(events[2]["dur"], 9000.0);
  assert_eq!(events[3]["ph"], "I");
  assert_eq!(events[3]["ts"], 10500.25);
  assert_eq!(events[3]["s"], "t");
  assert_eq!(events[4]["ph"], "C");
  assert_eq!(events[4]["args"], json!({"value": 4.0}));
  for event in &events[1..] {
    assert_eq!(event["tid"], events[0]["tid"]);
    assert_eq!(event["lambda"]["frame"], 41);
  }
}

/// Run the full lifecycle in one process so parallel test scheduling cannot
/// interfere with the single active session invariant.
#[test]
fn manual_capture_survives_restart_and_reports_storage_errors() {
  let keep = std::env::var_os("LAMBDA_TEST_PROFILE_ROOT");
  let root = keep.as_ref().map(PathBuf::from).unwrap_or_else(|| {
    return std::env::temp_dir()
      .join(format!("lambda-manual-test-{}", std::process::id()));
  });
  fs::create_dir(&root).unwrap();
  let config = configuration(root.clone());
  assert!(!ManualSession::is_reserved());
  assert!(matches!(
    ManualSession::start(ManualConfig {
      max_events: 0,
      ..config.clone()
    }),
    Err(SessionError::Invalid(_))
  ));
  assert!(!ManualSession::is_reserved());
  let first = ManualSession::start(config.clone()).unwrap();
  assert!(ManualSession::is_reserved());
  assert!(matches!(first.register(""), Err(SessionError::Invalid(_))));
  let mut stale = first.register("main").unwrap();
  assert!(matches!(
    ManualSession::start(config.clone()),
    Err(SessionError::Busy)
  ));
  for event in observations() {
    assert!(stale.record(event));
  }
  let completion = first.stop();
  assert!(!ManualSession::is_reserved());
  // A clock with a nonzero epoch must give all producers and the saved
  // summary the same elapsed time, even if the clock advances after stop.
  static CLOCK: AtomicU64 = AtomicU64::new(90_000);
  let second = ManualSession::start_with_clock(
    config.clone(),
    Some(|| CLOCK.load(Ordering::Relaxed)),
  )
  .unwrap();
  let clock = second.clock();
  assert_eq!(clock.elapsed_ns(), 0);
  CLOCK.store(90_080, Ordering::Relaxed);
  assert_eq!(clock.elapsed_ns(), 80);
  assert!(!stale.record(observations()[3]));
  let original = completion.wait().unwrap();
  assert!(ManualSession::is_reserved());
  verify_capture(&original);
  let stopped = second.stop();
  CLOCK.store(91_000, Ordering::Relaxed);
  let empty = stopped.wait().unwrap();
  assert!(!ManualSession::is_reserved());
  assert_ne!(original, empty);
  let reopened =
    Summary::read(File::open(empty.join("summary.json")).unwrap()).unwrap();
  assert!(reopened.scopes.is_empty());
  assert!(reopened.gaps.is_empty());
  assert_eq!(reopened.elapsed_ns, 80);

  // Use an existing regular file as the root. This fails deterministically
  // even for an account allowed to write anywhere on the machine.
  let invalid = original.join("summary.json");
  let (completion, published) =
    lambda_profiler::recording::finish_on_return(|| {
      return ManualSession::start(ManualConfig {
        directory: invalid.clone(),
        ..config
      })
      .unwrap()
      .stop();
    });
  assert!(!published);
  let failed = completion.wait().unwrap_err();
  assert!(matches!(failed, SessionError::Storage { .. }));
  assert!(failed.to_string().contains(&invalid.display().to_string()));
  verify_capture(&original);
  if keep.is_none() {
    fs::remove_dir_all(root).unwrap();
  }
}
