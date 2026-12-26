//! Stable, nonoverlapping rectangles on one atlas page.

use std::collections::HashMap;

use lambda_platform::text::bitmap::MAX_IMAGE_EDGE;

/// Page width and height, including the outermost gutters.
pub(super) const EDGE: u32 = MAX_IMAGE_EDGE + 2;

/// An integer half-open rectangle in page texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rectangle {
  /// Top-left corner, measured from the top left of the page.
  pub origin: [u32; 2],
  /// Positive extent entirely inside the page.
  pub size: [u32; 2],
}

impl Rectangle {
  /// Finds the exclusive bottom-right corner.
  ///
  /// # Returns
  /// Coordinates in page texels, bounded by the page edge.
  fn end(self) -> [u32; 2] {
    return [self.origin[0] + self.size[0], self.origin[1] + self.size[1]];
  }

  /// Joins two free rectangles that share an entire edge.
  ///
  /// # Arguments
  /// - `other` - Nonoverlapping candidate from the same page.
  ///
  /// # Returns
  /// The exact rectangular union or `None` when the regions are separated
  /// or their union would cover occupied texels.
  fn joined(self, other: Self) -> Option<Self> {
    for axis in 0..2 {
      let across = 1 - axis;
      if self.origin[across] != other.origin[across]
        || self.size[across] != other.size[across]
      {
        continue;
      }
      if self.origin[axis] + self.size[axis] == other.origin[axis]
        || other.origin[axis] + other.size[axis] == self.origin[axis]
      {
        let mut combined = self;
        combined.origin[axis] = self.origin[axis].min(other.origin[axis]);
        combined.size[axis] += other.size[axis];
        return Some(combined);
      }
    }
    return None;
  }
}

/// Disjoint free rectangles and a count of occupied slots on a single page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Page {
  /// Free space is split along the edges of each new image.
  free: Vec<Rectangle>,
  /// Disjoint regions have unique top-left and bottom-right corners.
  starts: HashMap<[u32; 2], usize>,
  /// Bottom-right coordinates mapped to the same dense free list.
  ends: HashMap<[u32; 2], usize>,
  /// Live slots, used to restore a completely empty page in one operation.
  occupied: usize,
}

impl Page {
  /// Counts the reusable space reserved for free rectangles.
  ///
  /// # Returns
  /// Payload capacity in bytes, excluding allocator metadata.
  #[cfg(feature = "profiling-render")]
  pub(super) fn scratch_bytes(&self) -> usize {
    return self.free.capacity() * size_of::<Rectangle>()
      + (self.starts.capacity() + self.ends.capacity())
        * size_of::<([u32; 2], usize)>();
  }

  /// Creates a page whose entire area is available for reservations.
  ///
  /// # Returns
  /// An empty allocator without any device storage.
  pub fn new() -> Self {
    return Self {
      free: vec![Rectangle {
        origin: [0; 2],
        size: [EDGE; 2],
      }],
      starts: HashMap::from([([0; 2], 0)]),
      ends: HashMap::from([([EDGE; 2], 0)]),
      occupied: 0,
    };
  }

  /// Places an image in the smallest fitting rectangle without moving others.
  ///
  /// # Arguments
  /// - `size` - Validated padded width and height in texels.
  ///
  /// # Returns
  /// The occupied rectangle or `None` if no contiguous region fits.
  pub fn reserve(&mut self, size: [u32; 2]) -> Option<Rectangle> {
    let [width, height] = size;
    let (index, _) = self
      .free
      .iter()
      .enumerate()
      .filter(|(_, area)| area.size[0] >= width && area.size[1] >= height)
      .min_by_key(|(_, area)| {
        return (area.size[0] * area.size[1], area.origin[1], area.origin[0]);
      })?;
    return Some(self.occupy(index, size));
  }

  /// Adds one disjoint region to both corner indices.
  ///
  /// # Arguments
  /// - `area` - Newly available page texels.
  fn insert(&mut self, area: Rectangle) {
    self.starts.insert(area.origin, self.free.len());
    self.ends.insert(area.end(), self.free.len());
    self.free.push(area);
  }

  /// Removes a free region and updates the index of the last region.
  ///
  /// # Arguments
  /// - `index` - Current position in the dense free list.
  ///
  /// # Returns
  /// The region available for splitting or coalescing.
  fn remove(&mut self, index: usize) -> Rectangle {
    let area = self.free.swap_remove(index);
    self.starts.remove(&area.origin);
    self.ends.remove(&area.end());
    if let Some(moved) = self.free.get(index) {
      self.starts.insert(moved.origin, index);
      self.ends.insert(moved.end(), index);
    }
    return area;
  }

  /// Splits a known fit into the image slot and up to two remainders.
  ///
  /// # Arguments
  /// - `index` - Free region that contains the requested dimensions.
  /// - `size` - Padded extent in texels.
  ///
  /// # Returns
  /// The new occupied slot at the selected origin.
  fn occupy(&mut self, index: usize, size: [u32; 2]) -> Rectangle {
    let [width, height] = size;
    let area = self.remove(index);
    let [left, top] = area.origin;
    let remaining_width = area.size[0] - width;
    let remaining_height = area.size[1] - height;
    // Extend the larger remainder along the full side. Equal dimensions
    // keep the bottom strip intact, filling a row of square images first.
    let full_right = remaining_width > remaining_height;
    if remaining_width > 0 {
      self.insert(Rectangle {
        origin: [left + width, top],
        size: [
          remaining_width,
          if full_right { area.size[1] } else { height },
        ],
      });
    }
    if remaining_height > 0 {
      self.insert(Rectangle {
        origin: [left, top + height],
        size: [
          if full_right { width } else { area.size[0] },
          remaining_height,
        ],
      });
    }
    self.occupied += 1;
    return Rectangle {
      origin: area.origin,
      size,
    };
  }

  /// Finds a neighbor sharing a complete edge using four corner lookups.
  ///
  /// # Arguments
  /// - `area` - Newly freed rectangle before insertion.
  ///
  /// # Returns
  /// The neighbor index and exact union, or `None` when no edge matches.
  fn neighbor(&self, area: Rectangle) -> Option<(usize, Rectangle)> {
    let [left, top] = area.origin;
    let [right, bottom] = area.end();
    for corner in [[right, top], [left, bottom]] {
      for &index in [self.starts.get(&corner), self.ends.get(&corner)]
        .into_iter()
        .flatten()
      {
        if let Some(joined) = area.joined(self.free[index]) {
          return Some((index, joined));
        }
      }
    }
    return None;
  }

  /// Restores an occupied rectangle and coalesces neighboring free regions.
  ///
  /// # Arguments
  /// - `area` - One live slot removed exactly once from this page.
  pub fn release(&mut self, mut area: Rectangle) {
    self.occupied -= 1;
    if self.occupied == 0 {
      self.free.clear();
      self.starts.clear();
      self.ends.clear();
      area = Rectangle {
        origin: [0; 2],
        size: [EDGE; 2],
      };
    } else {
      while let Some((index, combined)) = self.neighbor(area) {
        self.remove(index);
        area = combined;
      }
    }
    self.insert(area);
  }

  /// Tries the only region that grew after an unsuccessful page search.
  ///
  /// # Arguments
  /// - `area` - Live slot selected for eviction.
  /// - `size` - Padded extent that previously failed to fit.
  ///
  /// # Returns
  /// The replacement slot or `None` if more evictions are needed.
  pub fn reclaim(
    &mut self,
    area: Rectangle,
    size: [u32; 2],
  ) -> Option<Rectangle> {
    self.release(area);
    let index = self.free.len() - 1;
    let available = self.free[index].size;
    return (available[0] >= size[0] && available[1] >= size[1])
      .then(|| self.occupy(index, size));
  }
}

/// Exercises both corner indices after splits, swaps and merges.
///
/// # Panics
/// Fails on stale indices, overlapping slots or lost free texels.
#[test]
fn reclaims_fragmented_space_in_different_orders() {
  let mut page = Page::new();
  let mut occupied = Vec::new();
  for step in 0..512 {
    let size = [11 + step * 67 % 159, 7 + step * 13 % 107];
    if let Some(slot) = page.reserve(size) {
      occupied.push(slot);
    } else {
      let removed = occupied.swap_remove(step as usize % occupied.len());
      if let Some(slot) = page.reclaim(removed, size) {
        occupied.push(slot);
      }
    }
    assert_eq!(page.starts.len(), page.free.len());
    assert_eq!(page.ends.len(), page.free.len());
    for (index, area) in page.free.iter().enumerate() {
      assert_eq!(page.starts[&area.origin], index);
      assert_eq!(page.ends[&area.end()], index);
    }
    let total: u32 = occupied
      .iter()
      .chain(&page.free)
      .map(|area| area.size[0] * area.size[1])
      .sum();
    assert_eq!(total, EDGE * EDGE);
  }
  for slot in occupied {
    page.release(slot);
  }
  assert_eq!(page, Page::new());
}
