//! Compile this downstream crate unchanged with and without
//! `--features lambda-rs/profiling-core`. No local feature selects a macro.

use std::cell::Cell;

use lambda::profiling::{
  self,
  ProfilerBuilder,
  ProfilerError,
};

/// Each argument increments the same counter. A disabled macro must skip
/// both its label and its value, even when the application defines neither
/// the recorder dependency nor any corresponding features.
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
      let trace =
        std::fs::read_to_string(directory.join("trace.json")).unwrap();
      assert!(!trace.contains("unregistered"));
      for label in ["downstream.update", "downstream.count", "downstream.done"]
      {
        assert!(trace.contains(label));
      }
      std::fs::remove_dir_all(root).unwrap();
    }
    Err(error) => panic!("unexpected profiler error: {error}"),
  }
}
