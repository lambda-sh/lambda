//! Close pacing at the following start. Separate intentional idle time
//! from delayed work without attributing suspension to the application.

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
  /// Minimum eligible duration that triggers a capture, in nanoseconds.
  pub(super) threshold_ns: u64,
  /// Requested history after a crossing, in nanoseconds.
  pub(super) tail_ns: u64,
}

/// One update held until the following start closes its interval.
struct Update {
  /// Identity assigned when the update began.
  frame: FrameId,
  /// Start time in nanoseconds since the session origin.
  start: u64,
  /// End of measured work, absent until frame callbacks finish.
  end: Option<u64>,
  /// Observed event-loop sleep before the following update.
  wait: Option<Wait>,
}

/// The platform can report a deadline or an earlier event-driven wakeup.
#[derive(Clone, Copy)]
pub(super) struct Wait {
  /// Metric key identifying the reason the event loop woke.
  pub label: &'static str,
  /// Measured idle duration in nanoseconds.
  pub duration: u64,
}

/// Only a complete interval is eligible for pacing statistics or capture.
pub(super) struct Interval {
  /// Initiating update whose interval has just closed.
  pub frame: FrameId,
  /// Raw start-to-start duration in nanoseconds, including idle waits.
  pub duration: u64,
  /// Intentional idle time when a matching wakeup was observed.
  pub wait: Option<Wait>,
  /// Trigger evaluation time relative to the session origin.
  at_ns: u64,
  /// Nanoseconds eligible for comparison with the hitch threshold.
  measured_ns: u64,
  /// How the eligible duration was derived from the available timing data.
  basis: HitchBasis,
}

impl Interval {
  /// Compare once per complete update, using the same values as the trace.
  ///
  /// # Arguments
  /// - `settings` - Threshold and tail configured for automatic capture.
  ///
  /// # Returns
  /// A trigger for a qualifying interval, or `None` below the threshold.
  pub(super) fn hitch(&self, settings: HitchPolicy) -> Option<Hitch> {
    return (self.measured_ns >= settings.threshold_ns).then_some(Hitch {
      frame: self.frame,
      at_ns: self.at_ns,
      interval_ns: self.duration,
      measured_ns: self.measured_ns,
      basis: self.basis,
      threshold_ns: settings.threshold_ns,
      tail_ns: settings.tail_ns,
    });
  }
}

/// Join successive update starts without measuring across suspension.
#[derive(Default)]
pub(super) struct Pacing {
  /// Whether the application is currently suspended.
  suspended: bool,
  /// Most recent update awaiting its closing start boundary.
  previous: Option<Update>,
}

impl Pacing {
  /// Return one interval per pair of starts. An absent start breaks the
  /// chain, just like an incomplete scope or suspension.
  ///
  /// # Arguments
  /// - `frame` - Identity assigned to the update that is starting.
  /// - `start` - Optional start time in session nanoseconds.
  /// - `policy` - Event loop policy used to interpret deliberate waiting.
  ///
  /// # Returns
  /// The preceding complete pacing interval, or `None` across a missing or
  /// suspended boundary.
  pub(super) fn begin(
    &mut self,
    frame: FrameId,
    start: Option<u64>,
    policy: EventLoopPolicy,
  ) -> Option<Interval> {
    let previous = self.previous.take();
    let at_ns = start?;
    if self.suspended {
      return None;
    }

    self.previous = Some(Update {
      frame,
      start: at_ns,
      end: None,
      wait: None,
    });
    let previous = previous?;
    let end = previous.end?;
    if end > at_ns {
      return None;
    }

    let interval_ns = at_ns.checked_sub(previous.start)?;
    let active = end.checked_sub(previous.start)?;
    // A wake stamp outside this update cannot safely describe its wait.
    let wait = previous.wait.filter(|wait| wait.duration <= at_ns - end);

    let (basis, measured_ns) = match (policy, wait) {
      (EventLoopPolicy::Poll, _) => (HitchBasis::Interval, interval_ns),
      (EventLoopPolicy::Wait, Some(wait)) => {
        (HitchBasis::ExcludingWait, interval_ns - wait.duration)
      }
      (EventLoopPolicy::WaitUntil { .. }, Some(wait)) => {
        (HitchBasis::ExcludingWaitUntil, interval_ns - wait.duration)
      }
      (EventLoopPolicy::Wait, None) => (HitchBasis::ActiveWait, active),
      (EventLoopPolicy::WaitUntil { .. }, None) => {
        (HitchBasis::ActiveWaitUntil, active)
      }
    };

    return Some(Interval {
      frame: previous.frame,
      at_ns,
      duration: interval_ns,
      measured_ns,
      basis,
      wait,
    });
  }

  /// Ignore a wake without a preceding active update in this recording.
  ///
  /// # Arguments
  /// - `wait` - Wake reason and timing for the preceding update.
  pub(super) fn wake(&mut self, wait: Wait) {
    if let Some(previous) = &mut self.previous {
      if previous.end.is_some() {
        previous.wait = Some(wait);
      }
    }
  }

  /// Retain the active boundary until the following start closes pacing.
  ///
  /// # Arguments
  /// - `end` - End of active work in session nanoseconds.
  pub(super) fn complete(&mut self, end: u64) {
    if let Some(previous) = &mut self.previous {
      previous.end = Some(end);
    }
  }

  /// Neither the suspended period nor time before the first resumed
  /// update belongs to a complete frame.
  ///
  /// # Arguments
  /// - `suspended` - True to suspend frame accounting, false to restart it on
  ///   resume.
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

  /// Keep all trigger tests on the same decision path as the runtime.
  impl Pacing {
    /// Advance the test clock through the runtime's hitch decision path.
    ///
    /// # Arguments
    /// - `frame` - Identifier of the next update.
    /// - `start` - Optional update start in session nanoseconds.
    /// - `policy` - Wait policy used during the preceding interval.
    /// - `settings` - Threshold and tail applied to the interval.
    ///
    /// # Returns
    /// The preceding frame's trigger if the completed interval qualifies.
    fn trigger(
      &mut self,
      frame: FrameId,
      start: Option<u64>,
      policy: EventLoopPolicy,
      settings: HitchPolicy,
    ) -> Option<Hitch> {
      return self.begin(frame, start, policy)?.hitch(settings);
    }
  }

  /// Waits are linked to the preceding frame. Report the raw 80 ms even
  /// though just 5 ms of that interval is eligible for the trigger.
  #[test]
  fn measured_idle_is_excluded_without_hiding_work_after_wakeup() {
    for policy in [
      EventLoopPolicy::Wait,
      EventLoopPolicy::WaitUntil { target_fps: 12 },
    ] {
      let mut pacing = Pacing::default();
      assert!(pacing
        .begin(FrameId(41), Some(100_000_000), policy)
        .is_none());
      pacing.complete(105_000_000);
      pacing.wake(Wait {
        label: "runtime.wait_ns",
        duration: 75_000_000,
      });
      let interval = pacing
        .begin(FrameId(42), Some(180_000_000), policy)
        .unwrap();
      assert_eq!(interval.frame, FrameId(41));
      assert_eq!(interval.duration, 80_000_000);
      assert_eq!(interval.measured_ns, 5_000_000);
      assert!(interval.hitch(SETTINGS).is_none());
      pacing.complete(185_000_000);
      pacing.wake(Wait {
        label: "runtime.wait_ns",
        duration: 10_000_000,
      });
      let delayed = pacing
        .begin(FrameId(43), Some(260_000_000), policy)
        .unwrap();
      assert_eq!(delayed.hitch(SETTINGS).unwrap().measured_ns, 70_000_000);
    }
  }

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
        .trigger(FrameId(1), Some(0), policy, SETTINGS)
        .is_none());
      pacing.complete(5_000_000);
      assert!(pacing
        .trigger(FrameId(2), Some(80_000_000), policy, SETTINGS)
        .is_none());
      pacing.complete(130_000_000);
      let hitch = pacing
        .trigger(FrameId(3), Some(160_000_000), policy, SETTINGS)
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
    assert!(pacing
      .trigger(FrameId(40), None, policy, SETTINGS)
      .is_none());
    assert!(pacing
      .trigger(FrameId(41), Some(46_920_000_000), policy, SETTINGS)
      .is_none());
    pacing.complete(46_925_000_000);
    let hitch = pacing
      .trigger(FrameId(42), Some(47_000_000_000), policy, SETTINGS)
      .unwrap();
    assert_eq!(hitch.frame, FrameId(41));
    assert_eq!(hitch.measured_ns, 80_000_000);
    assert_eq!(hitch.basis, HitchBasis::Interval);
    assert_eq!(hitch.at_ns, 47_000_000_000);
    assert!(pacing
      .trigger(FrameId(43), Some(50_000_000_000), policy, SETTINGS)
      .is_none());
    pacing.complete(50_001_000_000);
    pacing.suspend(true);
    assert!(pacing
      .trigger(FrameId(44), Some(60_000_000_000), policy, SETTINGS)
      .is_none());
    pacing.complete(60_500_000_000);
    pacing.suspend(false);
    assert!(pacing
      .trigger(FrameId(45), Some(70_000_000_000), policy, SETTINGS)
      .is_none());
  }
}
