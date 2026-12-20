//! Decide hitch eligibility from complete frame boundaries. Intentional
//! sleep is unknown for event-driven policies, so use measured work there.

use lambda_platform::winit::EventLoopPolicy;
use lambda_profiler::{
  recording::{
    Hitch,
    HitchBasis,
  },
  FrameId,
};

/// Durations validated once by the builder before the first frame.
#[derive(Clone, Copy)]
pub(in crate::profiling) struct HitchPolicy {
  pub(super) threshold_ns: u64,
  pub(super) tail_ns: u64,
}

struct Update {
  frame: FrameId,
  start: u64,
  end: Option<u64>,
}

#[derive(Default)]
pub(super) struct Pacing {
  suspended: bool,
  previous: Option<Update>,
}

impl Pacing {
  /// Return at most one reason per update. An absent start breaks the
  /// chain, just like an incomplete scope or suspension.
  pub(super) fn begin(
    &mut self,
    frame: FrameId,
    start: Option<u64>,
    policy: EventLoopPolicy,
    settings: HitchPolicy,
  ) -> Option<Hitch> {
    let previous = self.previous.take();
    let at_ns = start?;
    if self.suspended {
      return None;
    }
    self.previous = Some(Update {
      frame,
      start: at_ns,
      end: None,
    });
    let previous = previous?;
    let end = previous.end?;
    if end > at_ns {
      return None;
    }
    let interval_ns = at_ns.checked_sub(previous.start)?;
    let active = end.checked_sub(previous.start)?;
    let (basis, measured_ns) = match policy {
      EventLoopPolicy::Poll => (HitchBasis::Interval, interval_ns),
      EventLoopPolicy::Wait => (HitchBasis::ActiveWait, active),
      EventLoopPolicy::WaitUntil { .. } => {
        (HitchBasis::ActiveWaitUntil, active)
      }
    };
    return (measured_ns >= settings.threshold_ns).then_some(Hitch {
      frame: previous.frame,
      at_ns,
      interval_ns,
      measured_ns,
      basis,
      threshold_ns: settings.threshold_ns,
      tail_ns: settings.tail_ns,
    });
  }

  /// Retain the active boundary until the following start closes pacing.
  pub(super) fn complete(&mut self, end: u64) {
    if let Some(previous) = &mut self.previous {
      previous.end = Some(end);
    }
  }

  /// Neither the suspended period nor time before the first resumed
  /// update belongs to a complete frame.
  pub(super) fn suspend(&mut self, suspended: bool) {
    self.previous = None;
    self.suspended = suspended;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const SETTINGS: HitchPolicy = HitchPolicy {
    threshold_ns: 50_000_000,
    tail_ns: 2_000_000_000,
  };

  /// A single delayed wakeup can mean 80 ms of pacing but only 5 ms of work.
  #[test]
  fn intentional_sleep_never_arms_a_capture_but_work_at_threshold_does() {
    for (policy, basis) in [
      (EventLoopPolicy::Wait, HitchBasis::ActiveWait),
      (
        EventLoopPolicy::WaitUntil { target_fps: 12 },
        HitchBasis::ActiveWaitUntil,
      ),
    ] {
      let mut pacing = Pacing::default();
      assert!(pacing
        .begin(FrameId(1), Some(0), policy, SETTINGS)
        .is_none());
      pacing.complete(5_000_000);
      assert!(pacing
        .begin(FrameId(2), Some(80_000_000), policy, SETTINGS)
        .is_none());
      pacing.complete(130_000_000);
      let hitch = pacing
        .begin(FrameId(3), Some(160_000_000), policy, SETTINGS)
        .unwrap();
      assert_eq!(hitch.frame, FrameId(2));
      assert_eq!(hitch.interval_ns, 80_000_000);
      assert_eq!(hitch.measured_ns, 50_000_000);
      assert_eq!(hitch.basis, basis);
    }
  }

  /// Poll uses both starts, rejecting missing endpoints and suspension.
  #[test]
  fn complete_poll_interval_belongs_to_the_preceding_update() {
    let mut pacing = Pacing::default();
    let policy = EventLoopPolicy::Poll;
    assert!(pacing.begin(FrameId(40), None, policy, SETTINGS).is_none());
    assert!(pacing
      .begin(FrameId(41), Some(46_920_000_000), policy, SETTINGS)
      .is_none());
    pacing.complete(46_925_000_000);
    let hitch = pacing
      .begin(FrameId(42), Some(47_000_000_000), policy, SETTINGS)
      .unwrap();
    assert_eq!(hitch.frame, FrameId(41));
    assert_eq!(hitch.measured_ns, 80_000_000);
    assert_eq!(hitch.basis, HitchBasis::Interval);
    assert_eq!(hitch.at_ns, 47_000_000_000);
    assert!(pacing
      .begin(FrameId(43), Some(50_000_000_000), policy, SETTINGS)
      .is_none());
    pacing.complete(50_001_000_000);
    pacing.suspend(true);
    assert!(pacing
      .begin(FrameId(44), Some(60_000_000_000), policy, SETTINGS)
      .is_none());
    pacing.complete(60_500_000_000);
    pacing.suspend(false);
    assert!(pacing
      .begin(FrameId(45), Some(70_000_000_000), policy, SETTINGS)
      .is_none());
  }
}
