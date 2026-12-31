//! Opt-in end-to-end trace export performance comparison.

#![allow(clippy::needless_return)]

#[path = "support/export_benchmark.rs"]
mod support;

use std::{
  fs,
  hint::black_box,
  io,
  path::{
    Path,
    PathBuf,
  },
  time::Instant,
};

use lambda_profiler::SessionReader;
use serde_json::{
  json,
  Value,
};
use support::{
  run_samples,
  save_proof,
  Case,
};

/// Create a short trace with a larger containing interval for partial cases.
///
/// # Arguments
/// - `root` - New directory for the fixture.
/// - `case` - Deterministic selected event and device distribution.
/// - `devices` - Valid device results to include in the trace.
///
/// # Panics
/// If the fixture cannot be created or exceeds reader limits.
fn create_fixture(root: &Path, case: &Case, devices: &[Value]) {
  fs::create_dir_all(root).unwrap();
  let range = case.range();
  let elapsed = range.end + if case.complete() { 0 } else { 1000 };
  let mut summary: Value =
    serde_json::from_slice(include_bytes!("fixtures/summary.json")).unwrap();
  summary["capture_count"] = json!(1);
  summary["elapsed_ns"] = json!(elapsed);
  summary["scopes"] = json!([]);
  summary["coverage"] = json!([{"stream": "application", "start_ns": 0,
    "end_ns": elapsed, "status": "complete"}]);
  summary["metrics"]
    .as_array_mut()
    .unwrap()
    .push(json!({"id": 4,
    "key": "tick", "stream": "application", "kind": "marker",
    "unit": "events", "aggregation": "count"}));
  fs::write(
    root.join("summary.json"),
    serde_json::to_vec(&summary).unwrap(),
  )
  .unwrap();
  fs::write(
    root.join("index.json"),
    json!({"version": 1, "session": 73,
    "captures": [{"path": "trace.json", "start_ns": 0, "end_ns": elapsed,
      "complete": true, "gpu_pending": false}]})
    .to_string(),
  )
  .unwrap();

  let mut events: Vec<_> =
    (0..case.events).map(|index| case.event(index)).collect();
  if !case.complete() {
    for (ordinal, time) in
      [(case.events + 1, 0), (case.events + 2, range.end / 1000)]
    {
      events.push(json!({"ph": "I", "name": "sentinel", "tid": 1, "ts": time,
        "lambda": {"metric": 4, "ordinal": ordinal}}));
    }
  }
  let (draws, passes): (Vec<_>, Vec<_>) = devices
    .iter()
    .partition(|device| device.get("draw").is_some());
  let file = fs::File::create(root.join("trace.json")).unwrap();
  serde_json::to_writer(
    io::BufWriter::new(&file),
    &json!({"traceEvents": events,
    "lambda": {"version": 1, "session": 73, "time_unit": "ns",
      "gpu_passes": passes, "gpu_draws": draws}}),
  )
  .unwrap();
  assert!(file.metadata().unwrap().len() <= 128 * 1024 * 1024);
}

/// Time the public reader path with the file cache warmed and a sink writer.
///
/// # Panics
/// If the fixture, exported identities, or repeated calls fail validation.
#[test]
#[ignore = "opt-in release performance measurement"]
fn benchmark_trace_export() {
  let case = Case::from_environment();
  let devices = case.devices();
  let provided = std::env::var_os("LAMBDA_EXPORT_BENCH_FIXTURES");
  let root = provided.as_ref().map(PathBuf::from).unwrap_or_else(|| {
    std::env::temp_dir()
      .join(format!("lambda-export-bench-{}", std::process::id()))
  });
  if !root.exists() {
    assert_ne!(
      case.kind, "continuous",
      "generate the continuous fixture first"
    );
    create_fixture(&root, &case, &devices);
  }
  let reader = SessionReader::open(&root).unwrap();
  assert!(reader.summary().gaps.is_empty());
  let range = case.range();
  let mut bytes = Vec::new();
  reader.export_trace(range.clone(), &mut bytes).unwrap();
  let output: Value = serde_json::from_slice(&bytes).unwrap();
  let host: Vec<_> = output["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|event| event["ph"] != "M")
    .collect();
  assert_eq!(host.len(), case.events);
  let frames: std::collections::BTreeSet<_> = host
    .iter()
    .filter_map(|event| event["lambda"]["frame"].as_u64())
    .collect();
  assert_eq!(frames.len(), case.frames());
  assert_eq!(
    host
      .iter()
      .filter(|event| event["lambda"]["frame"].is_u64())
      .count(),
    if case.frames() == 0 { 0 } else { case.events }
  );
  let mut actual: Vec<_> = ["gpu_passes", "gpu_draws"]
    .iter()
    .flat_map(|key| {
      output["lambda"][key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|device| device["submission"].as_u64().unwrap())
    })
    .collect();
  actual.sort_unstable();
  assert_eq!(actual, case.expected(&devices));
  assert_eq!(output["lambda"]["gaps"], json!([]));
  assert_eq!(output["lambda"]["window"]["missing_files"], json!([]));
  assert_eq!(output["lambda"]["window"]["gpu_pending"], false);
  save_proof(&bytes);
  drop(output);
  drop(bytes);

  run_samples(case.counts(&devices), |repeats| {
    let before = Instant::now();
    for _ in 0..repeats {
      reader
        .export_trace(black_box(range.clone()), io::sink())
        .unwrap();
    }
    return before.elapsed().as_nanos();
  });
  if provided.is_none() {
    fs::remove_dir_all(root).unwrap();
  }
}

#[cfg(feature = "segments")]
mod continuous {
  use std::sync::{
    Arc,
    OnceLock,
  };

  use lambda_profiler::{
    recording::{
      Event,
      GpuPass,
      GpuSource,
      ManualConfig,
      ManualSession,
      PassResult,
      Payload,
    },
    FrameId,
    Segment,
    SessionId,
    Stream,
    ThreadId,
    Timestamp,
  };

  use super::*;

  /// Synthetic device measurements released once host records are published.
  struct DeviceSource {
    /// Session identity published after the last host batch is written.
    session: Arc<OnceLock<SessionId>>,
    /// Device records awaiting delivery in submission order.
    devices: Vec<Value>,
  }

  impl GpuSource for DeviceSource {
    /// Deliver timestamped results once the recording reports its identity.
    ///
    /// # Arguments
    /// - `_expire` - Whether pending device work should be cancelled.
    /// - `receive` - Consumer accepting a completed measurement.
    ///
    /// # Returns
    /// True while waiting for the session identity, false after delivery.
    ///
    /// # Panics
    /// If a synthetic record does not have the required numeric fields.
    fn poll(
      &mut self,
      _expire: bool,
      receive: &mut dyn FnMut(GpuPass),
    ) -> bool {
      let Some(&session) = self.session.get() else {
        return true;
      };
      for device in self.devices.drain(..) {
        receive(GpuPass {
          session,
          frame: FrameId(device["frame"].as_u64().unwrap()),
          thread: ThreadId(1),
          submitted: Timestamp(device["submitted_ns"].as_u64().unwrap()),
          submission: device["submission"].as_u64().unwrap(),
          pass: 1,
          label: "world".into(),
          draw: None,
          exhausted_draws: 0,
          draw_support: None,
          result: PassResult::Measured { duration_ns: 10 },
        });
      }
      return false;
    }
  }

  /// Generate a finalized binary session with no unexpected event loss.
  ///
  /// # Panics
  /// If recording, segment validation, or fixture publication fails.
  #[test]
  #[ignore = "opt-in continuous benchmark fixture generation"]
  fn generate_continuous_fixture() {
    let case = Case::from_environment();
    assert_eq!(case.kind, "continuous");
    let root =
      PathBuf::from(std::env::var_os("LAMBDA_EXPORT_BENCH_FIXTURES").unwrap());
    assert!(!root.exists());
    let staging = root.with_extension("recording");
    let ready = Arc::new(OnceLock::new());
    let devices = case.devices();
    let session = ManualSession::start_with_source(
      ManualConfig {
        directory: staging.clone(),
        threads: 1,
        capacity: 8192,
        max_events: 4096,
        continuous: true,
        ..Default::default()
      },
      None,
      Some(Box::new(DeviceSource {
        session: ready.clone(),
        devices: devices.clone(),
      })),
    )
    .unwrap();
    let mut producer = session.register("benchmark").unwrap();
    let directory = staging.join(session.id().0.to_string());
    for index in 0..case.events {
      assert!(producer.record_named(Event {
        metric: "tick",
        stream: Stream::Application,
        frame: case.frame(index).map(FrameId),
        time: Timestamp((index as u64 + 1) * 1000),
        payload: Payload::Marker
      }));
      if (index + 1) % 4096 == 0 {
        let started = Instant::now();
        let path =
          directory.join(format!("segments/{}.lps", (index + 1) / 4096));
        while !path.exists() {
          assert!(started.elapsed() < std::time::Duration::from_secs(10));
          std::thread::sleep(std::time::Duration::from_millis(1));
        }
      }
    }
    assert!(producer.record_named(Event {
      metric: "tick",
      stream: Stream::Application,
      frame: None,
      time: Timestamp(case.range().end + 1000),
      payload: Payload::Marker
    }));
    drop(producer);
    ready.set(session.id()).unwrap();
    let finalized = session.stop().wait().unwrap();
    let reader = SessionReader::open(&finalized).unwrap();
    assert!(reader.summary().gaps.is_empty());
    let statistics = reader.summary().continuous.unwrap();
    assert_eq!(statistics.unsaved, 0);
    assert_eq!(statistics.dropped, 0);
    assert_eq!(statistics.written, (case.events + devices.len() + 1) as u64);
    let records: usize = reader
      .index()
      .captures
      .iter()
      .map(|entry| {
        Segment::open(finalized.join(&entry.path))
          .unwrap()
          .records
          .len()
      })
      .sum();
    assert_eq!(records as u64, statistics.written);
    fs::rename(finalized, &root).unwrap();
    fs::remove_dir(staging).unwrap();
  }
}
