//! Worker-side handoff for asynchronous durations without a graphics dependency.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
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
