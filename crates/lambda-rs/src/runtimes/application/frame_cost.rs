//! Explicit release measurements of the real, headless frame loop.

#[path = "../../../benches/fixed_step/measure.rs"]
mod measure;

use std::hint::black_box;

use measure::{
  measure,
  CASES,
  STEP,
};

use super::*;
use crate::render::{
  command::RenderCommand,
  RenderContext,
};

/// Ordinary and participating components use identical variable updates.
struct Work {
  /// Whether the factory returns an independent clock.
  scheduled: bool,
  /// Optional solver advanced once per delivered tick.
  #[cfg(feature = "physics-2d")]
  world: Option<crate::physics::PhysicsWorld2D>,
}

impl Component<ComponentResult, String> for Work {
  /// Keep variable updates observable even in an optimized build.
  ///
  /// # Arguments
  /// - `elapsed` - Frame duration supplied by the harness.
  ///
  /// # Returns
  /// Success for every frame.
  ///
  /// # Errors
  /// Never fails.
  fn on_update(
    &mut self,
    elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    black_box(elapsed);
    return Ok(ComponentResult::Success);
  }

  /// Opt in according to this instance's role.
  ///
  /// # Returns
  /// A clock for participants and no clock for ordinary entries.
  ///
  /// # Errors
  /// Propagates invalid clock settings.
  fn create_fixed_step_scheduler(
    &self,
  ) -> Result<Option<crate::time::FixedStepScheduler>, String> {
    if !self.scheduled {
      return Ok(None);
    }
    return crate::time::FixedStepSchedulerBuilder::new(STEP)
      .build()
      .map(Some)
      .map_err(|error| error.to_string());
  }

  /// Run the optional solver workload.
  ///
  /// # Arguments
  /// - `interval` - Full tick duration.
  ///
  /// # Returns
  /// Success after one callback.
  ///
  /// # Errors
  /// Never fails.
  fn on_fixed_update(&mut self, interval: Duration) -> Result<(), String> {
    black_box(interval);
    #[cfg(feature = "physics-2d")]
    if let Some(world) = &mut self.world {
      world.step();
      black_box(world);
    }
    return Ok(());
  }

  /// Stand in for a native attachment.
  ///
  /// # Arguments
  /// - `_context` - Unused render state.
  ///
  /// # Returns
  /// Success without resource creation.
  ///
  /// # Errors
  /// Never fails.
  fn on_attach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Stand in for native resource cleanup.
  ///
  /// # Arguments
  /// - `_context` - Unused render state.
  ///
  /// # Returns
  /// Success without resource destruction.
  ///
  /// # Errors
  /// Never fails.
  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Supply an empty draw list.
  ///
  /// # Arguments
  /// - `_context` - Unused render state.
  ///
  /// # Returns
  /// No commands.
  fn on_render(&mut self, _context: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// Components owned by the real dispatch loop.
type Stack = Vec<Box<dyn Component<ComponentResult, String>>>;

/// Assemble one stack outside the timed frames.
///
/// # Arguments
/// - `count` - Number of components.
/// - `participants` - Number of components requesting a clock.
/// - `substeps` - Solver subdivisions, zero for empty callbacks.
///
/// # Returns
/// An uninitialized component stack.
///
/// # Panics
/// If a benchmark world cannot be built.
fn stack(count: usize, participants: usize, substeps: u32) -> Stack {
  #[cfg(not(feature = "physics-2d"))]
  assert_eq!(substeps, 0);
  return (0..count)
    .map(|index| {
      let scheduled = index < participants;
      let component = Work {
        scheduled,
        #[cfg(feature = "physics-2d")]
        world: (scheduled && substeps > 0).then(|| {
          return crate::physics::PhysicsWorld2DBuilder::new()
            .with_timestep_seconds(STEP.as_secs_f32())
            .with_substeps(substeps)
            .build()
            .unwrap();
        }),
      };
      return Box::new(component)
        as Box<dyn Component<ComponentResult, String>>;
    })
    .collect();
}

/// Resolve factories and wrap just the participating entries.
///
/// # Arguments
/// - `entries` - Newly built stack in registration order.
///
/// # Panics
/// If clock setup fails.
fn initialize(entries: &mut Stack) {
  assert!(fixed_step::Lifecycle::default().resume(
    entries,
    || {},
    |_, _| Ok(ComponentResult::Success),
    |error| panic!("{error}")
  ));
}

/// Compare ordinary, mixed and fully participating stacks without a GPU.
#[test]
#[ignore = "explicit release benchmark"]
fn fixed_step_frame_cost() {
  let driver = FrameLoop::new(EventLoopPolicy::Wait);
  for (count, participants) in [(1, 0), (32, 0), (1, 1), (32, 16), (32, 32)] {
    let label = format!("stack={count} participants={participants}");
    let mut setup = stack(count, participants, 0);
    crate::allocation_audit::OPERATIONS.with(|counter| {
      counter.set(Some(0));
      initialize(&mut setup);
      let operations = counter.replace(None).unwrap();
      println!("{label} lifecycle allocator operations={operations}");
    });
    measure(&format!("setup and teardown {label}"), || {
      let mut entries = stack(count, participants, 0);
      initialize(&mut entries);
      black_box(entries);
    });

    for substeps in [0, 1, 4] {
      if substeps > 0 && (participants == 0 || !cfg!(feature = "physics-2d")) {
        continue;
      }
      let mut entries = stack(count, participants, substeps);
      initialize(&mut entries);
      for elapsed in CASES {
        let case = format!("{label} substeps={substeps} elapsed={elapsed:?}");
        measure(&case, || {
          driver.run_frame(
            black_box(&mut entries),
            black_box(&elapsed),
            #[cfg(feature = "profiling-runtime")]
            &crate::profiling::RuntimeFrame::begin(None, EventLoopPolicy::Wait),
            #[cfg(feature = "profiling-render-detail")]
            None,
            |index, _| {
              black_box(index);
            },
            |error| panic!("{error}"),
          );
        });
      }
    }
  }
}
