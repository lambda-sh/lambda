//! Deterministic 2D workload. The independent timer never drives the world.

use std::{
  error::Error,
  fs::File,
  hint::black_box,
  time::Duration,
};

use lambda::{
  physics::{
    Collider2DBuilder,
    PhysicsWorld2DBuilder,
    RigidBody2DBuilder,
    RigidBodyType,
  },
  profiling::{
    ProfileStream,
    RecordingLimits,
  },
};
use serde_json::{
  json,
  Value,
};

use super::{
  report,
  WARMUP_FRAMES,
};

/// Keep balls in separate lanes, relaunching one per step. This prevents
/// the scene from becoming an idle world after the initial contacts.
///
/// # Arguments
/// - `mode` - Requested profiler mode for this simulation.
/// - `frames` - Number of fixed steps to measure after warmup.
/// - `now` - Monotonic clock sampled around each step.
///
/// # Returns
/// A JSON report with step durations, collision counts and capture information.
///
/// # Errors
/// Reports physics setup or update errors, invalid timing, recording failures
/// or inconsistent capture data.
pub(super) fn measure(
  mode: &str,
  frames: usize,
  mut now: impl FnMut() -> Duration,
) -> Result<Value, Box<dyn Error>> {
  const BALLS: usize = 64;
  const SUBSTEPS: u32 = 4;
  let mut world = PhysicsWorld2DBuilder::new()
    .with_substeps(SUBSTEPS)
    .build()?;
  let floor = RigidBody2DBuilder::new(RigidBodyType::Static)
    .with_position(0.0, -0.5)
    .build(&mut world)?;
  Collider2DBuilder::rectangle(40.0, 0.5).build(&mut world, floor)?;
  let mut balls = Vec::with_capacity(BALLS);
  for index in 0..BALLS {
    let body = RigidBody2DBuilder::new(RigidBodyType::Dynamic)
      .with_position(index as f32 - 32.0, 1.0)
      .build(&mut world)?;
    Collider2DBuilder::circle(0.25).build(&mut world, body)?;
    balls.push(body);
  }
  let mut intervals = Vec::with_capacity(frames);
  let profiler = if mode == "off" {
    None
  } else {
    let mut builder =
      super::simulation_builder(mode).with_limits(RecordingLimits {
        threads: 1,
        capacity: 8192,
        // Manual captures retain four counters/timings, four substeps and
        // a query per frame. Keep rolling limits fixed for longer repeats.
        max_events: if matches!(mode, "recording" | "detail") {
          frames * 9
        } else {
          90_000
        },
      });
    // Preserve the isolated manual and detailed step measurements.
    // Standard runs also need the runtime policy and process sampler.
    if matches!(mode, "recording" | "detail") {
      builder = builder.with_streams(&[ProfileStream::Physics]);
    }
    if mode == "detail" {
      builder = builder.with_detail(&[ProfileStream::Physics]);
    }
    Some(builder.build()?)
  };

  let mut advance = |index: usize| -> Result<usize, Box<dyn Error>> {
    balls[index % BALLS].set_velocity(&mut world, 0.0, 3.0)?;
    world.step();
    black_box(world.raycast([0.0, 4.0], [0.0, -1.0], 6.0));
    return Ok(world.collision_events().count());
  };
  for index in 0..WARMUP_FRAMES {
    advance(index)?;
  }
  let recording = match profiler.as_ref() {
    Some(handle) if mode != "inactive" => Some(handle.start()?),
    _ => None,
  };
  let mut collisions = 0;
  let mut start = now();
  for index in 0..frames {
    collisions += advance(WARMUP_FRAMES + index)?;
    let end = now();
    let interval = end.checked_sub(start).ok_or("clock moved backwards")?;
    intervals.push(u64::try_from(interval.as_nanos())?);
    start = end;
  }

  let capture = if let Some(recording) = recording {
    let directory = recording.stop()?.wait()?;
    let summary: Value =
      serde_json::from_reader(File::open(directory.join("summary.json"))?)?;
    Some(json!({
      "directory": directory,
      "scopes": summary["scopes"],
      "gaps": summary["gaps"],
    }))
  } else {
    None
  };
  let mut checksum = 0_u64;
  for ball in balls {
    for value in ball
      .position(&world)?
      .into_iter()
      .chain(ball.velocity(&world)?)
    {
      checksum = checksum
        .rotate_left(7)
        .wrapping_add(u64::from(value.to_bits()));
    }
  }
  return Ok(report(
    intervals,
    json!({
      "scene": "physics", "mode": mode, "frames": frames,
      "warmup_frames": WARMUP_FRAMES, "bodies": BALLS + 1, "substeps": SUBSTEPS,
      "checksum": format!("{checksum:016x}"), "collisions": collisions,
      "capture": capture,
    }),
  ));
}
