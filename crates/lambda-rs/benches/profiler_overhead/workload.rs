//! Deterministic simulation and frame measurement shared with
//! integration tests.

#[cfg(feature = "physics-2d")]
#[path = "physics.rs"]
mod physics;
#[path = "render.rs"]
mod render;

use std::{
  hint::black_box,
  mem::size_of_val,
  time::Duration,
};

use args::{
  Argument,
  ArgumentParser,
  ArgumentType,
};
use lambda::profiling::{
  self,
  CaptureMode,
  ProfilerBuilder,
  RecordingLimits,
};
use serde_json::{
  json,
  Value,
};

const SEED: u32 = 0x4c41_4d42;
const WARMUP_FRAMES: usize = 256;
const BODY_COUNT: usize = 4096;
// Bound both the samples and the temporary reporting allocations.
const MAXIMUM_FRAMES: i64 = 1_000_000;

/// A fixed-point body bouncing vertically inside a bounded arena.
struct Body {
  /// Integer distance above the lower boundary in simulation units.
  height: i32,
  /// Signed displacement per update, reversed when the body bounces.
  velocity: i32,
}

/// Generate the same staggered positions and velocities on every platform.
///
/// # Returns
/// Bodies initialized with the repeatable simulation state.
fn initial_bodies() -> Vec<Body> {
  let mut state = SEED;
  return (0..BODY_COUNT)
    .map(|_| {
      state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
      return Body {
        height: (state >> 16) as i32,
        velocity: (state & 255) as i32 + 1,
      };
    })
    .collect();
}

/// Advance one fixed step, independent of the time the host took to run it.
///
/// Keep the simulation in its own function so adding a probe to the caller
/// cannot change register allocation and branching inside the body loop.
///
/// # Arguments
/// - `bodies` - Simulation state to update in place for one fixed step.
#[inline(never)]
fn advance(bodies: &mut [Body]) {
  const CEILING: i32 = 65_535;
  for body in bodies.iter_mut() {
    body.height += body.velocity;
    if body.height >= CEILING {
      body.height = 2 * CEILING - body.height;
      body.velocity = -body.velocity;
    } else if body.height <= 0 {
      body.height = -body.height;
      body.velocity = -body.velocity;
    }
  }
  black_box(bodies);
}

/// Validate the requested configuration before allocating sample storage.
///
/// # Arguments
/// - `arguments` - Benchmark command line including the executable name.
///
/// # Returns
/// Validated frame count, recording mode and scene name in that order.
///
/// # Errors
/// Reports invalid arguments, unsupported workloads or incompatible feature and
/// mode selections.
fn configuration(
  arguments: &[String],
) -> Result<(usize, String, String), String> {
  let parsed = ArgumentParser::new("profiler_overhead")
    .with_argument(Argument::new("--scene").is_required(true))
    .with_argument(Argument::new("--mode").is_required(true))
    .with_argument(
      Argument::new("--frames")
        .with_type(ArgumentType::Integer)
        .is_required(true),
    )
    .with_argument(Argument::new("--bench").with_type(ArgumentType::Boolean))
    .parse(arguments)
    .map_err(|error| error.to_string())?;

  let scene = parsed.get_string("--scene").unwrap_or_default();
  let mode = parsed.get_string("--mode").unwrap_or_default();
  let rendering = match scene.as_str() {
    "simulation" => false,
    "physics" if cfg!(feature = "physics-2d") => false,
    "physics" => return Err("enable physics-2d for --scene physics".into()),
    "instanced" | "offscreen" => true,
    _ => {
      return Err(
        "expected --scene simulation, physics, instanced or offscreen".into(),
      )
    }
  };

  match (mode.as_str(), cfg!(feature = "profiling-core")) {
    ("off", false) => {}
    (_, true) if scene == "physics" && !cfg!(feature = "profiling-physics") => {
      return Err("enable profiling-physics for the physics benchmark".into())
    }
    ("detail", true)
      if scene == "physics" && cfg!(feature = "profiling-physics-detail") => {}
    ("detail", true) if scene == "physics" => {
      return Err("enable profiling-physics-detail for --mode detail".into())
    }
    ("recording" | "inactive" | "rolling" | "automatic", true)
      if !rendering => {}
    ("inactive" | "rolling" | "automatic" | "errors" | "detail", true)
      if rendering && cfg!(feature = "profiling-render") => {}
    (_, false) => return Err("use --mode off or compile the profiler".into()),
    (_, true) if rendering => {
      return Err(
        "enable profiling-render and choose inactive, \
         rolling, automatic, detail or errors"
          .into(),
      )
    }
    _ => {
      return Err(
        "choose inactive, recording, rolling or automatic with profiling-core"
          .into(),
      )
    }
  }

  match parsed.get_i64("--frames") {
    Some(count @ 1..=MAXIMUM_FRAMES) => {
      return Ok((count as usize, mode, scene))
    }
    _ => return Err(format!("expected --frames in 1..={MAXIMUM_FRAMES}")),
  }
}

/// Windowless runs have no presentation or event loop. Arm the same
/// automatic policy as the renderer without inventing runtime updates.
///
/// # Arguments
/// - `mode` - Requested simulation recording mode.
///
/// # Returns
/// A builder selecting rolling or automatic capture for those modes and manual
/// control otherwise.
fn simulation_builder(mode: &str) -> ProfilerBuilder {
  let policy = match mode {
    "rolling" => CaptureMode::Rolling,
    "automatic" => CaptureMode::Automatic,
    _ => CaptureMode::Manual,
  };
  return ProfilerBuilder::new().with_mode(policy);
}

/// The compiled-in CPU workloads must accept both standard capture policies
/// before the independent clock starts. No global session is needed here.
#[cfg(feature = "profiling-runtime")]
#[test]
fn standard_capture_modes_are_valid_for_windowless_workloads() {
  for scene in ["simulation", "physics"] {
    if scene == "physics"
      && !cfg!(all(feature = "physics-2d", feature = "profiling-physics"))
    {
      continue;
    }
    for (mode, expected) in [
      ("rolling", CaptureMode::Rolling),
      ("automatic", CaptureMode::Automatic),
    ] {
      assert_eq!(simulation_builder(mode).build().unwrap().mode(), expected);
      let arguments = [
        "profiler_overhead",
        "--scene",
        scene,
        "--mode",
        mode,
        "--frames",
        "10000",
      ]
      .map(String::from);
      assert_eq!(
        configuration(&arguments).unwrap(),
        (10_000, mode.to_owned(), scene.to_owned())
      );
    }
  }
}

/// Measure start-to-start intervals with a caller-supplied monotonic clock.
///
/// # Arguments
/// - `arguments` - Process arguments, including the benchmark executable.
/// - `now` - Independent elapsed time, read once per frame boundary.
///
/// # Returns
/// A JSON report with ordered intervals, nearest-rank percentiles, workload
/// identity, and the bytes occupied by bodies and samples during measurement.
///
/// # Errors
/// Returns a diagnostic for invalid arguments or an invalid clock interval.
pub(super) fn measure(
  arguments: &[String],
  mut now: impl FnMut() -> Duration,
) -> Result<Value, String> {
  let (frames, mode, scene) = configuration(arguments)?;
  #[cfg(feature = "physics-2d")]
  if scene == "physics" {
    return physics::measure(&mode, frames, now)
      .map_err(|error| error.to_string());
  }
  if scene != "simulation" {
    return render::measure(&scene, &mode, frames)
      .map_err(|error| error.to_string());
  }
  // Allocate identical simulation and sample storage before any
  // mode-specific preparation can influence their placement.
  let mut bodies = initial_bodies();
  let mut intervals = Vec::with_capacity(frames);
  let profiler = if mode == "off" {
    None
  } else {
    // This unpaced loop has one producer. Give it the full default
    // queue budget so the worker can sleep through a burst without
    // losing scopes. Keep the budget fixed for longer wraparound runs.
    let limits = RecordingLimits::default();
    Some(
      simulation_builder(&mode)
        .with_limits(RecordingLimits {
          threads: 1,
          capacity: limits.threads * limits.capacity,
          ..limits
        })
        .build()
        .map_err(|error| error.to_string())?,
    )
  };
  for _ in 0..WARMUP_FRAMES {
    advance(&mut bodies);
  }

  let recording = match profiler.as_ref() {
    Some(handle) if mode != "inactive" => {
      Some(handle.start().map_err(|error| error.to_string())?)
    }
    _ => None,
  };
  let mut start = now();
  for _ in 0..frames {
    {
      let _scope = profiling::scope!("benchmark.simulation");
      advance(&mut bodies);
    }
    let end = now();
    let interval = end.checked_sub(start).ok_or("clock moved backwards")?;
    let nanoseconds = u64::try_from(interval.as_nanos())
      .map_err(|_| "frame interval exceeds the nanosecond range")?;
    intervals.push(nanoseconds);
    start = end;
  }

  // No sorting, serialization, or checksum work inside the measured loop.
  let capture = if let Some(recording) = recording {
    let directory = recording
      .stop()
      .and_then(|completion| completion.wait())
      .map_err(|error| error.to_string())?;
    let summary = std::fs::File::open(directory.join("summary.json"))
      .map_err(|error| error.to_string())?;
    let saved: Value =
      serde_json::from_reader(summary).map_err(|error| error.to_string())?;
    Some(json!({
      "directory": directory,
      "scopes": saved["scopes"],
      "gaps": saved["gaps"],
    }))
  } else {
    None
  };
  let checksum = bodies.iter().fold(0_u64, |value, body| {
    return value
      .rotate_left(7)
      .wrapping_add(body.height as u64)
      .wrapping_add_signed(i64::from(body.velocity));
  });

  return Ok(report(
    intervals,
    json!({
      "scene": "simulation",
      "mode": mode,
      "capture": capture,
      "seed": SEED,
      "bodies": BODY_COUNT,
      "checksum": format!("{checksum:016x}"),
      "warmup_frames": WARMUP_FRAMES,
      "frames": frames,
      "body_bytes": size_of_val(bodies.as_slice()),
    }),
  ));
}

/// Apply the same nearest-rank and frame numbering rules to both simulations.
///
/// # Arguments
/// - `intervals` - Nonempty sequence of measured step durations in nanoseconds.
/// - `result` - JSON object containing the workload-specific fields.
///
/// # Returns
/// The report with ordered observations, distribution statistics and the
/// one-based slowest frame.
///
/// # Panics
/// If the supplied interval list is empty or the destination cannot hold named
/// fields.
fn report(intervals: Vec<u64>, mut result: Value) -> Value {
  let frames = intervals.len();
  let mut ordered = intervals.clone();
  ordered.sort_unstable();
  let percentile = |rank: usize| ordered[(rank * frames).div_ceil(100) - 1];
  let slowest = percentile(100);
  let slowest_frame = intervals
    .iter()
    .position(|&interval| interval == slowest)
    .map(|index| index + 1);
  result["sample_bytes"] = json!(size_of_val(intervals.as_slice()));
  result["median_ns"] = json!(percentile(50));
  result["p99_ns"] = json!(percentile(99));
  result["worst_ns"] = json!(slowest);
  result["slowest_frame"] = json!(slowest_frame);
  result["intervals_ns"] = json!(intervals);
  return result;
}
