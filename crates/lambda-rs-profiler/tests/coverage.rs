//! Exercise aggregate overflow and coverage through persisted recordings.

#![cfg(feature = "record")]

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
  },
  Aggregation,
  CoverageStatus,
  GapReason,
  MetricDefinition,
  MetricId,
  MetricKind,
  SessionReader,
  Stream,
  Timestamp,
};

/// Two isolated overflows must preserve the intervening counter and trace.
#[test]
fn overflow_does_not_erase_a_valid_interval() {
  let root = std::env::temp_dir()
    .join(format!("lambda-overflow-{}", std::process::id()));
  let session = ManualSession::start(ManualConfig {
    directory: root.clone(),
    metrics: vec![MetricDefinition {
      id: MetricId(1),
      key: "volume".into(),
      stream: Stream::Application,
      kind: MetricKind::Counter,
      unit: "count".into(),
      aggregation: Aggregation::Sum,
    }],
    ..Default::default()
  })
  .unwrap();
  let mut producer = session.register("test").unwrap();
  for (time, name, value) in [
    (1, "volume", f64::MAX),
    (10, "volume", f64::MAX),
    (20, "level", 42.0),
    (40, "volume", f64::MAX),
  ] {
    assert!(producer.record_named(Event {
      metric: name,
      stream: Stream::Application,
      frame: None,
      time: Timestamp(time),
      payload: Payload::Counter(value),
    }));
  }

  let path = session.stop().wait().unwrap();
  let reader = SessionReader::open(&path).unwrap();
  let summary = reader.summary();
  assert_eq!(summary.counters[0].samples, 1);
  assert_eq!(summary.counters[0].value, f64::MAX);
  assert_eq!(summary.gaps.len(), 2);
  assert!(summary
    .gaps
    .iter()
    .all(|gap| gap.reason == Some(GapReason::InvalidProbe) && gap.count == 1));
  assert!(summary
    .coverage
    .iter()
    .any(|span| span.status == CoverageStatus::Complete
      && span.start_ns == Timestamp(11)
      && span.end_ns == Timestamp(40)));

  let mut output = Vec::new();
  reader.export_trace(25..30, &mut output).unwrap();
  let trace: serde_json::Value = serde_json::from_slice(&output).unwrap();
  assert!(trace["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .any(|event| event["name"] == "level"
      && event["lambda"]["carried_from_ns"] == 20));
  std::fs::remove_dir_all(root).unwrap();
}
