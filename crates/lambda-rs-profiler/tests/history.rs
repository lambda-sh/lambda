//! Verify bounded history and detail lookup independently of the engine.

#![allow(clippy::needless_return)]

use std::fs;

use lambda_profiler::{
  FrameId,
  SessionId,
  SessionReader,
};

/// A legacy summary remains useful. Index and summary failures must name
/// the artifact even if their format is too new to deserialize.
#[test]
fn legacy_summary_and_bad_versions() {
  let root =
    std::env::temp_dir().join(format!("lambda-legacy-{}", std::process::id()));
  fs::create_dir_all(&root).unwrap();
  fs::write(
    root.join("summary.json"),
    include_bytes!("fixtures/summary.json"),
  )
  .unwrap();
  let reader = SessionReader::open(&root).unwrap();
  assert_eq!(reader.summary().session, SessionId(73));
  assert_eq!(reader.summary().scopes[0].self_ns, Some(3_000_000));
  assert!(reader.index().captures.is_empty());
  assert!(!reader
    .frame(SessionId(73), FrameId(41))
    .unwrap()
    .available());
  assert!(reader.frame(SessionId(74), FrameId(41)).is_err());
  let path = root.join("index.json");
  fs::write(&path, br#"{"version":85}"#).unwrap();
  let error = SessionReader::open(&root).unwrap_err();
  assert_eq!(error.path, path);
  assert!(error.reason.contains("unsupported index version 85"));
  fs::write(root.join("summary.json"), br#"{"version":71}"#).unwrap();
  let error = SessionReader::open(&root).unwrap_err();
  assert_eq!(error.path, root.join("summary.json"));
  assert!(error.reason.contains("unsupported summary version 71"));
  fs::remove_dir_all(root).unwrap();
}

/// Exercise the worker's complete summary, the direct trace, the shared
/// reader, and expiry of detail after successful publication.
#[cfg(feature = "record")]
#[test]
fn complete_history_outlives_its_trace() {
  use lambda_profiler::{
    recording::{
      Event,
      ManualConfig,
      ManualSession,
      Payload,
      Snapshots,
    },
    Aggregation,
    MetricDefinition,
    MetricId,
    MetricKind,
    SessionMetadata,
    Stream,
    Timestamp,
  };

  let root =
    std::env::temp_dir().join(format!("lambda-reopen-{}", std::process::id()));
  let snapshots = Snapshots::default();
  let config = ManualConfig {
    directory: root.clone(),
    threads: 1,
    capacity: 131_072,
    max_events: 70_000,
    continuous: false,
    segment_byte_limit: None,
    metadata: SessionMetadata {
      workload: Some("late-frame".into()),
      build: Some("revision".into()),
      hardware: Some("test device".into()),
      presentation: Some("fifo".into()),
      resolution: Some([800, 600]),
      ..Default::default()
    },
    metrics: vec![MetricDefinition {
      id: MetricId(7),
      key: "runtime.interval_ns".into(),
      stream: Stream::Runtime,
      kind: MetricKind::Counter,
      unit: "ns".into(),
      aggregation: Aggregation::Last,
    }],
  };

  let session = ManualSession::start_publishing(
    config,
    None,
    None,
    Some((&snapshots, &[Stream::Runtime])),
    None,
  )
  .unwrap();
  let identity = session.id();
  let mut producer = session.register("runtime").unwrap();

  let mut elapsed = 0;
  for frame in 1..=66_000 {
    let duration = if frame == 65_900 {
      80_000_000
    } else {
      10_000 + frame
    };
    elapsed += duration;
    assert!(producer.record(Event {
      metric: MetricId(7),
      stream: Stream::Runtime,
      frame: Some(FrameId(frame)),
      time: Timestamp(elapsed),
      payload: Payload::Counter(duration as f64),
    }));
  }

  drop(producer);
  let directory = session.stop().wait().unwrap();

  let reader = SessionReader::open(&directory).unwrap();
  let final_view = snapshots.latest().unwrap();
  assert!(final_view.finalized);
  assert_eq!(final_view.summary, *reader.summary());

  let summary = reader.summary();
  assert_eq!(summary.frames.count(), 66_000);
  assert!(summary.gaps.is_empty());
  assert_eq!(
    summary.metadata.as_ref().unwrap().resolution,
    Some([800, 600])
  );
  assert_eq!(summary.metrics[0].unit, "ns");

  assert_eq!(reader.index().captures.len(), 1);
  assert_eq!(reader.index().captures[0].first_frame, Some(FrameId(1)));
  assert_eq!(reader.index().captures[0].last_frame, Some(FrameId(66_000)));

  let peak = summary.frames.peak().unwrap();
  assert_eq!(peak.frame, FrameId(65_900));
  assert_eq!(peak.duration_ns, 80_000_000);

  let estimate = summary.frames.percentile(99).unwrap();
  assert!(estimate.estimated);
  let exact = reader.exact_percentile(99).unwrap().unwrap();
  assert_eq!(exact, 75_340);
  assert!(estimate.duration_ns.abs_diff(exact) * 500 <= exact);

  let linked = reader.frame(identity, peak.frame).unwrap();
  assert_eq!(linked.peak, Some(peak));
  assert_eq!(linked.events.len(), 1);
  assert_eq!(linked.events[0]["args"]["value"], 80_000_000.0);

  let trace = directory.join("trace.json");
  fs::write(&trace, br#"{"lambda":{"version":19}}"#).unwrap();
  let metadata_only = SessionReader::open(&directory).unwrap();
  let error = metadata_only.frame(identity, peak.frame).unwrap_err();
  assert_eq!(error.path, trace);
  assert!(error.reason.contains("unsupported trace version 19"));

  fs::remove_file(trace).unwrap();
  let history = SessionReader::open(&directory).unwrap();
  let result = history.frame(identity, peak.frame).unwrap();
  assert_eq!(result.peak, Some(peak));
  assert!(!result.available());
  assert_eq!(history.summary().frames.percentile(99), Some(estimate));
  assert_eq!(history.exact_percentile(99).unwrap(), None);

  fs::remove_dir_all(root).unwrap();
}
