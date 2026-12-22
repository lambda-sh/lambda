//! Identical allocator behavior and layouts for the two accounting modes.

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
  ptr,
  sync::atomic::{
    AtomicBool,
    Ordering,
  },
};

use super::INSTALLED;

static REJECT: AtomicBool = AtomicBool::new(false);
thread_local! {
  static NESTED: Cell<bool> = const { Cell::new(false) };
}

/// Test allocator that can force nested requests and allocation failures.
pub(super) struct Controlled;

// SAFETY: System owns all successful allocations. A forced failure leaves
// the caller's original allocation and contents intact.
unsafe impl GlobalAlloc for Controlled {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    if NESTED.try_with(|flag| flag.replace(false)).unwrap_or(false) {
      // SAFETY: The nested request uses the same valid layout. It is
      // released exactly once and never returned to the caller.
      unsafe {
        let nested = INSTALLED.alloc_zeroed(layout);
        if !nested.is_null() {
          INSTALLED.dealloc(nested, layout);
        }
      }
    }
    if REJECT.load(Ordering::Relaxed) && layout.size() == 513 {
      return ptr::null_mut();
    }
    return unsafe { System.alloc(layout) };
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    return unsafe { System.alloc_zeroed(layout) };
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    unsafe { System.dealloc(pointer, layout) };
  }

  unsafe fn realloc(
    &self,
    pointer: *mut u8,
    layout: Layout,
    size: usize,
  ) -> *mut u8 {
    if REJECT.load(Ordering::Relaxed) && size == 513 {
      return ptr::null_mut();
    }
    return unsafe { System.realloc(pointer, layout, size) };
  }
}

/// Hold 20 decimal megabytes across the start of a recording.
pub(super) struct Earlier(*mut u8);

impl Earlier {
  /// Allocate before the measurement window opens.
  ///
  /// # Returns
  /// A guard owning the large allocation made before tracking starts.
  ///
  /// # Panics
  /// If the fixture layout is invalid or the system allocation fails.
  pub(super) fn new() -> Self {
    let layout = Layout::from_size_align(20_000_000, 16).unwrap();
    // SAFETY: The nonzero allocation is released by exercise.
    let earlier = unsafe { INSTALLED.alloc(layout) };
    assert!(!earlier.is_null());
    return Self(earlier);
  }

  /// Allocate 80 MB and release 100 MB, including the earlier allocation.
  pub(super) fn exercise(self) {
    let layout = |bytes| Layout::from_size_align(bytes, 16).unwrap();
    // SAFETY: Each request has a valid layout. The old pointer remains live
    // after failed reallocation and is consumed by successful replacement.
    unsafe {
      let original = INSTALLED.alloc(layout(10_000_000));
      assert!(!original.is_null());
      original.write(0x5a);
      REJECT.store(true, Ordering::Relaxed);
      assert!(INSTALLED.alloc(layout(513)).is_null());
      assert!(INSTALLED
        .realloc(original, layout(10_000_000), 513)
        .is_null());
      REJECT.store(false, Ordering::Relaxed);
      assert_eq!(original.read(), 0x5a);
      let grown = INSTALLED.realloc(original, layout(10_000_000), 40_000_000);
      assert!(!grown.is_null());
      assert_eq!(grown.read(), 0x5a);
      let zeroed = INSTALLED.alloc_zeroed(layout(30_000_000));
      assert!(!zeroed.is_null());
      assert_eq!(zeroed.read(), 0);
      INSTALLED.dealloc(self.0, layout(20_000_000));
      INSTALLED.dealloc(grown, layout(40_000_000));
      INSTALLED.dealloc(zeroed, layout(30_000_000));
    }
  }
}

/// Issue a nested allocation and release through the same wrapper.
pub(super) fn reenter() {
  let layout = Layout::from_size_align(512, 16).unwrap();
  NESTED.set(true);
  // SAFETY: Release the non-null allocation with its original layout.
  unsafe {
    let pointer = INSTALLED.alloc(layout);
    assert!(!pointer.is_null());
    INSTALLED.dealloc(pointer, layout);
  }
}
