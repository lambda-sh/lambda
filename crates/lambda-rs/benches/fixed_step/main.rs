#![allow(clippy::needless_return)]
//! Measure manual dispatch, bounded catch-up and isolated scheduler allocations.

#[path = "../../src/allocation_audit.rs"]
mod allocation_audit;
mod measure;

use std::{
  hint::black_box,
  time::Duration,
};

use lambda::time::{
  FixedStepScheduler,
  FixedStepSchedulerBuilder,
};
use measure::{
  measure,
  CASES,
  STEP,
};

/// Build the clock shared by each independently driven workload.
///
/// # Returns
/// A fresh clock with a 20 ms interval and the default work limit.
///
/// # Panics
/// If the benchmark configuration becomes invalid.
fn clock() -> FixedStepScheduler {
  return FixedStepSchedulerBuilder::new(STEP).build().unwrap();
}

/// Compare identical callbacks with precomputed and scheduled tick counts.
///
/// # Arguments
/// - `label` - Workload name and number of substeps, if applicable.
/// - `work` - One callback per independent simulation.
///
/// # Panics
/// If a clock rejects elapsed time or runs a different number of callbacks.
fn compare(label: &str, mut work: Vec<impl FnMut(Duration)>) {
  let count = work.len();
  let mut clocks: Vec<_> = (0..count).map(|_| clock()).collect();
  for elapsed in CASES {
    let ticks = (elapsed.as_nanos() / STEP.as_nanos()).min(4);
    let case = format!("{label} count={count} elapsed={elapsed:?}");
    measure(&format!("manual {case}"), || {
      for callback in &mut work {
        for _ in 0..black_box(ticks) {
          callback(black_box(STEP));
        }
      }
    });
    measure(&format!("scheduled {case}"), || {
      for (clock, callback) in clocks.iter_mut().zip(&mut work) {
        let report = clock
          .advance(black_box(elapsed), |interval| {
            callback(interval);
            return Ok::<_, ()>(());
          })
          .unwrap();
        black_box(report);
      }
    });
    let report = clock().advance(elapsed, |_| Ok::<_, ()>(())).unwrap();
    assert_eq!(u128::from(report.completed), ticks);
    assert_eq!(report.dropped, elapsed - STEP * report.completed);
  }
}

/// Audit steady state with no output, fixture construction or solver work.
///
/// # Panics
/// If advancing fails or the scheduler touches the allocator.
fn allocations() {
  let mut clock = clock();
  for elapsed in CASES {
    allocation_audit::OPERATIONS.with(|counter| {
      counter.set(Some(0));
      for _ in 0..10_000 {
        let report = clock
          .advance(black_box(elapsed), |_| Ok::<_, ()>(()))
          .unwrap();
        black_box(report);
      }
      let calls = counter.replace(None).unwrap();
      assert_eq!(calls, 0);
      println!("elapsed={elapsed:?} allocator_calls={calls} advances=10000");
    });
  }
}

/// Run empty dispatch and optional real physics fixtures in this process.
///
/// # Panics
/// If world configuration or a benchmark invariant fails.
fn main() {
  allocations();
  measure("build clock", || {
    black_box(clock());
  });
  for count in [1, 32] {
    compare(
      "empty",
      (0..count)
        .map(|_| {
          |interval| {
            black_box(interval);
          }
        })
        .collect(),
    );

    #[cfg(feature = "physics-2d")]
    for substeps in [1, 4] {
      use lambda::physics::PhysicsWorld2DBuilder;

      let worlds = (0..count)
        .map(|_| {
          let mut world = PhysicsWorld2DBuilder::new()
            .with_timestep_seconds(STEP.as_secs_f32())
            .with_substeps(substeps)
            .build()
            .unwrap();
          return move |_| {
            world.step();
            black_box(&world);
          };
        })
        .collect();
      compare(&format!("world substeps={substeps}"), worlds);
    }
  }
}
