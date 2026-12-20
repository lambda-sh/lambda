//! Inspect the public Rust API and the artifacts it publishes.

#[cfg(feature = "profiling-core")]
mod launch;

use lambda::profiling::{
  ProfilerBuilder,
  ProfilerError,
};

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
  };
  use serde_json::{
    json,
    Value,
  };

  use super::*;

  /// The inner guard must close on a return from the middle of an update.
  fn update(abort: bool) {
    let _scope = profiling::scope!("game.update");
    if abort {
      let _child = profiling::scope!("game.retry");
      profiling::marker!("game.skipped");
      return;
    }
    profiling::marker!("game.completed");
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
    let root = std::env::temp_dir()
      .join(format!("lambda-application-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_counter("game.bytes", "bytes", CounterAggregation::Sum)
      .with_counter("game.peak", "items", CounterAggregation::Maximum)
      .with_counter("game.samples", "samples", CounterAggregation::Count)
      .build()
      .unwrap();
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
    assert!(trace.contains("game.current"));
    assert!(!trace.contains("game.incomplete"));
    fs::remove_dir_all(root).unwrap();
  }
}
