//! Check the profiler demo's runtime lifecycle and the downstream probe API.
//! The same source must work with and without `lambda-rs/profiling-core`.

use std::cell::Cell;

use lambda::profiling::{
  self,
  ProfilerBuilder,
  ProfilerError,
};

/// Exercise the real event loop on the child process's main thread. A
/// frame limit dispatches shutdown directly, without a queued user event.
/// Detachment must follow listener delivery even for an unsubscribed
/// component. Run with the engine's profiling-runtime-detail feature.
#[test]
#[ignore = "requires a display, GPU and lambda-rs/profiling-runtime-detail"]
fn frame_limit_detaches_each_component_once() {
  for count in [1, 2] {
    let root = std::env::temp_dir()
      .join(format!("lambda-shutdown-{}-{count}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut command =
      std::process::Command::new(env!("CARGO_BIN_EXE_profiler"));
    command.current_dir(&root).args([
      "--capture",
      "--runtime-detail",
      "--frames",
      "2",
    ]);
    if count == 2 {
      command.arg("--two-components");
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let session = stdout
      .lines()
      .find_map(|line| line.strip_prefix("Saved session "))
      .expect("the runtime must publish the capture before returning");
    let trace: serde_json::Value = serde_json::from_reader(
      std::fs::File::open(root.join(session).join("trace.json")).unwrap(),
    )
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();

    let events = trace["traceEvents"].as_array().unwrap();
    let names: Vec<_> = events
      .iter()
      .filter_map(|event| event["name"].as_str())
      .collect();
    let occurrences =
      |name: &str| names.iter().filter(|event| **event == name).count();

    assert_eq!(trace["lambda"]["gaps"], serde_json::json!([]));
    assert_eq!(occurrences("runtime.component.attach"), count);
    assert_eq!(occurrences("runtime.component.update"), 2 * count);
    assert_eq!(occurrences("runtime.component.detach"), count);
    assert_eq!(occurrences("profiler.simulation"), 2);
    assert_eq!(occurrences("profiler.steps"), 2);
    assert_eq!(occurrences("profiler.catch_up"), 2);

    let mut detached: Vec<_> = events
      .iter()
      .filter(|event| event["name"] == "runtime.component.detach")
      .map(|event| event["lambda"]["component"].as_u64().unwrap())
      .collect();
    detached.sort_unstable();
    assert_eq!(detached, (1..=count as u64).collect::<Vec<_>>());

    if count == 2 {
      let position =
        |name: &str| names.iter().position(|event| *event == name).unwrap();
      assert_eq!(occurrences("profiler.first_listener"), 1);
      assert_eq!(occurrences("profiler.second_listener"), 1);
      let first = position("profiler.first_listener");
      let second = position("profiler.second_listener");
      let detach = position("runtime.component.detach");
      assert!(first < second && second < detach);
    } else {
      assert_eq!(occurrences("profiler.first_listener"), 0);
      assert_eq!(occurrences("profiler.second_listener"), 0);
    }
  }
}

/// Each argument increments the same counter. A disabled macro must skip
/// both its label and its value, even when the application defines neither
/// the recorder dependency nor any corresponding features.
///
/// # Arguments
/// - `evaluations` - Shared counter incremented by each evaluated probe
///   argument.
fn observe(evaluations: &Cell<u32>) {
  let _scope = profiling::scope!({
    evaluations.set(evaluations.get() + 1);
    "downstream.update"
  });
  profiling::counter!(
    {
      evaluations.set(evaluations.get() + 1);
      "downstream.count"
    },
    {
      evaluations.set(evaluations.get() + 1);
      7_u32
    }
  );
  profiling::marker!({
    evaluations.set(evaluations.get() + 1);
    "downstream.done"
  });
  // Keep the parameter used even when all three macros are inert.
  let _ = evaluations;
}

/// Optionally pin the expected build so an accidentally disabled feature
/// cannot satisfy the enabled verification run.
#[test]
fn downstream_probes_follow_the_engine_build() {
  let expected = std::env::var("LAMBDA_TEST_EXPECT_PROFILING").ok();
  let evaluations = Cell::new(0);
  let root = std::env::temp_dir()
    .join(format!("lambda-downstream-{}", std::process::id()));

  observe(&evaluations);
  assert_eq!(evaluations.get(), 0);

  match ProfilerBuilder::new().with_output_directory(&root).build() {
    Err(ProfilerError::Unavailable) => {
      assert_ne!(expected.as_deref(), Some("enabled"));
      observe(&evaluations);
      assert_eq!(evaluations.get(), 0);
      assert!(!root.exists());
    }
    Ok(profiler) => {
      assert_ne!(expected.as_deref(), Some("disabled"));
      std::fs::create_dir(&root).unwrap();
      let recording = profiler.start().unwrap();
      // A recording elsewhere in the process cannot enable probes on a
      // thread that has no producer. Exercise literal and computed labels.
      std::thread::spawn(|| {
        let unrelated = Cell::new(0);
        let _scope = profiling::scope!("unregistered");
        observe(&unrelated);
        assert_eq!(unrelated.get(), 0);
      })
      .join()
      .unwrap();
      observe(&evaluations);
      assert_eq!(evaluations.get(), 4);
      let completion = recording.stop().unwrap();
      observe(&evaluations);
      assert_eq!(evaluations.get(), 4);
      let directory = completion.wait().unwrap();

      let trace: serde_json::Value = serde_json::from_reader(
        std::fs::File::open(directory.join("trace.json")).unwrap(),
      )
      .unwrap();
      let events = trace["traceEvents"].as_array().unwrap();

      assert!(!events.iter().any(|event| event["name"] == "unregistered"));
      for label in ["downstream.update", "downstream.count", "downstream.done"]
      {
        assert_eq!(
          events.iter().filter(|event| event["name"] == label).count(),
          1,
          "expected one registered event named {label}"
        );
      }

      // The worker attempted one literal scope and three computed probes.
      // Rejected probes contribute to loss metadata without emitting events.
      let gaps = trace["lambda"]["gaps"].as_array().unwrap();
      let rejected: u64 = gaps
        .iter()
        .filter(|gap| gap["stream"] == "application")
        .filter(|gap| gap["reason"] == "unregistered_thread")
        .map(|gap| gap["count"].as_u64().unwrap())
        .sum();
      assert_eq!(rejected, 4);

      std::fs::remove_dir_all(root).unwrap();
    }
    Err(error) => panic!("unexpected profiler error: {error}"),
  }
}
