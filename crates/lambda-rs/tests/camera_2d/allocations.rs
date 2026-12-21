//! Measure only calls made by the camera test on its own thread.

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
  hint::black_box,
};

use super::{
  Camera,
  Camera2DBuilder,
  ViewportBuilder,
};

thread_local! {
  /// Disabled outside the measurement, including on other test threads.
  static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Delegates all storage to the system allocator.
struct MeasuringAllocator;

/// The wrapper is confined to this integration test binary.
#[global_allocator]
static ALLOCATOR: MeasuringAllocator = MeasuringAllocator;

// SAFETY: The counter has no destructor, never allocates, and cannot
// unwind. All pointers and layouts pass through unchanged to System.
unsafe impl GlobalAlloc for MeasuringAllocator {
  /// Records a request before delegating to the system allocator.
  ///
  /// # Arguments
  /// - `layout`: Required size and alignment.
  ///
  /// # Returns
  /// The system allocation or a null pointer on failure.
  ///
  /// # Safety
  /// The caller must supply a valid nonzero allocation layout.
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    let _ = ALLOCATIONS.try_with(|counter| {
      if let Some(count) = counter.get() {
        counter.set(Some(count.saturating_add(1)));
      }
    });

    // SAFETY: The caller's allocation contract also applies to System.
    return unsafe { System.alloc(layout) };
  }

  /// Releases a block through its original allocator.
  ///
  /// # Arguments
  /// - `pointer`: Live system allocation.
  /// - `layout`: Original allocation layout.
  ///
  /// # Safety
  /// The caller must own the block and supply its matching layout.
  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    // SAFETY: All allocations from this wrapper originate in System.
    unsafe { System.dealloc(pointer, layout) };
  }
}

/// Verify the counter with a known allocation, then measure construction,
/// all edits, all matrix reads, and 10,000 picks and projections.
#[test]
fn camera_operations_are_allocation_free() {
  let viewport = ViewportBuilder::new().build(800, 600);
  let resized = ViewportBuilder::new()
    .with_coordinates(21, 37)
    .build(801, 601);
  ALLOCATIONS.set(Some(0));
  let control = black_box(Box::new(black_box(1_u32)));
  let observed = ALLOCATIONS.replace(None);
  drop(control);
  assert_eq!(observed, Some(1));

  ALLOCATIONS.set(Some(0));
  let mut camera = Camera2DBuilder::new().build(black_box(&viewport)).unwrap();
  camera.set_position(10.0, 5.0).unwrap();
  camera.set_rotation_in_turns(0.125).unwrap();
  camera.set_zoom(32.5).unwrap();
  camera.set_viewport(black_box(&resized)).unwrap();
  black_box(camera.viewport());
  black_box(camera.view_matrix());
  black_box(camera.projection_matrix());
  black_box(camera.view_projection_matrix());

  for index in 0..10_000 {
    let cursor = black_box([f64::from(index) + 0.5, 128.25]);
    let world = black_box(camera.screen_to_world(cursor).unwrap());
    black_box(camera.world_to_screen(world).unwrap());
  }
  let measured = ALLOCATIONS.replace(None);
  assert_eq!(measured, Some(0));
}
