//! Exercise page lifetimes through the same arena operations as UiContext.

use std::{
  cell::Cell,
  panic::{
    catch_unwind,
    AssertUnwindSafe,
  },
  ptr,
  rc::Rc,
};

use super::*;
use crate::ui::{
  arena::Arena,
  Column,
  Constraints,
  Extent,
  Invalidation,
  Rect,
  UiContext,
  UiDrawList,
  UiRenderContext,
  Widget,
  WidgetHandle,
  WidgetId,
};

thread_local! {
  /// Independent destructor count for each test thread.
  static DROPS: Cell<usize> = const { Cell::new(0) };
}

/// Gives any payload the widget contract without changing its layout.
#[repr(transparent)]
struct Probe<T>(
  /// Bytes or resources owned by this widget until destruction.
  T,
);

impl<T> Drop for Probe<T> {
  /// Counts explicit removals and destruction with the enclosing arena.
  fn drop(&mut self) {
    DROPS.set(DROPS.get() + 1);
  }
}

impl<T: 'static> Widget for Probe<T> {
  /// Reports the placeholder bounds for this storage-only widget.
  ///
  /// # Returns
  /// An empty rectangle at the origin.
  fn bounds(&self) -> Rect {
    return Rect::default();
  }

  /// Leaves the payload unchanged.
  ///
  /// # Arguments
  /// - `_bounds` - Unused layout rectangle.
  fn set_bounds(&mut self, _bounds: Rect) {}

  /// Supplies an empty measurement.
  ///
  /// # Arguments
  /// - `_constraints` - Unused layout limits.
  ///
  /// # Returns
  /// Zero extent on both axes.
  fn measure(&self, _constraints: Constraints) -> Extent {
    return Extent::default();
  }

  /// Finishes an empty draw list.
  ///
  /// # Arguments
  /// - `context` - Current recording callback.
  ///
  /// # Returns
  /// A group with no commands.
  fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList {
    return context.draw_list().finish();
  }
}

/// Reads a widget's address without keeping a reference across mutations.
///
/// # Arguments
/// - `arena` - Owner of the live handle.
/// - `handle` - Widget to inspect through the checked edit path.
///
/// # Returns
/// The widget's current data address, for comparison only.
///
/// # Panics
/// Fails if a live typed handle cannot be resolved.
fn address<T: Widget>(arena: &mut Arena, handle: WidgetHandle<T>) -> usize {
  let mut address = 0;
  arena
    .update_widget(handle, |widget| {
      address = ptr::from_mut(widget).addr();
      return Invalidation::Paint;
    })
    .unwrap();

  return address;
}

/// Growing one class doubles page sizes up to the cap without moving widgets.
/// Draining all but the first full page must allow the next page to shrink.
/// An independent class must retain its original capacity throughout.
///
/// # Panics
/// Fails on incorrect growth, a moved widget or leaked backing allocations.
#[test]
fn growth_tracks_capacity_still_in_use_per_class() {
  let mut arena = Arena::new().unwrap();
  let first = arena.insert(Probe([17_u8; 513]));
  let original = address(&mut arena, first);
  let handles: Vec<_> = (1..191)
    .map(|_| arena.insert(Probe([22_u8; 513])))
    .collect();

  let sizes: Vec<_> = arena
    .pages
    .descriptors
    .iter()
    .flatten()
    .map(|page| page.allocation.size() / 1024)
    .collect();
  assert_eq!(sizes, [1, 2, 4, 8, 16, 32, 64, 64]);
  assert_eq!(arena.pages.classes.rounded[5].reserved, 191 * 1024);
  assert_eq!(address(&mut arena, first), original);

  let small = arena.insert(Probe([5_u8; 20]));
  for handle in handles {
    arena.remove(handle.id()).unwrap();
  }
  assert_eq!(arena.pages.classes.rounded[5].reserved, 1024);

  let next = arena.insert(Probe([3_u8; 513]));
  assert_eq!(arena.pages.classes.rounded[5].reserved, 3 * 1024);
  arena.remove(first.id()).unwrap();
  arena.remove(next.id()).unwrap();
  assert_eq!(arena.pages.classes.rounded[5].reserved, 0);
  assert_eq!(arena.pages.classes.rounded[0].reserved, 1024);

  arena.remove(small.id()).unwrap();
  assert!(arena.pages.descriptors.iter().all(Option::is_none));
}

/// Reclaim a page in the middle of the nonfull list, then fill its descriptor
/// with another class. The page swapped into its position must still unlink
/// correctly. A survivor must remain accessible at its original address.
///
/// # Panics
/// Fails on a stale page index, a moved widget or incorrect capacity.
#[test]
fn reclaiming_a_middle_page_repairs_the_availability_list() {
  let mut arena = Arena::new().unwrap();
  let handles: Vec<_> = (0_u8..14)
    .map(|value| arena.insert(Probe([value; 512])))
    .collect();
  let original = address(&mut arena, handles[1]);

  // Capacities are 2, 4 and 8 cells. Open one hole in each before
  // draining the second page and then the third.
  for index in [0, 2, 6, 3, 4, 5] {
    arena.remove(handles[index].id()).unwrap();
  }

  let other = arena.insert(Probe([7_u8; 1025]));
  assert_eq!(arena.pages.descriptors.len(), 3);
  for handle in &handles[7..] {
    arena.remove(handle.id()).unwrap();
  }

  assert_eq!(arena.pages.classes.rounded[4].available, [0]);
  assert_eq!(address(&mut arena, handles[1]), original);
  arena.remove(handles[1].id()).unwrap();
  arena.remove(other.id()).unwrap();
  assert_eq!(arena.pages.unused.len(), 3);
}

/// Different types can share a rounded cell without sharing an identity.
/// A 63-byte replacement should reuse a 33-byte widget's hole even though
/// the page has unused space at the end.
///
/// # Panics
/// Fails on an incorrect class boundary, stale edit or overwritten neighbor.
#[test]
fn compatible_layouts_reuse_cells_across_types() {
  for bytes in 1..=1024 {
    let cell = cell_layout(Layout::from_size_align(bytes, 1).unwrap());
    assert_eq!(cell.size(), bytes.next_power_of_two().max(32));
    assert_eq!(cell.align(), cell.size());
  }

  let mut arena = Arena::new().unwrap();
  let old = arena.insert(Probe([1_u8; 33]));
  let neighbor = arena.insert(Probe([2_u8; 55]));
  let original = address(&mut arena, old);
  arena.remove(old.id()).unwrap();

  let replacement = arena.insert(Probe([3_u8; 63]));
  assert_eq!(address(&mut arena, replacement), original);
  assert!(arena.update_widget(old, |_| panic!("stale edit")).is_err());
  arena
    .update_widget(neighbor, |widget| {
      assert_eq!(widget.0, [2; 55]);
      return Invalidation::Paint;
    })
    .unwrap();
}

/// Preserve the entire chain of holes near the end of a 64 KiB page.
/// With a 1,025-byte stride, the penultimate cell starts at an odd address
/// and has to store the offset of the last cell without aligned access.
///
/// # Panics
/// Fails if a free link is truncated or either cell fails to return in order.
#[test]
fn odd_strides_reuse_high_offsets_without_alignment_assumptions() {
  let mut arena = Arena::new().unwrap();
  // The first five pages hold 1, 3, 7, 15 and 31 widgets. The next holds 63.
  let handles: Vec<_> = (0..120)
    .map(|_| arena.insert(Probe([7_u8; 1025])))
    .collect();

  let last = address(&mut arena, handles[119]);
  let previous = address(&mut arena, handles[118]);
  assert_eq!(last - previous, 1025);
  assert_eq!(previous % 2, 1);

  arena.remove(handles[119].id()).unwrap();
  arena.remove(handles[118].id()).unwrap();
  for expected in [previous, last] {
    let replacement = arena.insert(Probe([8_u8; 1025]));
    assert_eq!(address(&mut arena, replacement), expected);
  }
}

/// A payload with stricter alignment than the largest rounded cell.
#[repr(align(2048))]
struct Aligned {
  /// Sentinel checked through a typed borrow.
  value: u8,
}

/// Zero-sized values need no page. Larger values keep exact alignment,
/// including when the size matches another class with weaker alignment.
/// Even a widget larger than the growth cap must fit in one allocation.
///
/// # Panics
/// Fails on misalignment, incorrect allocation size or missed destruction.
#[test]
fn exceptional_layouts_preserve_alignment_and_drop_exactly_once() {
  DROPS.set(0);
  let mut arena = Arena::new().unwrap();
  let empty = arena.insert(Probe(()));
  assert!(arena.pages.descriptors.is_empty());
  assert_ne!(address(&mut arena, empty), 0);
  arena.remove(empty.id()).unwrap();
  assert_eq!(DROPS.get(), 1);

  let aligned = arena.insert(Probe(Aligned { value: 42 }));
  arena.insert(Probe([9_u8; 2048]));
  assert_eq!(address(&mut arena, aligned) % 2048, 0);
  assert_eq!(arena.pages.classes.exact.len(), 2);
  arena
    .update_widget(aligned, |widget| {
      assert_eq!(widget.0.value, 42);
      return Invalidation::Paint;
    })
    .unwrap();

  let large = arena.insert(Probe([8_u8; 65537]));
  let layout = Layout::new::<[u8; 65537]>();
  assert_eq!(arena.pages.classes.exact[&layout].reserved, 65537);
  arena.remove(large.id()).unwrap();
  assert_eq!(arena.pages.classes.exact[&layout].reserved, 0);

  let resource = Rc::new(String::from("Volume"));
  arena.insert(Probe(Rc::clone(&resource)));
  assert_eq!(Rc::strong_count(&resource), 2);

  drop(arena);
  assert_eq!(Rc::strong_count(&resource), 1);
  assert_eq!(DROPS.get(), 5);
}

/// A user resource whose destructor unwinds during widget removal.
struct FailingResource;

impl Drop for FailingResource {
  /// Simulates an application failure during cleanup.
  ///
  /// # Panics
  /// Always panics to exercise cleanup during unwinding.
  fn drop(&mut self) {
    panic!("resource cleanup failed");
  }
}

/// Expire the handle and vacate the root even if user cleanup unwinds.
/// A new widget must be able to reuse the context safely.
///
/// # Panics
/// Fails on double destruction, a stale handle or a blocked remount.
#[test]
fn a_panicking_destructor_leaves_the_context_reusable() {
  DROPS.set(0);
  let mut context = UiContext::builder().build().unwrap();
  let (old, ()) = context
    .mount_with(|_| Ok((Probe((1_u8, FailingResource)), ())))
    .unwrap();
  let result = catch_unwind(AssertUnwindSafe(|| context.remove(old.id())));

  assert!(result.is_err());
  assert_eq!(DROPS.get(), 1);
  assert!(context.remove(old.id()).is_err());
  context.mount_with(|_| Ok((Probe(2_u8), ()))).unwrap();

  drop(context);
  assert_eq!(DROPS.get(), 2);
}

/// A destructor panic must not strand other widgets in a detached tree.
///
/// # Panics
/// Fails if the context leaks a slot, drops a widget twice or blocks reuse.
#[test]
fn subtree_cleanup_completes_after_a_destructor_panics() {
  DROPS.set(0);
  let mut context = UiContext::builder().build().unwrap();
  let (root, ()) = context
    .mount_with(|_| {
      let branch = Column::new()
        .with_child(Probe(1_u8))
        .with_child(Probe(FailingResource))
        .with_child(Probe(2_u8));
      return Ok((branch, ()));
    })
    .unwrap();

  let result = catch_unwind(AssertUnwindSafe(|| context.remove(root.id())));
  assert!(result.is_err());
  assert_eq!(context.arena.live_count(), 0);
  assert_eq!(DROPS.get(), 3);
  context.mount_with(|_| Ok((Column::new(), ()))).unwrap();
}

/// A model entry with a type-specific check for one of several layouts.
struct Expected {
  /// Handle identity to retire when the model removes this widget.
  identity: WidgetId,
  /// Verifies the original bytes and concrete type through a typed edit.
  check: Box<dyn Fn(&mut Arena)>,
}

/// Inserts a widget and remembers how to check it after unrelated mutations.
///
/// # Arguments
/// - `arena` - Owner of the widget and its storage.
/// - `value` - Sentinel repeated throughout this allocation.
///
/// # Returns
/// The ID and a check that captures the handle and expected byte.
///
/// # Panics
/// The returned check fails if the widget disappears or its bytes change.
fn insert_probe<const SIZE: usize>(arena: &mut Arena, value: u8) -> Expected {
  let handle = arena.insert(Probe([value; SIZE]));

  return Expected {
    identity: handle.id(),
    check: Box::new(move |arena| {
      arena
        .update_widget(handle, |widget| {
          assert_eq!(widget.0, [value; SIZE]);
          return Invalidation::Paint;
        })
        .unwrap();
    }),
  };
}

/// Replay mixed insertions and removals against an independent live set.
/// Include odd strides above the rounding threshold to exercise unaligned
/// free links and different types sharing small cells. Use a shorter trace
/// under the interpreter and leave survivors for arena teardown.
///
/// # Panics
/// Fails on stale access, damaged contents, a leaked cell or wrong drop count.
#[test]
fn mixed_lifetimes_match_the_live_set() {
  DROPS.set(0);
  let mut arena = Arena::new().unwrap();
  let mut live = Vec::<Expected>::new();
  let mut inserted = 0;
  let mut state = 0xd751_7c25_u32;

  for step in 0..if cfg!(miri) { 512 } else { 20_000 } {
    state ^= state << 13;
    state ^= state >> 17;
    state ^= state << 5;

    if !live.is_empty() && (state.is_multiple_of(2) || live.len() > 200) {
      let removed = live.swap_remove((state >> 8) as usize % live.len());
      arena.remove(removed.identity).unwrap();
      assert!(arena.remove(removed.identity).is_err());
    } else {
      let value = (state >> 8) as u8;
      live.push(match (state >> 1) % 6 {
        0 => insert_probe::<3>(&mut arena, value),
        1 => insert_probe::<20>(&mut arena, value),
        2 => insert_probe::<33>(&mut arena, value),
        3 => insert_probe::<55>(&mut arena, value),
        4 => insert_probe::<512>(&mut arena, value),
        _ => insert_probe::<1025>(&mut arena, value),
      });
      inserted += 1;
    }

    if step % 31 == 0 {
      for widget in &live {
        (widget.check)(&mut arena);
      }

      let count: usize = arena
        .pages
        .descriptors
        .iter()
        .flatten()
        .map(|page| page.live)
        .sum();
      assert_eq!(count, live.len());
      assert_eq!(DROPS.get(), inserted - live.len());
    }
  }

  drop(arena);
  assert_eq!(DROPS.get(), inserted);
}
