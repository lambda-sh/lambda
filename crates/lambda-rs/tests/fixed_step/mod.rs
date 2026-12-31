//! Public clock use without a runtime, graphics device or physics backend.

use std::time::Duration;

use lambda::{
  component::Component,
  render::{
    command::RenderCommand,
    RenderContext,
  },
  time::{
    FixedStepSchedulerBuilder,
    TickRetention,
  },
};

/// Verify the stall table and two ordered operations on each executed tick.
#[test]
fn headless_operations_share_one_budget() {
  let interval = Duration::from_millis(20);
  for (policy, kept, dropped, count, remaining) in [
    (TickRetention::Discard, 0, 120, 1, 0),
    (TickRetention::KeepUpTo(2), 40, 80, 3, 0),
    (TickRetention::KeepAll, 120, 0, 4, 60),
  ] {
    let mut clock = FixedStepSchedulerBuilder::new(interval)
      .with_retention(policy)
      .build()
      .unwrap();
    let mut state = 0;
    let mut observations = Vec::new();
    let mut tick = |duration| {
      assert_eq!(duration, interval);
      state += 1;
      observations.push(state);
      return Ok::<_, ()>(());
    };

    let first = clock
      .advance(Duration::from_millis(205), &mut tick)
      .unwrap();
    assert_eq!(first.completed, 4);
    assert_eq!(first.retained, Duration::from_millis(kept));
    assert_eq!(first.dropped, Duration::from_millis(dropped));
    assert_eq!(first.remainder, Duration::from_millis(5));

    let second = clock.advance(interval, tick).unwrap();
    assert_eq!(second.completed, count);
    assert_eq!(second.retained, Duration::from_millis(remaining));
    assert_eq!(second.remainder, first.remainder);
    assert_eq!(observations, (1..=4 + count).collect::<Vec<_>>());
  }
}

/// A non-default result that only satisfies the original debug bound.
#[derive(Debug)]
struct Outcome;

/// A pre-scheduling implementation that inherits all three defaults.
struct Legacy;

impl Component<Outcome, String> for Legacy {
  /// Accept the elapsed frame duration without requesting a clock.
  ///
  /// # Arguments
  /// - `_elapsed` - Duration since the last update.
  ///
  /// # Returns
  /// A successful frame result.
  ///
  /// # Errors
  /// Never fails.
  fn on_update(&mut self, _elapsed: &Duration) -> Result<Outcome, String> {
    return Ok(Outcome);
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
  ) -> Result<Outcome, String> {
    return Ok(Outcome);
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
  ) -> Result<Outcome, String> {
    return Ok(Outcome);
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

/// The original trait object accepts a non-default result and opts out.
#[test]
fn legacy_components_inherit_inert_hooks() {
  let component: &mut dyn Component<Outcome, String> = &mut Legacy;
  assert!(component.create_fixed_step_scheduler().unwrap().is_none());
  component.on_update(&Duration::ZERO).unwrap();
  component
    .on_fixed_update(Duration::from_millis(20))
    .unwrap();
  component.on_fixed_step_report(lambda::time::FixedStepReport::default());
}
