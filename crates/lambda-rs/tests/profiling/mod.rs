//! Inspect the public Rust API and the artifacts it publishes.

#[cfg(all(
  feature = "profiling-audio",
  any(
    feature = "audio-sound-buffer-wav",
    feature = "audio-sound-buffer-vorbis"
  )
))]
mod audio;
#[cfg(feature = "profiling-core")]
mod launch;
#[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
mod physics;
#[cfg(feature = "profiling-resources")]
mod process;
#[cfg(feature = "profiling-resources")]
mod resources;
#[cfg(any(
  all(feature = "physics-2d", feature = "profiling-physics"),
  all(feature = "audio-sound-buffer-wav", feature = "profiling-audio")
))]
mod standalone;

use lambda::profiling::{
  ProfilerBuilder,
  ProfilerError,
};

/// The same unmodified application probes must stay inert when compiled
/// out and when recording support is present but no session has started.
#[test]
fn idle_probes_skip_argument_evaluation() {
  #[cfg(feature = "profiling-core")]
  let profiler = ProfilerBuilder::new().build().unwrap();
  let evaluated = std::cell::Cell::new(false);
  let _scope = lambda::profiling::scope!({
    evaluated.set(true);
    "game.update"
  });
  lambda::profiling::counter!("game.steps", {
    evaluated.set(true);
    1
  });
  lambda::profiling::marker!({
    evaluated.set(true);
    "game.ready"
  });
  assert!(!evaluated.get());
  #[cfg(feature = "profiling-core")]
  assert!(profiler.snapshot().is_none());
}

/// Explicit control failures identify the feature needed to start recording.
#[cfg(not(feature = "profiling-core"))]
#[test]
fn unavailable_control_names_the_feature() {
  let Err(error) = ProfilerBuilder::new().build() else {
    panic!("default build unexpectedly included a recorder");
  };
  assert!(matches!(error, ProfilerError::Unavailable));
  assert!(error.to_string().contains("profiling-core"));
}

#[cfg(feature = "profiling-core")]
mod active {
  use std::fs::{
    self,
    File,
  };

  use lambda::profiling::{
    self,
    CounterAggregation,
    ProfileStream,
    RecordingLimits,
    SnapshotWindow,
    StreamStatus,
  };
  use serde_json::{
    json,
    Value,
  };

  use super::*;

  /// The inner guard must close on a return from the middle of an update.
  ///
  /// # Arguments
  /// - `abort` - Whether to return from the nested retry scope before the
  ///   completion marker.
  fn update(abort: bool) {
    let _scope = profiling::scope!("game.update");
    if abort {
      let _child = profiling::scope!("game.retry");
      profiling::marker!("game.skipped");
      return;
    }
    profiling::marker!("game.completed");
  }

  /// Each session observes rejected probes process-wide, including those
  /// from other tests that would otherwise run concurrently.
  ///
  /// # Arguments
  /// - `name` - Test name within the active profiling module.
  ///
  /// # Returns
  /// True after the parent verifies the isolated run, false in the child
  /// executing the test.
  ///
  /// # Panics
  /// If the child cannot run or does not report exactly one passing test.
  fn run_isolated(name: &str) -> bool {
    const CHILD: &str = "LAMBDA_PROBE_TEST";
    if std::env::var_os(CHILD).is_some() {
      return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
      .args(["--exact", &format!("profiling::active::{name}")])
      .env(CHILD, "1")
      .output()
      .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    return true;
  }

  /// Reject unnamed producers, retain registered probes and isolate restarts.
  #[test]
  fn worker_registration() {
    if run_isolated("worker_registration") {
      return;
    }
    let root = std::env::temp_dir()
      .join(format!("lambda-worker-{}", std::process::id()));
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_limits(RecordingLimits {
        threads: 2,
        capacity: 128,
        max_events: 256,
      })
      .with_streams(&[ProfileStream::Application])
      .build()
      .unwrap();
    let recording = profiler.start().unwrap();
    profiling::marker!("game.main");
    std::thread::spawn(|| {
      let _scope = profiling::scope!("game.missing");
      profiling::counter!("game.counter", panic_if_evaluated());
      profiling::marker!("game.marker");
    })
    .join()
    .unwrap();
    let path = recording.stop().unwrap().wait().unwrap();
    let summary: Value =
      serde_json::from_reader(File::open(path.join("summary.json")).unwrap())
        .unwrap();
    assert_eq!(summary["gaps"][0]["reason"], "unregistered_thread");
    assert_eq!(summary["gaps"][0]["count"], 3);
    assert!(summary["coverage"]
      .as_array()
      .unwrap()
      .iter()
      .any(|span| span["status"] == "lost"));
    assert!(profiler.register_thread().is_err());

    // Keep the worker alive across stop. Its stale guard must neither emit
    // into the next session nor deactivate the new owner on drop.
    let recording = profiler.start().unwrap();
    let (ready, wait) = std::sync::mpsc::channel();
    let (resume, restart) = std::sync::mpsc::channel();
    let worker = profiler.clone();
    let thread = std::thread::spawn(move || {
      let guard = worker.register_thread().unwrap();
      assert!(worker.register_thread().is_err());
      {
        let _scope = profiling::scope!("game.worker");
        profiling::counter!("game.jobs", 42);
        profiling::marker!("game.done");
      }
      ready.send(()).unwrap();
      restart.recv().unwrap();
      profiling::counter!("game.stale", panic_if_evaluated());
      drop(guard);
      let _next = worker.register_thread().unwrap();
      profiling::marker!("game.restarted");
    });
    wait.recv().unwrap();
    let extra = profiler.clone();
    std::thread::spawn(move || assert!(extra.register_thread().is_err()))
      .join()
      .unwrap();
    let path = recording.stop().unwrap().wait().unwrap();
    let trace = fs::read_to_string(path.join("trace.json")).unwrap();
    for label in ["game.worker", "game.jobs", "game.done"] {
      assert!(trace.contains(label));
    }
    let next = profiler.start().unwrap();
    resume.send(()).unwrap();
    thread.join().unwrap();
    let path = next.stop().unwrap().wait().unwrap();
    let trace = fs::read_to_string(path.join("trace.json")).unwrap();
    assert!(trace.contains("game.restarted"));
    assert!(!trace.contains("game.stale"));
    let summary: Value =
      serde_json::from_reader(File::open(path.join("summary.json")).unwrap())
        .unwrap();
    assert_eq!(summary["gaps"], json!([]));
    fs::remove_dir_all(root).unwrap();
  }

  /// A late guard must leave a replacement registration's first scope open.
  #[test]
  fn worker_guard_survives_reregistration() {
    if run_isolated("worker_guard_survives_reregistration") {
      return;
    }
    let root = std::env::temp_dir()
      .join(format!("lambda-register-{}", std::process::id()));
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_streams(&[ProfileStream::Application])
      .build()
      .unwrap();
    let recording = profiler.start().unwrap();
    std::thread::spawn(move || {
      let first = profiler.register_thread().unwrap();
      let stale = profiling::scope!("abandoned");
      drop(first);

      let _second = profiler.register_thread().unwrap();
      let _outer = profiling::scope!("replacement");
      drop(stale);
      let _inner = profiling::scope!("child");
    })
    .join()
    .unwrap();

    let directory = recording.stop().unwrap().wait().unwrap();
    let trace: Value = serde_json::from_reader(
      File::open(directory.join("trace.json")).unwrap(),
    )
    .unwrap();
    let events = trace["traceEvents"].as_array().unwrap();
    let child = events
      .iter()
      .find(|event| event["name"] == "child")
      .unwrap();
    assert_eq!(child["lambda"]["parent"], 1);
    assert!(!events.iter().any(|event| event["name"] == "abandoned"));
    fs::remove_dir_all(root).unwrap();
  }

  /// Detect accidental argument evaluation on a rejected probe.
  ///
  /// # Returns
  /// No value is produced because reaching the function is a test failure.
  ///
  /// # Panics
  /// Always, to detect evaluation of an inactive counter argument.
  fn panic_if_evaluated() -> u32 {
    panic!("evaluated a rejected counter");
  }

  /// A legal name length and count can still exceed the serialized summary
  /// budget. Reject that dictionary before allocating recorder buffers.
  #[test]
  fn oversized_dictionary_is_rejected_before_start() {
    let mut builder = ProfilerBuilder::new();
    let prefix = "a".repeat(234);
    for number in 0..50_000 {
      let label = format!("game.{prefix}.{number:05}");
      builder = builder.with_counter(&label, "bytes", CounterAggregation::Last);
    }
    let Err(ProfilerError::Invalid(reason)) = builder.build() else {
      panic!("accepted an unreadable recording");
    };
    assert!(reason.contains("16 MiB"));
  }

  /// Conflicting definitions cannot silently change a persisted unit.
  #[test]
  fn definitions_are_validated_before_start() {
    let result = ProfilerBuilder::new()
      .with_counter("game.upload", "bytes", CounterAggregation::Sum)
      .with_counter("game.upload", "items", CounterAggregation::Sum)
      .build();
    assert!(matches!(result, Err(ProfilerError::Invalid(_))));
  }

  /// The same inputs distinguish the most recent value from the sum and
  /// the maximum. Use a fourth input to distinguish value and sample count.
  #[test]
  fn scopes_and_custom_counters_survive_a_manual_session() {
    if run_isolated("scopes_and_custom_counters_survive_a_manual_session") {
      return;
    }
    let root = std::env::temp_dir()
      .join(format!("lambda-application-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let profiler = ProfilerBuilder::new()
      .with_streams(&[ProfileStream::Application])
      .with_output_directory(&root)
      .with_counter("game.bytes", "bytes", CounterAggregation::Sum)
      .with_counter("game.peak", "items", CounterAggregation::Maximum)
      .with_counter("game.samples", "samples", CounterAggregation::Count)
      .build()
      .unwrap();
    assert!(profiler.snapshot().is_none());
    let recording = profiler.start().unwrap();
    assert_eq!(recording.pending_gpu_passes(), 0);
    assert!(matches!(profiler.clone().start(), Err(ProfilerError::Busy)));
    update(true);
    for value in [4, 2, 3, 1] {
      profiling::counter!("game.steps", value);
      profiling::counter!("game.bytes", value);
      profiling::counter!("game.peak", value);
      profiling::counter!("game.samples", value);
    }
    // Hold a live publication across finalization and a restart.
    let deadline =
      std::time::Instant::now() + std::time::Duration::from_secs(5);
    let held = loop {
      if let Some(snapshot) = profiler.snapshot() {
        if snapshot
          .counter("game.bytes", SnapshotWindow::Cumulative)
          .is_some_and(|value| value.samples == 4)
        {
          break snapshot;
        }
      }
      assert!(std::time::Instant::now() < deadline);
      std::thread::yield_now();
    };
    assert!(!held.is_final());
    assert_eq!(
      held
        .counter("game.bytes", SnapshotWindow::Cumulative)
        .unwrap()
        .value,
      10.0
    );
    assert!(held
      .counter("game.absent", SnapshotWindow::Recent)
      .is_none());
    assert!(held
      .scope("game.update", SnapshotWindow::Cumulative)
      .unwrap()
      .self_ns
      .is_none());
    let completion = recording.stop().unwrap();
    let directory = completion.wait().unwrap();
    let summary: Value = serde_json::from_reader(
      File::open(directory.join("summary.json")).unwrap(),
    )
    .unwrap();
    let trace: Value = serde_json::from_reader(
      File::open(directory.join("trace.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(summary["gaps"], json!([]));
    let final_view = profiler.clone().snapshot().unwrap();
    assert!(final_view.is_final());
    assert!(!final_view.gpu_pending());
    assert!(final_view.sequence() > held.sequence());
    assert_eq!(final_view.session_id(), held.session_id());
    assert_eq!(summary["session"], final_view.session_id());
    let buffers = final_view.buffers().unwrap();
    assert!(buffers.queue_peaks[0] > 0);
    assert!(buffers.detail_peak > 0);
    let reopened = profiling::SessionReader::open(&directory).unwrap();
    assert_eq!(reopened.snapshot().buffers().unwrap(), buffers);
    let interval = final_view.interval_ns(SnapshotWindow::Cumulative);
    assert_eq!(summary["elapsed_ns"], interval.end);
    let coverage = final_view
      .coverage(ProfileStream::Application)
      .next()
      .unwrap();
    assert_eq!(coverage.start_ns..coverage.end_ns, interval);
    assert_eq!(coverage.status, StreamStatus::Complete);
    assert_eq!(final_view.dropped(ProfileStream::Application), 0);
    assert_eq!(
      final_view
        .scope("game.update", SnapshotWindow::Cumulative)
        .unwrap()
        .count,
      1
    );
    assert!(final_view
      .gpu_pass("missing", SnapshotWindow::Cumulative)
      .is_none());
    let metrics = summary["metrics"].as_array().unwrap();
    let counters = summary["counters"].as_array().unwrap();
    for (key, unit, rule, value) in [
      ("game.steps", "count", "last", 1.0),
      ("game.bytes", "bytes", "sum", 10.0),
      ("game.peak", "items", "maximum", 4.0),
      ("game.samples", "samples", "count", 4.0),
    ] {
      let metric = metrics.iter().find(|metric| metric["key"] == key).unwrap();
      assert_eq!(metric["unit"], unit);
      assert_eq!(metric["aggregation"], rule);
      let result = counters
        .iter()
        .find(|item| item["metric"] == metric["id"])
        .unwrap();
      assert_eq!(result["value"], value);
      assert_eq!(result["samples"], 4);
      let counter =
        final_view.counter(key, SnapshotWindow::Cumulative).unwrap();
      assert_eq!(result["value"], counter.value);
      assert_eq!(result["samples"], counter.samples);
    }
    let events = trace["traceEvents"].as_array().unwrap();
    assert_eq!(events.iter().filter(|event| event["ph"] == "X").count(), 2);
    assert!(events.iter().any(|event| event["name"] == "game.skipped"));
    assert!(!events.iter().any(|event| event["name"] == "game.completed"));
    let values: Vec<_> = events
      .iter()
      .filter(|event| event["name"] == "game.steps")
      .map(|event| event["args"]["value"].as_f64().unwrap())
      .collect();
    assert_eq!(values, [4.0, 2.0, 3.0, 1.0]);

    let first = profiler.start().unwrap();
    let stale = profiling::scope!("game.incomplete");
    let closed = first.stop().unwrap();
    let second = profiler.start().unwrap();
    let current = profiling::scope!("game.current");
    drop(stale);
    drop(current);
    let reopened = second.stop().unwrap().wait().unwrap();
    let interrupted = closed.wait().unwrap();
    let summary: Value = serde_json::from_reader(
      File::open(interrupted.join("summary.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(summary["gaps"][0]["count"], 1);
    assert_eq!(summary["counters"], json!([]));
    let trace = fs::read_to_string(reopened.join("trace.json")).unwrap();
    let current_view = profiler.snapshot().unwrap();
    assert_ne!(current_view.session_id(), held.session_id());
    assert!(!held.is_final());
    assert!(current_view
      .scope("game.current", SnapshotWindow::Cumulative)
      .is_some());
    assert!(trace.contains("game.current"));
    assert!(!trace.contains("game.incomplete"));
    // Hold an actual worker publication on a separate reader while the
    // producer fills the entire retention budget and then reports a loss.
    let bounded = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_limits(RecordingLimits {
        threads: 1,
        capacity: 8192,
        max_events: 4096,
      })
      .with_streams(&[ProfileStream::Application])
      .build()
      .unwrap();
    let recording = bounded.start().unwrap();
    profiling::counter!("game.frame", 0);
    let deadline =
      std::time::Instant::now() + std::time::Duration::from_secs(5);
    let reader = loop {
      if let Some(snapshot) = bounded.snapshot() {
        if snapshot
          .counter("game.frame", SnapshotWindow::Cumulative)
          .is_some()
        {
          break snapshot;
        }
      }
      assert!(std::time::Instant::now() < deadline);
      std::thread::yield_now();
    };
    let (release, stalled) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
      stalled
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
      assert_eq!(
        reader
          .counter("game.frame", SnapshotWindow::Cumulative)
          .unwrap()
          .samples,
        1
      );
    });
    for number in 1..=4096 {
      profiling::counter!("game.frame", number);
    }
    let saved = recording.stop().unwrap().wait().unwrap();
    let complete = bounded.snapshot().unwrap();
    release.send(()).unwrap();
    reader.join().unwrap();
    let summary: Value =
      serde_json::from_reader(File::open(saved.join("summary.json")).unwrap())
        .unwrap();
    let frames = complete
      .counter("game.frame", SnapshotWindow::Cumulative)
      .unwrap();
    assert_eq!(frames.samples, 4097);
    assert_eq!(frames.value, 4096.0);
    assert_eq!(complete.dropped(ProfileStream::Application), 1);
    assert_eq!(summary["gaps"][0]["count"], 1);
    assert!(complete
      .coverage(ProfileStream::Application)
      .any(|interval| interval.status == StreamStatus::Lost));
    assert!(complete.coverage(ProfileStream::Runtime).next().is_none());
    fs::remove_dir_all(root).unwrap();
  }
}
