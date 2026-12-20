//! Worker-side handoff for asynchronous durations without a graphics dependency.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
  DrawSupport,
  FrameId,
  GpuTotals,
  SessionId,
  ThreadId,
  Timestamp,
};

/// Outcome of a single submitted render pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PassResult {
  /// A verified difference on the device clock.
  Measured {
    /// Elapsed nanoseconds without an implied host start time.
    duration_ns: u64,
  },
  /// The device was created without a timestamp request.
  Disabled,
  /// The adapter cannot write timestamps.
  Unsupported,
  /// The pool had no free query pair.
  Exhausted,
  /// The period or timestamp difference was invalid.
  Invalid,
  /// The device failed to return the pair.
  Lost,
  /// The session's bounded final drain expired.
  TimedOut,
}

/// Original work identity and its terminal measurement.
#[derive(Clone, Debug, Serialize)]
pub struct GpuPass {
  /// Recording that submitted the work.
  pub session: SessionId,
  /// Frame that initiated the submission.
  pub frame: FrameId,
  /// One-based submission within this recording.
  pub submission: u64,
  /// One-based pass index within the submission.
  pub pass: usize,
  /// Owned display name resolved on the worker.
  pub label: String,
  /// Original device capability when the session requested GPU detail.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub draw_support: Option<DrawSupport>,
  /// Terminal status and duration when available.
  #[serde(flatten)]
  pub result: PassResult,
  /// Host thread for reporting losses.
  #[serde(skip)]
  pub thread: ThreadId,
  /// Host submission time for loss accounting only.
  #[serde(skip)]
  pub submitted: Timestamp,
}

impl GpuPass {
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
