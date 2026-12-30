//! Public clock use without a runtime, graphics device or physics backend.

use std::time::Duration;

use lambda::time::{
  FixedStepSchedulerBuilder,
  TickRetention,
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
