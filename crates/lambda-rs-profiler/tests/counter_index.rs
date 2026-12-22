//! Narrow range export across sparse and out-of-order counter observations.
#![cfg(feature = "segments")]
#![allow(clippy::needless_return)]

use std::fs;

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
  },
  SessionReader,
  Stream,
  Timestamp,
};
use serde_json::Value;

/// Select the latest counter by time, skip obsolete payloads, and preserve
/// the legacy scan and missing-file barrier on either side of a rotation.
#[test]
fn narrow_range_reads_only_relevant_counter_payloads() {
  let root = std::env::temp_dir()
    .join(format!("lambda-counter-index-{}", std::process::id(),));
  let session = ManualSession::start(ManualConfig {
    directory: root.clone(),
    continuous: true,
    capacity: 32,
    threads: 1,
    max_events: 2,
    ..Default::default()
  })
  .unwrap();
  let mut producer = session.register("game").unwrap();
  for (metric, time, payload) in [
    ("items", 1, Payload::Counter(1.0)),
    ("items", 2, Payload::Counter(2.0)),
    ("items", 8, Payload::Counter(8.0)),
    ("items", 5, Payload::Counter(5.0)),
    ("items", 7, Payload::Counter(7.0)),
    ("middle", 9, Payload::Marker),
    ("start", 10, Payload::Marker),
    ("end", 11, Payload::Marker),
  ] {
    assert!(producer.record_named(Event {
      metric,
      stream: Stream::Application,
      frame: None,
      time: Timestamp(time),
      payload,
    }));
  }
  drop(producer);
  let directory = session.stop().wait().unwrap();
  let export = || {
    let reader = SessionReader::open(&directory).unwrap();
    let mut output = Vec::new();
    reader.export_trace(10..12, &mut output).unwrap();
    return serde_json::from_slice::<Value>(&output).unwrap();
  };
  let expected = export();
  let events = expected["traceEvents"].as_array().unwrap();
  assert_eq!(events.len(), 4);
  assert_eq!(events[1]["lambda"]["carried_from_ns"], 8);
  assert_eq!(events[1]["args"]["value"], 8.0);

  let obsolete = directory.join("segments/1.lps");
  let original = fs::read(&obsolete).unwrap();
  fs::write(&obsolete, b"unrelated segment").unwrap();
  assert_eq!(export(), expected);
  let reader = SessionReader::open(&directory).unwrap();
  assert!(reader.export_trace(1..3, Vec::new()).is_err());
  fs::write(&obsolete, original).unwrap();

  let index = directory.join("index.json");
  let indexed = fs::read(&index).unwrap();
  let mut legacy: Value = serde_json::from_slice(&indexed).unwrap();
  let mut malformed = legacy.clone();
  malformed["counter_tracks"][0][0][2] = Value::from(u64::MAX);
  fs::write(&index, malformed.to_string()).unwrap();
  assert_eq!(SessionReader::open(&directory).unwrap_err().path, index);

  assert!(legacy
    .as_object_mut()
    .unwrap()
    .remove("counter_tracks")
    .is_some());
  fs::write(&index, legacy.to_string()).unwrap();
  assert_eq!(export(), expected);
  fs::write(&index, indexed).unwrap();

  fs::remove_file(directory.join("segments/3.lps")).unwrap();
  let interrupted = export();
  assert!(interrupted["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .all(|event| event["ph"] != "C"));
  fs::remove_dir_all(root).unwrap();
}
