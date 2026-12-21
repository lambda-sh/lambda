//! Bounded allocation samples and selection settings for a local session.

use std::sync::Arc;

use serde::{
  Deserialize,
  Serialize,
};

/// Maximum number of detailed allocation sites retained per session.
pub const STACK_CAPACITY: usize = 256;

/// Reason a session may have no allocation stack samples.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StackStatus {
  /// A verified walker was available.
  Available,
  /// The global allocator did not report requests through Lambda.
  MissingAllocator,
  /// The current platform lacks a verified walker.
  Unsupported,
}

/// Persisted policy for reproducing selection in request order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StackPolicy {
  /// Select one request per block of this many eligible requests.
  pub every: u64,
  /// Determines the position selected within each block.
  pub seed: u64,
  /// Smallest eligible requested size.
  pub minimum_bytes: u64,
  /// Largest eligible requested size.
  pub maximum_bytes: u64,
  /// Restrict selection to the innermost matching scope if specified.
  pub scope: Option<String>,
  /// Maximum return addresses per sample.
  pub depth: usize,
  /// Maximum selected requests given a capture slot.
  pub capacity: usize,
}

/// A raw local return address and its optional platform description.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StackFrame {
  /// Native return address in this session's process.
  pub address: u64,
  /// Symbol description when the worker resolved it.
  pub symbol: Option<String>,
}

/// A successful stack walk associated with one allocation request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StackSample {
  /// Zero-based index in the filtered request sequence.
  pub ordinal: u64,
  /// Requested size, including the new size on a resize.
  pub bytes: u64,
  /// Whether additional frames extended beyond the selected depth.
  pub truncated: bool,
  /// Native frames starting with the innermost return address.
  pub frames: Vec<StackFrame>,
}

/// Session-wide allocation stack observations. Sample storage is shared
/// across immutable snapshots so polling never copies resolved strings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StackReport {
  /// Allocator and platform capability.
  pub status: StackStatus,
  /// Selection and retention policy.
  pub policy: StackPolicy,
  /// Successful requests passing the callback, size and scope filters.
  pub eligible: u64,
  /// Eligible requests chosen by the sampling rule.
  pub selected: u64,
  /// Successful requests excluded inside real-time audio callbacks.
  pub excluded_audio: u64,
  /// Selected requests on targets without a verified walker.
  pub unsupported: u64,
  /// Attempts that returned no usable stack.
  pub failed: u64,
  /// Selected requests beyond the bounded retention limit.
  pub dropped: u64,
  /// Reentrant operations for which observation was unsafe.
  pub skipped: u64,
  /// Samples with deeper frames than the configured limit.
  pub truncated: u64,
  /// Individual frames with no available symbol name.
  pub missing_symbols: u64,
  /// Retained observations ordered by their capture slot.
  pub samples: Vec<Arc<StackSample>>,
}

impl StackReport {
  /// Reject impossible coverage, unsafe limits and incomplete frame records.
  ///
  /// # Returns
  /// True when policy limits, loss accounting and retained stack frames are
  /// consistent.
  pub(crate) fn valid(&self) -> bool {
    let policy = &self.policy;
    if policy.every == 0
      || policy.minimum_bytes == 0
      || policy.maximum_bytes < policy.minimum_bytes
      || !(1..=32).contains(&policy.depth)
      || !(1..=STACK_CAPACITY).contains(&policy.capacity)
      || policy
        .scope
        .as_ref()
        .is_some_and(|label| label.len() > 256 || label.trim().is_empty())
      || self.samples.len() > policy.capacity
      || self.selected > self.eligible
      || self.selected as u128
        != self.samples.len() as u128
          + u128::from(self.failed)
          + u128::from(self.dropped)
          + u128::from(self.unsupported)
    {
      return false;
    }

    let offset = policy.seed % policy.every;
    let expected = self.eligible / policy.every
      + u64::from(self.eligible % policy.every > offset);
    if self.selected != expected
      || (self.status == StackStatus::Available
        && self.dropped != self.selected.saturating_sub(policy.capacity as u64))
    {
      return false;
    }

    match self.status {
      StackStatus::MissingAllocator
        if self.eligible != 0
          || self.excluded_audio != 0
          || self.skipped != 0 =>
      {
        return false
      }
      StackStatus::Unsupported if self.unsupported != self.selected => {
        return false
      }
      StackStatus::Available if self.unsupported != 0 => return false,
      _ => {}
    }

    let mut truncated = 0;
    let mut missing = 0;
    let mut ordinals = std::collections::HashSet::new();
    for sample in &self.samples {
      if sample.ordinal >= self.eligible
        || sample.ordinal % policy.every != offset
        || !ordinals.insert(sample.ordinal)
        || !(policy.minimum_bytes..=policy.maximum_bytes)
          .contains(&sample.bytes)
        || !(1..=policy.depth).contains(&sample.frames.len())
        || (sample.truncated && sample.frames.len() != policy.depth)
      {
        return false;
      }
      truncated += u64::from(sample.truncated);
      missing += sample
        .frames
        .iter()
        .filter(|frame| frame.symbol.is_none())
        .count() as u64;
    }

    return truncated == self.truncated && missing == self.missing_symbols;
  }

  /// Report unexpected loss independently of intentional sampling.
  ///
  /// # Returns
  /// Number of unexpected losses excluding intentionally unsampled requests.
  #[cfg(feature = "record")]
  pub(crate) fn lost(&self) -> u64 {
    return self
      .failed
      .saturating_add(self.dropped)
      .saturating_add(self.skipped);
  }
}
