//! Worker-side handoff for asynchronous durations without a
//! graphics dependency.

use std::collections::BTreeMap;

pub use crate::event::{
  GpuPass,
  PassResult,
};
use crate::{
  DrawSupport,
  GpuTotals,
};
#[cfg(test)]
use crate::{
  FrameId,
  SessionId,
  ThreadId,
  Timestamp,
};

impl GpuPass {
  /// Missing device results already count as a gap before writing to disk.
  ///
  /// # Returns
  /// True for a failed or missing result. Disabled and unsupported timings do
  /// not count as losses.
  pub(super) fn missing(&self) -> bool {
    return !matches!(
      self.result,
      PassResult::Measured { .. }
        | PassResult::Disabled
        | PassResult::Unsupported
    );
  }

  /// Apply identical measurement and failure rules to a live interval
  /// and to the complete session.
  ///
  /// # Arguments
  /// - `values` - Per-label totals that receive this measurement or its failure
  ///   status.
  pub(super) fn accumulate(&self, values: &mut BTreeMap<String, GpuTotals>) {
    let totals = if let Some(totals) = values.get_mut(&self.label) {
      totals
    } else {
      values.entry(self.label.clone()).or_default()
    };
    if let Some(report) = self.draw_support {
      totals.draw_support = Some(match totals.draw_support {
        Some(previous) if previous != report => DrawSupport::Mixed,
        _ => report,
      });
    }
    if let Some(draw) = self.draw {
      let sample = totals.draws.entry(draw).or_default();
      if let PassResult::Measured { duration_ns } = self.result {
        sample.measured += 1;
        sample.total_ns = sample.total_ns.saturating_add(duration_ns);
      } else {
        sample.missing += 1;
      }
      return;
    }
    totals.exhausted_draws = totals
      .exhausted_draws
      .saturating_add(u64::from(self.exhausted_draws));
    match self.result {
      PassResult::Measured { duration_ns } => {
        totals.measured += 1;
        totals.total_ns = totals.total_ns.saturating_add(duration_ns);
      }
      PassResult::Disabled => totals.disabled += 1,
      PassResult::Unsupported => totals.unsupported += 1,
      PassResult::Exhausted => totals.exhausted += 1,
      PassResult::Invalid => totals.invalid += 1,
      PassResult::Lost => totals.lost += 1,
      PassResult::TimedOut => totals.timed_out += 1,
    }
  }
}

/// Optional source owned by a single recording's background consumer.
pub trait GpuSource: Send {
  /// Drain ready passes without waiting for the device.
  ///
  /// # Arguments
  /// - `expire` - Complete outstanding work as timed out on this last poll.
  /// - `receive` - Accept each terminal result once, in completion order.
  ///
  /// # Returns
  /// True while unresolved submissions remain.
  fn poll(&mut self, expire: bool, receive: &mut dyn FnMut(GpuPass)) -> bool;
}

/// A shared label may appear on several devices. Never replace the first
/// device's capability with the last one or alter valid pass measurements.
#[test]
fn different_draw_capabilities_preserve_pass_totals() {
  let mut values = BTreeMap::new();
  for support in [
    DrawSupport::Available,
    DrawSupport::Unsupported,
    DrawSupport::Available,
  ] {
    let pass = GpuPass {
      session: SessionId(1),
      frame: FrameId(1),
      submission: 1,
      pass: 1,
      label: "shared".into(),
      draw: None,
      exhausted_draws: 0,
      draw_support: Some(support),
      result: PassResult::Measured { duration_ns: 50 },
      thread: ThreadId(1),
      submitted: Timestamp(10),
    };
    pass.accumulate(&mut values);
  }
  let totals = &values["shared"];
  assert_eq!(totals.draw_support, Some(DrawSupport::Mixed));
  assert_eq!(totals.measured, 3);
  assert_eq!(totals.total_ns, 150);
  assert_eq!(totals.unsupported, 0);
}

/// Missing pairs retain their ordinal. Only valid durations enter the draw
/// sum and none of these records change the measured pass duration.
#[test]
fn missing_draws_never_change_pass_totals() {
  let mut values = BTreeMap::new();
  let mut record = GpuPass {
    session: SessionId(1),
    frame: FrameId(1),
    submission: 1,
    pass: 1,
    label: "world".into(),
    draw: None,
    exhausted_draws: 0,
    draw_support: Some(DrawSupport::Available),
    result: PassResult::Measured { duration_ns: 70 },
    thread: ThreadId(1),
    submitted: Timestamp(10),
  };

  record.accumulate(&mut values);
  for ordinal in [0, crate::DRAW_LIMIT + 1] {
    record.draw = Some(ordinal);
    assert!(!record.valid_identity());
  }

  record.draw = Some(1);
  record.result = PassResult::Measured { duration_ns: 0 };
  assert!(!record.valid_identity());

  for result in [
    PassResult::Measured { duration_ns: 12 },
    PassResult::Invalid,
    PassResult::TimedOut,
  ] {
    record.result = result;
    assert!(record.valid_identity());
    record.accumulate(&mut values);
    record.submission += 1;
  }

  let totals = &values["world"];
  assert_eq!((totals.measured, totals.total_ns), (1, 70));
  assert_eq!((totals.invalid, totals.timed_out), (0, 0));

  let sample = &totals.draws[&1];
  assert_eq!(
    (sample.measured, sample.total_ns, sample.missing),
    (1, 12, 2)
  );
}
