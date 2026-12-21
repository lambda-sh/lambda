//! Exact requested byte counts, distinct from sampled process memory.

use serde::{
  Deserialize,
  Serialize,
};

/// Outcome of asking an application to report heap activity.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HeapReport {
  /// No requests have reached a profiling allocator.
  MissingAllocator,
  /// A count or a signed byte difference exceeded its representation.
  Overflow,
  /// Activity observed since this recording started.
  Measured(HeapTotals),
}

/// Process-wide operations and requested sizes routed through the wrapper.
#[derive(
  Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize,
)]
pub struct HeapTotals {
  /// Successful requests, including zeroed and replacement allocations.
  pub allocations: u64,
  /// Successful zero-initialized requests.
  pub zeroed_allocations: u64,
  /// Successful replacements, each counted in allocations and frees.
  pub reallocations: u64,
  /// Releases, including the old layout of each replacement.
  pub frees: u64,
  /// Total successful requested storage.
  pub allocated_bytes: u64,
  /// Released storage, including allocations predating this recording.
  pub freed_bytes: u64,
  /// Requested bytes minus released bytes.
  pub net_bytes: i64,
  /// Live requested storage at start, unknown for on-demand accounting.
  pub starting_bytes: Option<u64>,
  /// Opening balance plus measured net bytes, unknown without a baseline.
  pub ending_bytes: Option<u64>,
  /// A gap prevents use of the absolute balance. Older on-demand files
  /// omit this field and have no absolute balances.
  #[serde(default)]
  pub startup_incomplete: bool,
  /// Operations bypassed because observation was unsafe.
  pub skipped: u64,
}

impl HeapTotals {
  /// Reject summaries that miscount replacements or invent a live balance.
  ///
  /// # Returns
  /// True when allocation counts, byte changes and any startup balances
  /// reconcile.
  pub(crate) fn valid(&self) -> bool {
    let net = i128::from(self.allocated_bytes) - i128::from(self.freed_bytes);
    return net == i128::from(self.net_bytes)
      && self.reallocations <= self.frees
      && self
        .zeroed_allocations
        .checked_add(self.reallocations)
        .is_some_and(|requests| requests <= self.allocations)
      && match (self.starting_bytes, self.ending_bytes) {
        (None, None) => true,
        (Some(start), Some(end)) => {
          !self.startup_incomplete
            && self.skipped == 0
            && i128::from(start) + net == i128::from(end)
        }
        _ => false,
      };
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Only complete startup coverage permits a known absolute balance.
  #[test]
  fn validate_startup_balances_and_older_reports() {
    let mut totals = HeapTotals {
      starting_bytes: Some(500_000_000),
      ending_bytes: Some(480_000_000),
      allocated_bytes: 80_000_000,
      freed_bytes: 100_000_000,
      net_bytes: -20_000_000,
      ..HeapTotals::default()
    };
    assert!(totals.valid());
    totals.skipped = 1;
    assert!(!totals.valid());
    totals.skipped = 0;
    totals.startup_incomplete = true;
    assert!(!totals.valid());
    totals.starting_bytes = None;
    totals.ending_bytes = None;
    assert!(totals.valid());
    let mut older = serde_json::to_value(totals).unwrap();
    older.as_object_mut().unwrap().remove("startup_incomplete");
    let decoded: HeapTotals = serde_json::from_value(older).unwrap();
    assert!(decoded.valid() && !decoded.startup_incomplete);
  }

  /// A release from before recording may make the delta negative.
  #[test]
  fn validate_unknown_balance_and_replacements() {
    let mut totals = HeapTotals {
      allocations: 3,
      zeroed_allocations: 1,
      reallocations: 1,
      frees: 4,
      allocated_bytes: 80_000_000,
      freed_bytes: 100_000_000,
      net_bytes: -20_000_000,
      ..HeapTotals::default()
    };
    assert!(totals.valid());
    let encoded = serde_json::to_vec(&HeapReport::Measured(totals)).unwrap();
    assert_eq!(
      serde_json::from_slice::<HeapReport>(&encoded).unwrap(),
      HeapReport::Measured(totals)
    );
    totals.ending_bytes = Some(0);
    assert!(!totals.valid());
    totals.ending_bytes = None;
    totals.allocations = 1;
    assert!(!totals.valid());
    totals.allocations = 3;
    totals.net_bytes = 0;
    assert!(!totals.valid());
  }
}
