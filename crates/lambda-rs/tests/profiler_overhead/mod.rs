//! Check the independent benchmark without relying on machine speed.

#[path = "../../benches/profiler_overhead/workload.rs"]
mod workload;

use std::time::Duration;

use serde_json::json;

/// Supplies the same arguments as Cargo, including its trailing bench flag.
///
/// # Arguments
/// - `frames` - Frame count argument, including invalid values under test.
///
/// # Returns
/// Complete simulation command line for the current build.
fn arguments(frames: &str) -> Vec<String> {
  return [
    "profiler_overhead",
    "--scene",
    "simulation",
    "--mode",
    if cfg!(feature = "profiling-core") {
      "inactive"
    } else {
      "off"
    },
    "--frames",
    frames,
    "--bench",
  ]
  .map(String::from)
  .into();
}

/// Isolates an 80 ms hitch between the second and third clock readings.
/// Charging it to the frame that ends the interval shifts the peak by one.
#[test]
fn spike_belongs_to_the_preceding_frame_after_warmup() {
  let mut readings = [500, 516, 596, 612, 628].into_iter();
  let report = workload::measure(&arguments("4"), || {
    return Duration::from_millis(readings.next().unwrap());
  })
  .unwrap();

  assert_eq!(readings.len(), 0);
  assert_eq!(report["warmup_frames"], 256);
  assert_eq!(report["frames"], 4);
  assert_eq!(
    report["intervals_ns"],
    json!([16_000_000, 80_000_000, 16_000_000, 16_000_000])
  );
  assert_eq!(report["slowest_frame"], 2);
  assert_eq!(report["median_ns"], 16_000_000);
  assert_eq!(report["p99_ns"], 80_000_000);
}

/// Workload identity must depend on simulated work and never on wall time.
#[test]
fn simulated_state_is_independent_of_the_timer() {
  let run = |count, interval| {
    let mut elapsed = Duration::ZERO;
    return workload::measure(&arguments(count), || {
      elapsed += Duration::from_nanos(interval);
      return elapsed;
    })
    .unwrap();
  };
  let first = run("100", 10);
  let second = run("100", 20);
  assert_eq!(first["seed"], second["seed"]);
  assert_eq!(first["checksum"], second["checksum"]);
  assert_ne!(first["checksum"], run("101", 10)["checksum"]);
  assert_ne!(first["intervals_ns"], second["intervals_ns"]);
}

/// The single simulation producer emits one scope per step. Check the
/// actual queue capacity as well as delivery so a fast worker cannot hide
/// a regression. A child process isolates the active profiler and its files.
#[cfg(feature = "profiling-core")]
#[test]
fn simulation_buffers_a_full_run() {
  use std::{
    fs,
    process::Command,
  };

  use lambda::profiling::RecordingLimits;

  const CHILD: &str = "LAMBDA_SIMULATION_QUEUE_TEST";
  const FRAMES: usize = 10_000;
  if std::env::var_os(CHILD).is_none() {
    let root = std::env::temp_dir()
      .join(format!("lambda-simulation-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
      .current_dir(&root)
      .args([
        "--exact",
        "profiler_overhead::simulation_buffers_a_full_run",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .output()
      .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(
      result.status.success()
        && String::from_utf8_lossy(&result.stdout)
          .contains("verified simulation queue"),
      "{result:?}"
    );
    return;
  }

  let mut input = arguments(&FRAMES.to_string());
  input[4] = "rolling".to_owned();
  let mut elapsed = Duration::ZERO;
  let report = workload::measure(&input, || {
    elapsed += Duration::from_nanos(1_458);
    return elapsed;
  })
  .unwrap();
  let directory = report["capture"]["directory"].as_str().unwrap();
  let summary: serde_json::Value = serde_json::from_slice(
    &fs::read(std::path::Path::new(directory).join("summary.json")).unwrap(),
  )
  .unwrap();
  let settings = &summary["metadata"];
  let defaults = RecordingLimits::default();
  let capacity = settings["capacity"].as_u64().unwrap();
  assert!(capacity >= FRAMES as u64, "only {capacity} producer slots");
  assert_eq!(settings["threads"], 1);
  assert!(capacity <= (defaults.threads * defaults.capacity) as u64);
  assert_eq!(settings["max_events"], defaults.max_events);
  assert_eq!(summary["gaps"], json!([]));
  assert_eq!(summary["scopes"][0]["count"], FRAMES);
  println!("verified simulation queue");
}

/// Unsupported inputs must never produce a misleading baseline.
#[test]
fn invalid_runs_are_rejected_before_timing() {
  for (index, invalid) in [
    (2, "unknown"),
    (4, "invalid-mode"),
    (
      4,
      if cfg!(feature = "profiling-core") {
        "off"
      } else {
        "recording"
      },
    ),
    (6, "0"),
    (6, "-1"),
    (6, "not-a-count"),
    (6, "1000001"),
  ] {
    let mut input = arguments("1");
    input[index] = invalid.to_owned();
    assert!(workload::measure(&input, || unreachable!()).is_err());
  }
}

/// Changing the independent timer cannot alter the fixed physics workload.
#[cfg(all(
  feature = "physics-2d",
  any(not(feature = "profiling-core"), feature = "profiling-physics")
))]
#[test]
fn physics_uses_fixed_steps() {
  let mut input = arguments("8");
  input[2] = "physics".to_owned();
  let run = |interval| {
    let mut elapsed = Duration::ZERO;
    return workload::measure(&input, || {
      elapsed += Duration::from_nanos(interval);
      return elapsed;
    })
    .unwrap();
  };
  let first = run(10);
  let second = run(20);
  assert_eq!(first["bodies"], 65);
  assert_eq!(first["substeps"], 4);
  assert_eq!(first["intervals_ns"], json!(vec![10; 8]));
  assert_eq!(first["checksum"], second["checksum"]);
  assert_eq!(first["collisions"], second["collisions"]);
  assert_ne!(first["intervals_ns"], second["intervals_ns"]);
}
