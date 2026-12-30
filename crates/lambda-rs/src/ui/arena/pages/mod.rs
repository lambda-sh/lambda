//! Rounded size classes with adaptive pages starting at 1 KiB (RA1).
//!
//! A size class tracks two things independently. Its reserved bytes set
//! the next page size. Its list of nonfull pages lets an insertion find
//! space without walking full pages. Each page keeps its own free list
//! in the bytes of destroyed widgets. Releasing the last widget therefore
//! requires unlinking just one page, regardless of how many holes it has.
//!
//! Page indices can be recycled. Only the arena holds live cell pointers,
//! and the underlying allocations stay put when the page table grows.

use std::{
  alloc::{
    alloc,
    dealloc,
    handle_alloc_error,
    Layout,
  },
  collections::HashMap,
  ptr::NonNull,
};

/// First page requested by a class with no remaining allocations.
const FIRST_PAGE_BYTES: usize = 1024;
/// A free link stores a byte offset in a 64 KiB page. Larger widgets
/// occupy dedicated single-cell allocations and always use offset zero.
const MAX_PAGE_BYTES: usize = u16::MAX as usize + 1;
/// Smallest rounded stride, in bytes.
const MIN_CELL_BYTES: usize = 32;
/// Largest widget size that shares a rounded class, in bytes.
const MAX_CELL_BYTES: usize = 1024;
/// A zero-sized widget has no backing allocation to reclaim.
const NO_PAGE: usize = usize::MAX;
/// A two-byte free link cannot start at the last byte of a 64 KiB page.
const END: u16 = u16::MAX;

/// Chooses the stride and alignment of a nonzero widget's cell.
///
/// # Arguments
/// - `layout` - Layout of a nonzero concrete Rust type.
///
/// # Returns
/// A power-of-two cell from 32 through 1,024 bytes or the original
/// layout for larger types. A nonzero Rust type's size is a multiple
/// of its alignment, so rounding its size also covers its alignment.
///
/// # Panics
/// Only if the bounded power of two is an invalid Rust layout.
fn cell_layout(layout: Layout) -> Layout {
  if layout.size() > MAX_CELL_BYTES {
    return layout;
  }

  let size = layout.size().max(MIN_CELL_BYTES).next_power_of_two();
  return Layout::from_size_align(size, size).unwrap();
}

/// Owns a stable allocation and a stack of holes in its initialized prefix.
struct Page {
  /// Base pointer retaining provenance for the entire allocation.
  start: NonNull<u8>,
  /// Original layout, including any tail too short for another cell.
  allocation: Layout,
  /// Stride and alignment shared by every cell.
  cell: Layout,
  /// Byte offset immediately after the last cell ever reserved.
  used: usize,
  /// Number of occupied cells. Zero triggers immediate release.
  live: usize,
  /// Offset of the newest hole, or END if the prefix has no holes.
  vacant: u16,
  /// Index in the class's list of nonfull pages, absent for full pages.
  position: Option<usize>,
}

impl Page {
  /// Allocates one page or a dedicated allocation for an oversized widget.
  ///
  /// # Arguments
  /// - `reserved` - Total bytes still owned by this class, including holes.
  /// - `cell` - Cell layout from [`cell_layout`], with room for a free link.
  ///
  /// # Returns
  /// An empty page, initially outside the list of available pages.
  fn new(reserved: usize, cell: Layout) -> Self {
    // Full classes grow through 1, 2, 4, ... 64 KiB pages. Recalculate
    // from current capacity so a drained class starts small again.
    let bytes = reserved
      .saturating_add(FIRST_PAGE_BYTES)
      .min(MAX_PAGE_BYTES)
      .next_power_of_two();
    // Align the start to at least 64 bytes. For a layout near the platform
    // size limit, the concrete cell's own alignment is sufficient.
    let allocation =
      Layout::from_size_align(bytes.max(cell.size()), cell.align().max(64))
        .unwrap_or(cell);

    // SAFETY: The layout has positive size and the null case diverges.
    let start = NonNull::new(unsafe { alloc(allocation) })
      .unwrap_or_else(|| handle_alloc_error(allocation));

    return Self {
      start,
      allocation,
      cell,
      used: 0,
      live: 0,
      vacant: END,
      position: None,
    };
  }

  /// Tests whether another reservation can succeed.
  ///
  /// # Returns
  /// True for a hole or sufficient tail space, false for a full page.
  fn available(&self) -> bool {
    return self.vacant != END
      || self.cell.size() <= self.allocation.size() - self.used;
  }

  /// Reserves an aligned cell, reusing a hole before extending the prefix.
  ///
  /// # Returns
  /// Exclusive uninitialized memory that stays stable until removal.
  ///
  /// # Panics
  /// Fails on a full page, indicating a broken availability list.
  fn reserve(&mut self) -> NonNull<u8> {
    assert!(self.available());

    let offset = if self.vacant == END {
      let offset = self.used;
      self.used += self.cell.size();
      offset
    } else {
      let offset = usize::from(self.vacant);

      // SAFETY: Only release links holes. This cell contains its two-byte
      // successor and can have alignment one for odd-sized objects.
      self.vacant = unsafe {
        self
          .start
          .add(offset)
          .cast::<u16>()
          .as_ptr()
          .read_unaligned()
      };
      offset
    };

    self.live += 1;

    // SAFETY: Both paths selected an unused cell strictly within the page.
    return unsafe { self.start.add(offset) };
  }

  /// Adds a vacated cell to this page's free list.
  ///
  /// # Arguments
  /// - `address` - Start address of the cell returned by [`Self::reserve`].
  ///
  /// # Safety
  /// The caller must exclusively own an unreleased cell on this page.
  /// Release it only after the widget's destructor has returned or unwound
  /// and no live references to the cell remain.
  unsafe fn release(&mut self, address: usize) {
    let offset = address - self.start.addr().get();

    // SAFETY: The caller gives us exclusive access to the entire cell.
    // cell_layout reserves at least MIN_CELL_BYTES (32 bytes), so the
    // two-byte u16 link fits even when the widget occupied only one byte.
    // An odd stride can put the cell at an odd address, so we write
    // the link without requiring u16 alignment.
    unsafe {
      self
        .start
        .add(offset)
        .cast::<u16>()
        .as_ptr()
        .write_unaligned(self.vacant);
    }

    // Every page fits 64 KiB except dedicated single-cell pages at offset 0.
    self.vacant = offset as u16;
    self.live -= 1;
  }
}

impl Drop for Page {
  /// Frees this page after all resident widgets have been destroyed.
  fn drop(&mut self) {
    // SAFETY: Page owns the original allocation. No cell outlives the page.
    unsafe { dealloc(self.start.as_ptr(), self.allocation) };
  }
}

/// Pages with interchangeable cells, regardless of the concrete widget type.
#[derive(Default)]
struct SizeClass {
  /// Page indices with at least one free cell, each listed exactly once.
  available: Vec<usize>,
  /// Bytes in all allocated pages in this class, including full pages.
  reserved: usize,
}

/// Routes common layouts directly and keeps larger layouts distinct.
#[derive(Default)]
struct Classes {
  /// Classes for 32, 64, 128, 256, 512 and 1,024 byte cells.
  rounded: [SizeClass; 6],
  /// Both size and alignment must match before larger widgets share cells.
  exact: HashMap<Layout, SizeClass>,
}

impl Classes {
  /// Finds or creates the class for a physical cell layout.
  ///
  /// # Arguments
  /// - `cell` - Stride and alignment returned by [`cell_layout`].
  ///
  /// # Returns
  /// Exclusive access to the class's capacity and availability list.
  fn for_cell(&mut self, cell: Layout) -> &mut SizeClass {
    if cell.size() <= MAX_CELL_BYTES {
      let index = cell.size().ilog2() - MIN_CELL_BYTES.ilog2();
      return &mut self.rounded[index as usize];
    }

    return self.exact.entry(cell).or_default();
  }
}

/// Owns the backing allocations for one arena's live entries.
#[derive(Default)]
pub(super) struct Pages {
  /// Addresses remain stable even when this vector of descriptors moves.
  descriptors: Vec<Option<Page>>,
  /// Indices of vacant descriptors, independent of widget slot indices.
  unused: Vec<usize>,
  /// Per-layout page selection and growth.
  classes: Classes,
}

impl Pages {
  /// Reserves exclusive uninitialized storage for one widget.
  ///
  /// # Returns
  /// The page index and an aligned pointer valid until the cell is released
  /// or the arena is dropped. Zero-sized types need only an aligned pointer.
  ///
  /// # Panics
  /// Fails if an internal availability list identifies a full or wrong page.
  pub(super) fn reserve<T>(&mut self) -> (usize, NonNull<T>) {
    let layout = Layout::new::<T>();
    if layout.size() == 0 {
      return (NO_PAGE, NonNull::dangling());
    }

    let cell = cell_layout(layout);
    let class = self.classes.for_cell(cell);
    let index = if let Some(&index) = class.available.last() {
      index
    } else {
      let index = self.unused.pop().unwrap_or_else(|| {
        self.descriptors.push(None);
        return self.descriptors.len() - 1;
      });

      let mut page = Page::new(class.reserved, cell);
      class.reserved += page.allocation.size();
      page.position = Some(class.available.len());
      self.descriptors[index] = Some(page);
      class.available.push(index);
      index
    };

    let page = self.descriptors[index].as_mut().unwrap();
    assert_eq!(page.cell, cell);

    let pointer = page.reserve();
    if !page.available() {
      class.available.pop();
      page.position = None;
    }

    return (index, pointer.cast());
  }

  /// Returns a destroyed widget's cell or frees its entire page.
  ///
  /// # Arguments
  /// - `index` - Page index returned by [`Self::reserve`].
  /// - `pointer` - Data pointer from the same reservation.
  ///
  /// # Panics
  /// Fails if a page index or availability list is inconsistent.
  ///
  /// # Safety
  /// The caller must own this reservation in this store and release it
  /// exactly once, after the widget's destructor has returned or unwound.
  /// In either case the widget is considered dropped. No references may
  /// remain and the caller must never access or drop the old widget again.
  pub(super) unsafe fn release(&mut self, index: usize, pointer: NonNull<u8>) {
    if index == NO_PAGE {
      return;
    }

    let page = self.descriptors[index].as_mut().unwrap();

    // SAFETY: The index and pointer identify the same exclusive reservation.
    // The widget has been dropped and no references to the cell remain.
    unsafe { page.release(pointer.addr().get()) };

    if page.live != 0 {
      if page.position.is_none() {
        let class = self.classes.for_cell(page.cell);
        page.position = Some(class.available.len());
        class.available.push(index);
      }

      return;
    }

    // A single-cell page was full until now. Account for it even though
    // it never appeared on the list between insertion and removal.
    let class = self.classes.for_cell(page.cell);
    class.reserved -= page.allocation.size();
    if let Some(position) = page.position {
      class.available.swap_remove(position);

      if let Some(&moved) = class.available.get(position) {
        self.descriptors[moved].as_mut().unwrap().position = Some(position);
      }
    }

    self.descriptors[index] = None;
    self.unused.push(index);
  }
}

#[cfg(test)]
mod tests;
