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

#[cfg(not(any(
  feature = "profiling-allocations",
  feature = "profiling-allocation-stacks",
  feature = "profiling-allocation-scopes",
  feature = "profiling-heap-baseline"
)))]
use super::ManualSession;
#[cfg(feature = "profiling-allocation-scopes")]
pub(super) mod scopes;
#[cfg(feature = "profiling-allocation-stacks")]
pub(super) mod stacks;
#[cfg(feature = "profiling-heap-baseline")]
pub(super) mod startup;
#[cfg(feature = "profiling-heap-baseline")]
pub use startup::StartupHeap;
#[cfg(any(
  feature = "profiling-allocations",
  feature = "profiling-allocation-stacks",
  feature = "profiling-allocation-scopes"
))]
pub(super) mod totals;
#[cfg(any(
  feature = "profiling-allocations",
  feature = "profiling-allocation-stacks",
  feature = "profiling-allocation-scopes",
  feature = "profiling-heap-baseline"
))]
/// One change per successful operation or missed observation.
#[derive(Clone, Copy)]
enum Change {
  /// Successful allocation of the requested byte count.
  Allocate(usize),
  /// Successful allocation of zero-initialized bytes.
  Zeroed(usize),
  /// Successful resize with the old and new requested byte counts.
  Replace(usize, usize),
  /// Release of the specified number of requested bytes.
  Free(usize),
  /// Operation forwarded without accounting because entry was unsafe.
  Skipped,
}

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
  /// Application-selected allocator that services every request.
  inner: Allocator,
  /// Operations that bypassed instrumentation during guarded entry.
  bypassed: AtomicUsize,
  /// Whether to maintain the requested byte balance between recordings.
  #[cfg(feature = "profiling-heap-baseline")]
  startup: bool,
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
      #[cfg(feature = "profiling-heap-baseline")]
      startup: false,
    };
  }

  /// Count requested live bytes starting with the first wrapped operation.
  ///
  /// Install this wrapper once as the application's global allocator. Every
  /// successful operation updates the process balance between sessions too.
  /// This does not enable a recording or collect allocation sites.
  ///
  /// # Returns
  /// The wrapper configured for startup accounting in a static initializer.
  #[cfg(feature = "profiling-heap-baseline")]
  pub const fn with_startup_accounting(mut self) -> Self {
    self.startup = true;
    return self;
  }

  /// Read process-wide requested bytes independently of any recording.
  ///
  /// # Returns
  /// The current balance, including runtime and profiler storage, or the
  /// reason a complete count is unavailable. A skipped request permanently
  /// invalidates startup coverage for this process.
  #[cfg(feature = "profiling-heap-baseline")]
  pub fn startup_heap(&self) -> StartupHeap {
    if !self.startup {
      return StartupHeap::Disabled;
    }
    return match startup::STARTUP.read() {
      StartupHeap::Disabled => StartupHeap::Live(0),
      status => status,
    };
  }

  /// Bypass observation when no probe is active. Count only successful
  /// outer calls and keep all profiling work inside the reentry guard.
  ///
  /// # Arguments
  /// - `operation` - Allocation operation forwarded to the wrapped allocator.
  /// - `change` - When heap instrumentation is compiled, derives the accounting
  ///   change from a successful result.
  ///
  /// # Returns
  /// The wrapped allocator's original result, including any failure.
  #[inline]
  fn forward<ResultValue>(
    &self,
    operation: impl FnOnce(&Allocator) -> ResultValue,
    #[cfg(any(
      feature = "profiling-allocations",
      feature = "profiling-allocation-stacks",
      feature = "profiling-allocation-scopes",
      feature = "profiling-heap-baseline"
    ))]
    change: impl FnOnce(&ResultValue) -> Option<Change>,
  ) -> ResultValue {
    #[cfg(any(
      feature = "profiling-allocations",
      feature = "profiling-allocation-stacks",
      feature = "profiling-allocation-scopes",
      feature = "profiling-heap-baseline"
    ))]
    {
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes"
      ))]
      let ticket = totals::begin();
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes"
      ))]
      let recording = ticket != 0;
      #[cfg(not(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes"
      )))]
      let recording = false;

      #[cfg(feature = "profiling-heap-baseline")]
      let startup = self.startup;
      #[cfg(not(feature = "profiling-heap-baseline"))]
      let startup = false;

      if !recording && !startup {
        return operation(&self.inner);
      }
      return self.guarded(|inner, entered| {
        let result = operation(inner);
        let observed = if entered {
          change(&result)
        } else {
          Some(Change::Skipped)
        };
        if let Some(observed) = observed {
          #[cfg(feature = "profiling-heap-baseline")]
          if startup {
            startup::STARTUP.apply(observed);
          }
          #[cfg(any(
            feature = "profiling-allocations",
            feature = "profiling-allocation-stacks",
            feature = "profiling-allocation-scopes"
          ))]
          if recording {
            totals::finish(ticket, observed);
          }
        }
        return result;
      });
    }

    #[cfg(not(any(
      feature = "profiling-allocations",
      feature = "profiling-allocation-stacks",
      feature = "profiling-allocation-scopes",
      feature = "profiling-heap-baseline"
    )))]
    {
      if !ManualSession::is_reserved() {
        return operation(&self.inner);
      }
      return self.guarded(|inner, _| operation(inner));
    }
  }

  /// Only the outermost call owns the guard. A nested call or unavailable
  /// thread state bypasses observation without changing the allocation.
  ///
  /// # Arguments
  /// - `operation` - Callback receiving the wrapped allocator and whether this
  ///   call may record changes.
  ///
  /// # Returns
  /// The callback result with recursion protection scoped to the call.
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
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes",
        feature = "profiling-heap-baseline"
      ))]
      |pointer| (!pointer.is_null()).then_some(Change::Allocate(layout.size())),
    );
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    // SAFETY: Preserve the allocator's zeroing implementation and layout.
    return self.forward(
      |inner| unsafe { inner.alloc_zeroed(layout) },
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes",
        feature = "profiling-heap-baseline"
      ))]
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
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes",
        feature = "profiling-heap-baseline"
      ))]
      |result| {
        (!result.is_null()).then_some(Change::Replace(layout.size(), size))
      },
    );
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    // SAFETY: The caller provides a live pointer and its original layout.
    self.forward(
      |inner| unsafe { inner.dealloc(pointer, layout) },
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes",
        feature = "profiling-heap-baseline"
      ))]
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
