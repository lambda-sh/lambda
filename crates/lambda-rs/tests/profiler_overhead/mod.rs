//! Check the independent benchmark without relying on machine speed.

#[path = "../../benches/profiler_overhead/workload.rs"]
mod workload;

use std::time::Duration;

use serde_json::json;

/// Supplies the same arguments as Cargo, including its trailing bench flag.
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
