//! Count allocator calls on the measuring thread of the library test binary.

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
};

thread_local! {
  /// Operation count, disabled outside an explicit measurement window.
  pub(crate) static OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Forwards requests unchanged and counts calls without allocating.
struct Audit;

#[global_allocator]
static ALLOCATOR: Audit = Audit;

/// Records a call only while this thread has an active counter.
fn count() {
  let _ = OPERATIONS.try_with(|counter| {
    if let Some(current) = counter.get() {
      counter.set(Some(current.saturating_add(1)));
    }
  });
}

// SAFETY: The counter cannot allocate or unwind. Requests pass unchanged
// to the system allocator, including the default reallocation path.
unsafe impl GlobalAlloc for Audit {
  /// Counts an allocation request.
  ///
  /// # Arguments
  /// - `layout` - Requested size and alignment.
  ///
  /// # Returns
  /// The allocated block or null on failure.
  ///
  /// # Safety
  /// The caller must supply a valid nonzero layout.
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    count();
    // SAFETY: The caller supplied a valid layout.
    return unsafe { System.alloc(layout) };
  }

  /// Counts a release through the original allocator.
  ///
  /// # Arguments
  /// - `pointer` - Live system allocation.
  /// - `layout` - Original size and alignment.
  ///
  /// # Safety
  /// The caller must own the block with this exact layout.
  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    count();
    // SAFETY: The caller provided the original allocation and layout.
    unsafe { System.dealloc(pointer, layout) };
  }
}
