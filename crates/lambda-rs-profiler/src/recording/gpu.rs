//! Worker-side handoff for asynchronous durations without a graphics dependency.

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
