#![allow(clippy::needless_return)]
//! Physics demo crate for `lambda-rs`.
//!
//! This crate hosts runnable demo binaries under `src/bin/`. Demos in this
//! crate focus on physics and simulation patterns, and may still render using
//! the main `lambda-rs` rendering APIs.

use std::time::Duration;

use lambda::time::{
  FixedStepScheduler,
  FixedStepSchedulerBuilder,
};

#[path = "../../shared/camera.rs"]
pub mod camera;

/// Build one bounded clock for a world's full integration step.
///
/// # Arguments
/// - `seconds` - Positive finite duration of one step, including all substeps.
///
/// # Returns
/// A fresh clock with the default four-tick limit and discard policy.
///
/// # Errors
/// Reports the supplied seconds and cause if conversion fails or rounds to zero.
pub fn fixed_step_scheduler(
  seconds: f32,
) -> Result<FixedStepScheduler, String> {
  let interval = Duration::try_from_secs_f32(seconds).map_err(|error| {
    format!("invalid physics timestep {seconds:?} s: {error}")
  })?;
  return FixedStepSchedulerBuilder::new(interval)
    .build()
    .map_err(|error| {
      format!("invalid physics timestep {seconds:?} s: {error}")
    });
}

/// Preserve the world's full step, including its floating-point rounding.
#[test]
fn clock_uses_full_step() {
  let seconds = 1.0 / 60.0;
  let clock = fixed_step_scheduler(seconds).unwrap();
  assert_eq!(
    clock.interval(),
    Duration::try_from_secs_f32(seconds).unwrap()
  );
}

/// Report both the failing input and the conversion or validation error.
#[test]
fn reject_invalid_steps() {
  for seconds in [
    0.0,
    1e-12,
    -0.1,
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::MAX,
  ] {
    let error = fixed_step_scheduler(seconds).unwrap_err();
    let cause = error
      .strip_prefix(&format!("invalid physics timestep {seconds:?} s: "))
      .unwrap();
    assert!(!cause.is_empty());
    if seconds == 0.0 || seconds == 1e-12 {
      assert!(cause.contains("1 ns"));
    }
  }
}
