//! Drive the same component callbacks as the runtime without a window.

use std::time::Duration;

use lambda::{
  component::Component,
  runtimes::application::ComponentResult,
  time::{
    FixedStepReport,
    FixedStepScheduler,
  },
};

/// Advance one frame with the component's persistent clock.
///
/// # Arguments
/// - `demo` - Participating component under test.
/// - `clock` - Clock obtained from this component's factory.
/// - `elapsed` - Full elapsed time for the frame.
///
/// # Returns
/// The accounting delivered to the component after its final tick.
///
/// # Panics
/// If a frame update or fixed callback fails.
pub fn frame(
  demo: &mut impl Component<ComponentResult, String>,
  clock: &mut FixedStepScheduler,
  elapsed: Duration,
) -> FixedStepReport {
  demo.on_update(&elapsed).unwrap();
  let report = clock
    .advance(elapsed, |interval| demo.on_fixed_update(interval))
    .unwrap();
  demo.on_fixed_step_report(report);
  return report;
}
