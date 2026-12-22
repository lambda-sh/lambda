//! Check bounded rolling retention and repeated clipping through saved files.

#![cfg(feature = "record")]

use std::{
  fs,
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
    ManualConfig,
    ManualSession,
    Payload,
  },
  ScopeId,
  SessionReader,
  Stream,
  Timestamp,
};
use serde_json::Value;

/// Late observations must evict by time and preserve the scope's real start.
#[test]
fn delayed_events_and_clipped_scopes_survive_reexport() {
  static CLOCK: AtomicU64 = AtomicU64::new(0);
  let root =
    std::env::temp_dir().join(format!("lambda-late-{}", std::process::id()));
  let session = ManualSession::start_publishing(
    ManualConfig {
      directory: root.clone(),
      max_events: 3,
      ..Default::default()
    },
    Some(|| CLOCK.load(Ordering::Acquire)),
    None,
    None,
    Some(HistoryLimits {
      duration: Duration::from_nanos(100),
      bytes: 4096,
    }),
  )
  .unwrap();
  let mut producer = session.register("game").unwrap();
  CLOCK.store(115, Ordering::Release);
  for (time, key) in [(100, "newer"), (80, "oldest"), (90, "late")] {
    assert!(producer.record_named(Event {
      metric: key,
      time: Timestamp(time),
      stream: Stream::Application,
      frame: None,
      payload: Payload::Marker,
    }));
  }
  assert!(producer.record_named(Event {
    metric: "work",
    time: Timestamp(110),
    stream: Stream::Application,
    frame: None,
    payload: Payload::Scope {
      start: Timestamp(60),
      id: ScopeId(1),
      parent: None,
      component: None,
      child_count: 0,
    },
  }));

  let save = session.saver().unwrap().save_recent().unwrap();
  let path = save.wait().unwrap().join("trace.json");
  let directory = session.stop().wait().unwrap();
  let trace: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
  assert_eq!(trace["lambda"]["window"]["actual_start_ns"], 81);
  let events = trace["traceEvents"].as_array().unwrap();
  assert!(events.iter().any(|event| event["name"] == "late"));
  assert!(events.iter().any(|event| event["name"] == "newer"));
  assert!(!events.iter().any(|event| event["name"] == "oldest"));
  let work = events.iter().find(|event| event["name"] == "work").unwrap();
  assert_eq!(work["lambda"]["original_start_ns"], 60);
  assert_eq!(work["lambda"]["clipped_start"], true);
  assert_eq!(work["lambda"]["start_ns"], 81);

  let reader = SessionReader::open(directory).unwrap();
  let mut output = Vec::new();
  reader.export_trace(92..105, &mut output).unwrap();
  let selected: Value = serde_json::from_slice(&output).unwrap();
  let clipped = selected["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .find(|event| event["name"] == "work")
    .unwrap();
  assert_eq!(clipped["lambda"]["original_start_ns"], 60);
  assert_eq!(clipped["lambda"]["original_end_ns"], 110);
  assert_eq!(clipped["lambda"]["start_ns"], 92);
  assert_eq!(clipped["lambda"]["end_ns"], 105);
  fs::remove_dir_all(root).unwrap();
}
