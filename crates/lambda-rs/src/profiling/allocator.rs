//! Transparent forwarding for applications that opt into heap profiling.

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
  },
  cell::Cell,
  sync::atomic::{
    AtomicUsize,
    Ordering,
  },
};

#[cfg(not(feature = "profiling-allocations"))]
use super::ManualSession;
#[cfg(feature = "profiling-allocations")]
pub(super) mod totals;
#[cfg(feature = "profiling-allocations")]
use totals::Change;

thread_local! {
  // Constant initialization and no destructor keep this available during
  // startup and thread teardown without allocating a profiler registration.
  static ENTERED: Cell<bool> = const { Cell::new(false) };
}

/// Wrap an application-selected global allocator for optional heap probes.
///
/// Enabling `profiling-allocator` makes this type available. The application
/// owns installation. Forwarding alone does not enable heap measurements.
///
/// ```
/// use std::alloc::System;
/// use lambda::profiling::ProfilingAllocator;
///
/// #[global_allocator]
/// static ALLOCATOR: ProfilingAllocator<System> =
///   ProfilingAllocator::new(System);
/// ```
pub struct ProfilingAllocator<Allocator> {
  inner: Allocator,
  bypassed: AtomicUsize,
}

impl<Allocator> ProfilingAllocator<Allocator> {
  /// Prepare a wrapper suitable for a static initializer.
  ///
  /// # Arguments
  /// - `inner` - The allocator that services every request.
  ///
  /// # Returns
  /// An uninstalled wrapper with fixed storage and no active recording.
  pub const fn new(inner: Allocator) -> Self {
    return Self {
      inner,
      bypassed: AtomicUsize::new(0),
    };
  }

  /// Bypass observation while idle. Compute a change only on successful
  /// outer calls and keep all profiling work inside the reentry guard.
  #[inline]
  fn forward<ResultValue>(
    &self,
    operation: impl FnOnce(&Allocator) -> ResultValue,
    #[cfg(feature = "profiling-allocations")] change: impl FnOnce(
      &ResultValue,
    )
      -> Option<Change>,
  ) -> ResultValue {
    #[cfg(feature = "profiling-allocations")]
    {
      let ticket = totals::begin();
      if ticket == 0 {
        return operation(&self.inner);
      }
      return self.guarded(|inner, entered| {
        let result = operation(inner);
        if !entered {
          totals::finish(ticket, Change::Skipped);
        } else if let Some(change) = change(&result) {
          totals::finish(ticket, change);
        }
        return result;
      });
    }
    #[cfg(not(feature = "profiling-allocations"))]
    {
      if !ManualSession::is_reserved() {
        return operation(&self.inner);
      }
      return self.guarded(|inner, _| operation(inner));
    }
  }

  /// Only the outermost call owns the guard. A nested call or unavailable
  /// thread state bypasses observation without changing the allocation.
  #[inline]
  fn guarded<ResultValue>(
    &self,
    operation: impl FnOnce(&Allocator, bool) -> ResultValue,
  ) -> ResultValue {
    let entered = ENTERED
      .try_with(|flag| !flag.replace(true))
      .unwrap_or(false);
    if !entered {
      self.bypassed.fetch_add(1, Ordering::Relaxed);
      return operation(&self.inner, false);
    }

    // GlobalAlloc forbids unwinding. Release only our own entry after the
    // wrapped allocator returns, including when it returns a null pointer.
    let result = operation(&self.inner, true);
    let _ = ENTERED.try_with(|flag| flag.set(false));
    return result;
  }
}

// SAFETY: Forward each operation once to the same allocator, preserving
// pointers, sizes, alignment, failure and ownership. No profiler code in
// this path allocates, waits for another thread, logs or panics.
unsafe impl<Allocator: GlobalAlloc> GlobalAlloc
  for ProfilingAllocator<Allocator>
{
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    // SAFETY: The caller supplies the original nonzero layout.
    return self.forward(
      |inner| unsafe { inner.alloc(layout) },
      #[cfg(feature = "profiling-allocations")]
      |pointer| (!pointer.is_null()).then_some(Change::Allocate(layout.size())),
    );
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    // SAFETY: Preserve the allocator's zeroing implementation and layout.
    return self.forward(
      |inner| unsafe { inner.alloc_zeroed(layout) },
      #[cfg(feature = "profiling-allocations")]
      |pointer| (!pointer.is_null()).then_some(Change::Zeroed(layout.size())),
    );
  }

  unsafe fn realloc(
    &self,
    pointer: *mut u8,
    layout: Layout,
    size: usize,
  ) -> *mut u8 {
    // SAFETY: The caller owns this live allocation from the same allocator.
    // A null return leaves the original storage untouched.
    return self.forward(
      |inner| unsafe { inner.realloc(pointer, layout, size) },
      #[cfg(feature = "profiling-allocations")]
      |result| {
        (!result.is_null()).then_some(Change::Replace(layout.size(), size))
      },
    );
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    // SAFETY: The caller provides a live pointer and its original layout.
    self.forward(
      |inner| unsafe { inner.dealloc(pointer, layout) },
      #[cfg(feature = "profiling-allocations")]
      |_| Some(Change::Free(layout.size())),
    );
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A nested operation must leave the outer guard set until it returns.
  #[test]
  fn only_outer_operations_can_observe_requests() {
    let allocator = ProfilingAllocator::new(());
    allocator.guarded(|_, _| {
      allocator.guarded(|_, _| assert!(ENTERED.get()));
      assert!(ENTERED.get());
      allocator.guarded(|_, _| assert!(ENTERED.get()));
    });
    assert!(!ENTERED.get());
    allocator.guarded(|_, _| assert!(ENTERED.get()));
    assert_eq!(allocator.bypassed.load(Ordering::Relaxed), 2);
  }
}
