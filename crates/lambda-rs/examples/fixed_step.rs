//! Run a headless fixed-step clock with the `physics-2d` world.
#![allow(clippy::needless_return)]
use std::{
  convert::Infallible,
  error::Error,
  time::Duration,
};

use lambda::{
  physics::PhysicsWorld2DBuilder,
  time::FixedStepSchedulerBuilder,
};

/// Drive one headless world through a stall and a short update.
///
/// # Returns
/// Success after both advances and their reports.
///
/// # Errors
/// Returns a configuration, time conversion or scheduling error.
fn main() -> Result<(), Box<dyn Error>> {
  let mut world = PhysicsWorld2DBuilder::new()
    .with_timestep_seconds(0.020)
    .build()?;
  let interval = Duration::try_from_secs_f32(world.timestep_seconds())?;
  let mut scheduler = FixedStepSchedulerBuilder::new(interval).build()?;

  for elapsed in [Duration::from_millis(205), Duration::from_millis(15)] {
    let report = scheduler.advance(elapsed, |_| {
      world.step();
      return Ok::<(), Infallible>(());
    })?;

    println!("{} ticks, {:?} dropped", report.completed, report.dropped);
  }

  return Ok(());
}
