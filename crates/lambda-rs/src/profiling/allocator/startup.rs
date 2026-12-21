//! Process-wide requested storage observed by the installed wrapper. Unlike
//! session events, this balance includes all threads, since another thread
//! may release storage even after its allocating thread has exited.

use std::sync::atomic::{
  AtomicBool,
  AtomicU64,
  Ordering::{
    Acquire,
    Relaxed,
    Release,
  },
};

use super::Change;

/// Coverage of live requested bytes since the allocator's first operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupHeap {
  /// The application did not request startup accounting.
  Disabled,
  /// A skipped request or arithmetic error invalidated the absolute balance.
  Incomplete,
  /// Bytes currently requested through the wrapper, including runtime storage.
  Live(u64),
}

pub(in crate::profiling) static STARTUP: Balance = Balance::new();

/// All fields are valid before the first application allocation. Once a
/// request is missed, later successful requests cannot repair that gap.
pub(in crate::profiling) struct Balance {
  /// Whether the wrapper has reported a startup operation.
  observed: AtomicBool,
  /// Sticky flag for missed operations or invalid byte arithmetic.
  incomplete: AtomicBool,
  /// Live requested bytes, meaningful only while coverage is complete.
  bytes: AtomicU64,
}

impl Balance {
  /// Initialize the process balance before the first allocator operation.
  ///
  /// # Returns
  /// An unobserved balance with no requested bytes.
  const fn new() -> Self {
    return Self {
      observed: AtomicBool::new(false),
      incomplete: AtomicBool::new(false),
      bytes: AtomicU64::new(0),
    };
  }

  /// Apply the net change with a single atomic arithmetic operation so
  /// readers cannot observe an intermediate release during a replacement.
  ///
  /// # Arguments
  /// - `change` - Observed allocation, release, replacement or skipped
  ///   operation.
  #[inline]
  pub(super) fn apply(&self, change: Change) {
    let (old, new) = match change {
      Change::Allocate(size) | Change::Zeroed(size) => (0, size),
      Change::Free(size) => (size, 0),
      Change::Replace(old, new) => (old, new),
      Change::Skipped => {
        self.incomplete.store(true, Release);
        return;
      }
    };
    let invalid = if new >= old {
      let increase = (new - old) as u64;
      self.bytes.fetch_add(increase, Relaxed) > u64::MAX - increase
    } else {
      let decrease = (old - new) as u64;
      self.bytes.fetch_sub(decrease, Relaxed) < decrease
    };
    if invalid {
      self.incomplete.store(true, Release);
    }
    if !self.observed.load(Relaxed) {
      self.observed.store(true, Release);
    }
  }

  /// Read an atomic process balance without allocating or waiting.
  ///
  /// # Returns
  /// The live requested byte count or a status indicating disabled or
  /// incomplete startup tracking.
  pub(in crate::profiling) fn read(&self) -> StartupHeap {
    let observed = self.observed.load(Acquire);
    let bytes = self.bytes.load(Relaxed);
    if self.incomplete.load(Acquire) {
      return StartupHeap::Incomplete;
    }
    if !observed {
      return StartupHeap::Disabled;
    }
    return StartupHeap::Live(bytes);
  }
}

#[cfg(any(
  feature = "profiling-allocations",
  feature = "profiling-allocation-stacks",
  feature = "profiling-allocation-scopes"
))]
impl StartupHeap {
  /// Freeze the pre-setup balance for one session. Apply only measured
  /// changes to it, excluding recorder setup, background work and shutdown.
  ///
  /// # Arguments
  /// - `totals` - Session totals to augment with the opening balance and
  ///   derived ending balance when known.
  pub(super) fn include(self, totals: &mut lambda_profiler::HeapTotals) {
    match self {
      Self::Disabled => return,
      Self::Live(start) if totals.skipped == 0 => {
        if let Some(end) = start.checked_add_signed(totals.net_bytes) {
          totals.starting_bytes = Some(start);
          totals.ending_bytes = Some(end);
          return;
        }
      }
      _ => {}
    }
    totals.startup_incomplete = true;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Losing an operation before the first success must remain visible.
  #[test]
  fn missing_and_invalid_requests_permanently_invalidate_the_balance() {
    for change in [Change::Skipped, Change::Free(1)] {
      let balance = Balance::new();
      assert_eq!(balance.read(), StartupHeap::Disabled);
      balance.apply(change);
      balance.apply(Change::Allocate(2));
      assert_eq!(balance.read(), StartupHeap::Incomplete);
    }
    let balance = Balance::new();
    balance.bytes.store(u64::MAX, Relaxed);
    balance.apply(Change::Allocate(1));
    assert_eq!(balance.read(), StartupHeap::Incomplete);
  }

  /// Shrinking a block on another thread subtracts only the difference.
  #[test]
  fn count_shared_requests_and_cross_thread_releases() {
    let balance = Balance::new();
    balance.apply(Change::Zeroed(2048));
    std::thread::scope(|threads| {
      threads.spawn(|| {
        balance.apply(Change::Replace(2048, 512));
        assert_eq!(balance.read(), StartupHeap::Live(512));
        balance.apply(Change::Free(512));
      });
    });
    assert_eq!(balance.read(), StartupHeap::Live(0));
  }

  /// A gap or impossible balance invalidates the endpoints without
  /// discarding the captured change or reporting a false zero.
  #[cfg(any(
    feature = "profiling-allocations",
    feature = "profiling-allocation-stacks",
    feature = "profiling-allocation-scopes"
  ))]
  #[test]
  fn session_change_must_be_complete_and_representable() {
    for (start, net_bytes, skipped) in [(5, -6, 0), (u64::MAX, 1, 0), (5, 0, 1)]
    {
      let mut totals = lambda_profiler::HeapTotals {
        net_bytes,
        skipped,
        ..Default::default()
      };
      StartupHeap::Live(start).include(&mut totals);
      assert!(totals.startup_incomplete);
      assert_eq!((totals.starting_bytes, totals.ending_bytes), (None, None));
      assert_eq!(totals.net_bytes, net_bytes);
    }
  }
}
