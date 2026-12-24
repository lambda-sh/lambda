//! Stable, nonoverlapping rectangles on one atlas page.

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
    return self.free.capacity() * size_of::<Rectangle>();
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
    let area = self.free.swap_remove(index);
    let [left, top] = area.origin;
    let remaining_width = area.size[0] - width;
    let remaining_height = area.size[1] - height;
    // Extend the larger remainder along the full side. Equal dimensions
    // keep the bottom strip intact, filling a row of square images first.
    let full_right = remaining_width > remaining_height;
    if remaining_width > 0 {
      self.free.push(Rectangle {
        origin: [left + width, top],
        size: [
          remaining_width,
          if full_right { area.size[1] } else { height },
        ],
      });
    }
    if remaining_height > 0 {
      self.free.push(Rectangle {
        origin: [left, top + height],
        size: [
          if full_right { width } else { area.size[0] },
          remaining_height,
        ],
      });
    }
    self.occupied += 1;
    return Some(Rectangle {
      origin: area.origin,
      size,
    });
  }

  /// Restores an occupied rectangle and coalesces neighboring free regions.
  ///
  /// # Arguments
  /// - `area` - One live slot removed exactly once from this page.
  pub fn release(&mut self, mut area: Rectangle) {
    self.occupied -= 1;
    if self.occupied == 0 {
      self.free.clear();
      self.free.push(Rectangle {
        origin: [0; 2],
        size: [EDGE; 2],
      });
      return;
    }
    while let Some((index, combined)) =
      self.free.iter().enumerate().find_map(|(index, other)| {
        area.joined(*other).map(|joined| (index, joined))
      })
    {
      self.free.swap_remove(index);
      area = combined;
    }
    self.free.push(area);
  }
}
