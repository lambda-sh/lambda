//! Inspect process memory without installing an allocator wrapper.

use std::{
  fs,
  process::Command,
  time::{
    Duration,
    Instant,
  },
};

use lambda::profiling::{
  ProcessMemoryStatus,
  ProfileStream,
  ProfilerBuilder,
  SnapshotWindow,
};
use serde_json::Value;

/// Reject invalid polling intervals and accidental activation
/// of a disabled stream.
#[test]
fn process_interval_requires_a_valid_resource_stream() {
  for interval in [Duration::ZERO, Duration::from_micros(999), Duration::MAX] {
    assert!(ProfilerBuilder::new()
      .with_process_memory_interval(interval)
      .build()
      .is_err());
  }
  assert!(ProfilerBuilder::new()
    .with_streams(&[ProfileStream::Application])
    .with_process_memory_interval(Duration::from_secs(1))
    .build()
    .is_err());
}

/// Isolate ownership and compare real readings across live and saved views.
#[test]
fn native_process_sample() {
  const CHILD: &str = "LAMBDA_TEST_PROCESS_MEMORY";
  if std::env::var_os(CHILD).is_none() {
    let output = Command::new(std::env::current_exe().unwrap())
      .args([
        "--exact",
        "profiling::process::native_process_sample",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .output()
      .unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
      output.status.success() && report.contains("verified process probe"),
      "{output:?}"
    );
    println!("{report}");
    return;
  }
  let root =
    std::env::temp_dir().join(format!("lambda-memory-{}", std::process::id()));
  let omitted = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Application])
    .build()
    .unwrap();
  omitted.start().unwrap().stop().unwrap().wait().unwrap();
  assert!(omitted.snapshot().unwrap().process_memory().is_none());

  let profiler = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Resources])
    .with_process_memory_interval(Duration::from_millis(10))
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    if let Some(view) = profiler.snapshot() {
      let live = view.process_memory().unwrap();
      assert_eq!(live.interval_ns, 10_000_000);
      if live.status == ProcessMemoryStatus::Unsupported
        || live.bytes.is_some_and(|value| value > 0)
      {
        break;
      }
    }
    assert!(Instant::now() < deadline);
    std::thread::sleep(Duration::from_millis(1));
  }
  let directory = recording.stop().unwrap().wait().unwrap();
  let view = profiler.snapshot().unwrap();
  let memory = view.process_memory().unwrap();
  let summary: Value = serde_json::from_reader(
    fs::File::open(directory.join("summary.json")).unwrap(),
  )
  .unwrap();
  let trace: Value = serde_json::from_reader(
    fs::File::open(directory.join("trace.json")).unwrap(),
  )
  .unwrap();
  assert_eq!(view.dropped(ProfileStream::Resources), 0);
  let saved = &summary["process_memory"];
  assert_eq!(saved["interval_ns"], memory.interval_ns);
  if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
    let key = memory.measure.unwrap();
    let bytes = memory.bytes.unwrap();
    assert!(bytes > 0);
    assert_eq!(saved["measure"], key);
    assert_eq!(saved["reading"]["bytes"], bytes);
    let age = summary["elapsed_ns"].as_u64().unwrap()
      - saved["reading"]["at_ns"].as_u64().unwrap();
    assert_eq!(memory.age_ns, Some(age));
    assert_eq!(
      memory.status,
      if age > memory.interval_ns {
        ProcessMemoryStatus::Stale
      } else {
        ProcessMemoryStatus::Current
      }
    );
    assert!(summary["metrics"].as_array().unwrap().iter().any(|metric| {
      return metric["key"] == key && metric["unit"] == "bytes";
    }));
    let counter = view.counter(key, SnapshotWindow::Cumulative).unwrap();
    assert_eq!(counter.value, bytes as f64);
    let events: Vec<_> = trace["traceEvents"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|event| event["name"] == key && event["ph"] == "C")
      .collect();
    assert_eq!(events.len() as u64, counter.samples);
    assert_eq!(events.last().unwrap()["args"]["value"], counter.value);
    assert!(events
      .iter()
      .all(|event| event["lambda"]["frame"].is_null()));
    assert_eq!(trace["lambda"]["process_memory"]["measure"], key);
  } else {
    assert_eq!(memory.status, ProcessMemoryStatus::Unsupported);
    assert_eq!(memory.bytes, None);
  }
  println!("verified process probe {memory:?}");
  fs::remove_dir_all(root).unwrap();
}
