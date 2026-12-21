//! Exercise a rolling history through the real worker with a controlled clock.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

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
    Producer,
  },
  Stream,
  Timestamp,
};
use serde_json::{
  json,
  Value,
};

const SECOND: u64 = 1_000_000_000;
static NOW: AtomicU64 = AtomicU64::new(0);

/// Keep observation order independent of worker scheduling.
///
/// # Arguments
/// - `producer` - Registered producer for the rolling session.
/// - `second` - Elapsed whole seconds assigned to the marker.
/// - `label` - Static metric name used to identify the observation.
///
/// # Panics
/// If the producer rejects the marker or checked time conversion overflows.
fn marker(producer: &mut Producer, second: u64, label: &'static str) {
  NOW.store(second * SECOND, Ordering::Release);
  assert!(producer.record_named(Event {
    metric: label,
    stream: Stream::Application,
    frame: None,
    time: Timestamp(second * SECOND),
    payload: Payload::Marker,
  }));
}

/// Read only the observations, skipping thread metadata.
///
/// # Arguments
/// - `trace` - Decoded capture containing instant events and metadata.
///
/// # Returns
/// Marker names borrowed from the trace in event order.
///
/// # Panics
/// If the event array or a marker name is malformed.
fn labels(trace: &Value) -> Vec<&str> {
  return trace["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|event| event["ph"] == "I")
    .map(|event| event["name"].as_str().unwrap())
    .collect();
}

/// Check normal expiry, a real loss, an immediate wrap after acceptance,
/// byte-limited history and a stop while the second save is pending.
#[test]
fn frozen_history_survives_a_wrap_and_preserves_only_real_gaps() {
  let root =
    std::env::temp_dir().join(format!("lambda-history-{}", std::process::id()));
  let config = ManualConfig {
    directory: root.clone(),
    threads: 1,
    capacity: 64,
    ..ManualConfig::default()
  };
  let mut limits = HistoryLimits {
    duration: Duration::from_secs(5),
    bytes: 4096,
  };
  let bytes_per_entry = (1..=4096)
    .find(|bytes| {
      HistoryLimits {
        bytes: *bytes,
        ..limits
      }
      .capacity(100)
      .is_ok()
    })
    .unwrap();
  limits.bytes = 3 * bytes_per_entry;
  assert_eq!(limits.capacity(config.max_events).unwrap(), 3);
  let session = ManualSession::start_publishing(
    config,
    Some(|| NOW.load(Ordering::Acquire)),
    None,
    None,
    Some(limits),
  )
  .unwrap();
  let mut producer = session.register("game").unwrap();
  marker(&mut producer, 41, "expired");
  marker(&mut producer, 42, "at_start");
  producer.report_loss(Stream::Application, Timestamp(45 * SECOND));
  marker(&mut producer, 46, "before_end");
  NOW.store(47 * SECOND, Ordering::Release);
  let first = session.saver().unwrap().save_recent().unwrap();
  marker(&mut producer, 47, "at_end");
  for time in 48..=54 {
    marker(&mut producer, time, "later");
  }
  let first_path = first.wait().unwrap().join("trace.json");
  let bytes = fs::read(&first_path).unwrap();
  let trace: Value = serde_json::from_slice(&bytes).unwrap();
  assert_eq!(labels(&trace), ["at_start", "before_end"]);
  let metadata = &trace["lambda"];
  assert_eq!(
    metadata["window"],
    json!({
      "requested_start_ns": 42 * SECOND, "requested_end_ns": 47 * SECOND,
      "actual_start_ns": 42 * SECOND, "actual_end_ns": 47 * SECOND,
      "gpu_pending": false
    })
  );
  let gaps = metadata["gaps"].as_array().unwrap();
  assert_eq!(gaps.len(), 1);
  assert_eq!(gaps[0]["first"], 45 * SECOND);
  assert_eq!(gaps[0]["count"], 1);

  NOW.store(55 * SECOND, Ordering::Release);
  let last = session.saver().unwrap().save_recent().unwrap();
  drop(producer);
  let directory = session.stop().wait().unwrap();
  assert!(last.is_finished());
  let trace: Value = serde_json::from_slice(
    &fs::read(last.wait().unwrap().join("trace.json")).unwrap(),
  )
  .unwrap();
  assert_eq!(labels(&trace), ["later", "later", "later"]);
  let metadata = &trace["lambda"];
  assert_eq!(metadata["window"]["requested_start_ns"], 50 * SECOND);
  assert_eq!(metadata["window"]["actual_start_ns"], 51 * SECOND + 1);
  assert_eq!(metadata["window"]["actual_end_ns"], 55 * SECOND);
  assert_eq!(metadata["gaps"], json!([]));
  assert_eq!(fs::read(&first_path).unwrap(), bytes);
  assert!(!directory.join("trace.json").exists());
  let summary: Value =
    serde_json::from_slice(&fs::read(directory.join("summary.json")).unwrap())
      .unwrap();
  assert_eq!(summary["gaps"], json!(gaps));
  // The sampled queue maximum survives the final drain. Repeated history
  // eviction must never make its peak exceed the configured three slots.
  let buffers = &summary["buffers"];
  assert_eq!(buffers["queue_capacity"], 64);
  assert_eq!(buffers["queue_peaks"].as_array().unwrap().len(), 1);
  assert!((1..=64).contains(&buffers["queue_peaks"][0].as_u64().unwrap()));
  assert_eq!(buffers["detail_capacity"], 3);
  assert_eq!(buffers["detail_peak"], 3);
  assert!(buffers["queue_bytes"].as_u64().unwrap() > 0);
  assert!(buffers["detail_bytes"].as_u64().unwrap() > 0);
  let history = lambda_profiler::SessionReader::open(&directory).unwrap();
  let captures = &history.index().captures;
  assert_eq!(captures.len(), 2);
  assert_eq!(captures[0].path, "captures/1/trace.json");
  assert_eq!(captures[0].start_ns, 42 * SECOND);
  assert_eq!(captures[1].end_ns, 55 * SECOND);
  assert_eq!(history.summary().gaps[0].count, 1);
  fs::remove_dir_all(root).unwrap();
}
