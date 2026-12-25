//! Whole-list reservations for a shared bitmap and distance field atlas.

mod page;

use std::collections::{
  hash_map::Entry,
  HashMap,
};

use lambda_platform::text::distance::{
  FIELD_SIZE,
  FIELD_SPREAD,
};

use self::page::{
  Page,
  Rectangle,
  EDGE,
};
use super::{
  Projection,
  TextTechnique,
};

/// Settings that can change the generated texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Generation {
  /// Rounded physical pixels per em.
  Bitmap(u32),
  /// Fixed source resolution and half-width of the distance interval.
  Distance {
    /// Source texels per em, independent of the current camera zoom.
    size: u32,
    /// Additional texels on each side before the clear gutter.
    spread: u32,
  },
}

/// A cache key contains no references to layouts, font handles or user text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct ImageKey {
  /// Immutable font load identity and shaped glyph, absent for the built-in box.
  source: Option<(u64, u16)>,
  /// Image representation and generation parameters.
  pub generation: Generation,
}

impl ImageKey {
  /// Resolves the image required by one visible glyph.
  ///
  /// # Arguments
  /// - `projection` - Resolved projection and technique for this occurrence.
  /// - `source` - Font identity and shaped index or `None` for a missing box.
  /// - `size` - Positive span size in logical pixels per em.
  ///
  /// # Returns
  /// A device-independent image identity suitable for device-local lookup.
  ///
  /// # Errors
  /// Rejects invalid scale, size or a bitmap resolution beyond 32 bits.
  pub fn new(
    projection: &Projection,
    source: Option<(u64, u16)>,
    size: f32,
  ) -> Result<Self, String> {
    if !size.is_finite() || size <= 0.0 {
      return Err("expected a positive finite glyph size".into());
    }
    let generation = if projection.technique == TextTechnique::Sdf {
      Generation::Distance {
        size: FIELD_SIZE,
        spread: FIELD_SPREAD,
      }
    } else {
      let rounded = (f64::from(size) * projection.pixels).round().max(1.0);
      if rounded > f64::from(u32::MAX) {
        return Err(format!(
          "bitmap size {rounded} exceeds 32-bit pixels per em"
        ));
      }
      Generation::Bitmap(rounded as u32)
    };
    return Ok(Self { source, generation });
  }
}

/// Stable page coordinates reserved for one generated image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Slot {
  /// Zero-based page index shared by both techniques.
  pub page: usize,
  /// Rectangle including a clear gutter on every side.
  area: Rectangle,
}

impl Slot {
  /// Returns the top-left corner for the upload, including its gutter.
  ///
  /// # Returns
  /// Horizontal and vertical texel offsets into this page.
  pub fn origin(self) -> [u32; 2] {
    return self.area.origin;
  }

  /// Reads the extent for uploading both the image and its clear gutter.
  ///
  /// # Returns
  /// Padded width and height in texels.
  pub fn size(self) -> [u32; 2] {
    return self.area.size;
  }

  /// Splits a padded region into row-major words and exact texel masks.
  ///
  /// # Returns
  /// Pairs of page-local word index and occupied bits. Half-open edges
  /// can share a word without overlapping.
  fn words(self) -> impl Iterator<Item = (usize, u64)> {
    let [left, top] = self.origin();
    let [width, height] = self.size();
    let right = left + width;
    return (top..top + height).flat_map(move |row| {
      (left / u64::BITS..right.div_ceil(u64::BITS)).map(move |column| {
        let start = column * u64::BITS;
        let end = start + u64::BITS;
        let mask = (u64::MAX << left.saturating_sub(start))
          & (u64::MAX >> end.saturating_sub(right));
        return ((row * EDGE / u64::BITS + column) as usize, mask);
      })
    });
  }

  /// Computes the stable row-major slot order used to resolve eviction ties.
  ///
  /// # Returns
  /// Linear offset of the padded top-left texel within a page.
  fn index(self) -> u32 {
    let [left, top] = self.origin();
    return top * EDGE + left;
  }
}

/// An accepted mapping and its last successful submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Resident {
  /// Stable atlas coordinates, including the gutter.
  slot: Slot,
  /// Monotonically increasing list number shared by all hits in a list.
  last_use: u64,
}

/// One image generation job deduplicated across all passes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Miss {
  /// First visible instance requesting the image in submission order.
  pub instance: usize,
  /// Retains only numeric identifiers between planning and generation.
  pub key: ImageKey,
  /// Unpadded source dimensions in texels.
  size: [u32; 2],
}

/// Outcome of a tentative plan. Only acceptance makes new mappings visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
  /// The queue accepted every write and command buffer.
  Accepted,
  /// No page content could have changed.
  Unwritten,
  /// Some writes may complete despite the failure to submit the full list.
  Uncertain {
    /// Number of ordered miss regions that could have reached the queue.
    attempted: usize,
  },
}

/// Resident data and reusable scratch for one outstanding command list.
pub(super) struct Atlas {
  /// Maximum number of pages allowed by the configured byte limit.
  limit: usize,
  /// Accepted free space and live slot counts.
  pages: Vec<Page>,
  /// Accepted image locations and recency, keyed independently of placement.
  resident: HashMap<ImageKey, Resident>,
  /// Number of accepted lists, excluding failed plans and discarded work.
  clock: u64,
  /// All unique requests, including late hits pinned before any allocation.
  requested: HashMap<ImageKey, ([u32; 2], Option<Slot>)>,
  /// Raster jobs in first occurrence order, retained until submission.
  misses: Vec<Miss>,
  /// A tentative copy of the allocator, needed only on a miss.
  proposed: Vec<Page>,
  /// Unpinned candidates sorted once on pressure, most recent first.
  candidates: Vec<(ImageKey, Resident)>,
  /// Old mappings that may be overwritten by this plan.
  evicted: Vec<ImageKey>,
  /// Planning payload before the most recent commit or rollback discarded it.
  #[cfg(feature = "profiling-render")]
  pub(super) last_scratch_bytes: usize,
}

impl Atlas {
  /// Measures temporary placement storage before the proposed pages change.
  ///
  /// # Returns
  /// Reserved payload bytes for request slots, temporary pages, misses
  /// and reclamation. Excludes hash controls and committed resident data.
  #[cfg(feature = "profiling-render")]
  pub(super) fn scratch_bytes(&self) -> usize {
    return self.requested.capacity()
      * size_of::<(ImageKey, ([u32; 2], Option<Slot>))>()
      + self.misses.capacity() * size_of::<Miss>()
      + self.proposed.capacity() * size_of::<Page>()
      + self.proposed.iter().map(Page::scratch_bytes).sum::<usize>()
      + self.candidates.capacity() * size_of::<(ImageKey, Resident)>()
      + self.evicted.capacity() * size_of::<ImageKey>();
  }

  /// Creates an empty allocator that grows on first use.
  ///
  /// # Arguments
  /// - `limit` - Maximum number of 1 MiB pages.
  ///
  /// # Returns
  /// A device-local cache model with no allocated texture pages.
  pub fn new(limit: usize) -> Self {
    return Self {
      limit,
      pages: Vec::new(),
      resident: HashMap::new(),
      clock: 0,
      requested: HashMap::new(),
      misses: Vec::new(),
      proposed: Vec::new(),
      candidates: Vec::new(),
      evicted: Vec::new(),
      #[cfg(feature = "profiling-render")]
      last_scratch_bytes: 0,
    };
  }

  /// Exercises a standalone reservation with the same rollback as preparation.
  ///
  /// Call [`Self::finish`] once after a successful plan. On a warm list,
  /// lookups touch only requested keys and reuse the existing scratch.
  ///
  /// # Arguments
  /// - `images` - Keys and unpadded sizes in visible instance order across
  ///   every command and pass, already bounded by the instance limit.
  ///
  /// # Returns
  /// Success when all images have a unique stable location.
  ///
  /// # Errors
  /// Rejects an outstanding plan, inconsistent dimensions, oversized images
  /// or an exhausted page budget. Failures preserve committed residency.
  #[cfg(test)]
  pub fn plan(
    &mut self,
    images: impl IntoIterator<Item = (ImageKey, [u32; 2])>,
  ) -> Result<(), String> {
    if !self.requested.is_empty() {
      return Err("previous text atlas plan is still active".into());
    }
    let result = self.reserve(images);
    if result.is_err() {
      self.finish(Outcome::Unwritten);
    }
    return result;
  }

  /// Pins hits in a first pass, then places only the unique misses.
  ///
  /// The caller finishes both success and failure paths so the profiler
  /// can inspect temporary storage immediately before it is released.
  ///
  /// # Arguments
  /// - `images` - Ordered requests, including duplicate keys.
  ///
  /// # Returns
  /// Success once the tentative allocator can accommodate every request.
  ///
  /// # Errors
  /// Reports invalid padded dimensions or insufficient unpinned space.
  pub(super) fn reserve(
    &mut self,
    images: impl IntoIterator<Item = (ImageKey, [u32; 2])>,
  ) -> Result<(), String> {
    for (instance, (key, size)) in images.into_iter().enumerate() {
      if size.iter().any(|length| *length == 0 || *length > EDGE - 2) {
        let padded = size.map(|length| u64::from(length) + 2);
        return Err(format!(
          "instance {instance} needs a positive image with padded extent \
           {padded:?}, page edge {EDGE}"
        ));
      }
      let entry = match self.requested.entry(key) {
        Entry::Occupied(previous) => {
          if previous.get().0 != size {
            return Err(format!(
              "instance {instance} changed a requested glyph size"
            ));
          }
          continue;
        }
        Entry::Vacant(entry) => entry,
      };
      let existing = self.resident.get(&key).map(|item| item.slot);
      if let Some(slot) = existing {
        if slot.size() != size.map(|length| length + 2) {
          return Err(format!(
            "instance {instance} changed the size of a resident glyph"
          ));
        }
      } else {
        self.misses.push(Miss {
          instance,
          key,
          size,
        });
      }
      entry.insert((size, existing));
    }
    if self.misses.is_empty() {
      return Ok(());
    }

    self.proposed.clone_from(&self.pages);
    for index in 0..self.misses.len() {
      let miss = self.misses[index];
      let size = miss.size.map(|length| length + 2);
      let Some(slot) = self.place(size) else {
        return Err(format!(
          "instance {} requires a padded {size:?} slot, no fit across {} available text pages",
          miss.instance, self.limit
        ));
      };
      self.requested.insert(miss.key, (miss.size, Some(slot)));
    }
    return Ok(());
  }

  /// Grows before reclaiming unpinned images in deterministic recency order.
  ///
  /// # Arguments
  /// - `size` - Validated padded dimensions in texels.
  ///
  /// # Returns
  /// A tentative slot or `None` when all remaining slots are pinned.
  fn place(&mut self, size: [u32; 2]) -> Option<Slot> {
    for (page, allocator) in self.proposed.iter_mut().enumerate() {
      if let Some(area) = allocator.reserve(size) {
        return Some(Slot { page, area });
      }
    }
    if self.proposed.len() < self.limit {
      let page = self.proposed.len();
      let mut allocator = Page::new();
      let area = allocator.reserve(size)?;
      self.proposed.push(allocator);
      return Some(Slot { page, area });
    }

    if self.evicted.is_empty() {
      self
        .candidates
        .extend(self.resident.iter().filter_map(|(key, item)| {
          return (!self.requested.contains_key(key)).then_some((*key, *item));
        }));
      self.candidates.sort_unstable_by_key(|(_, item)| {
        return std::cmp::Reverse((
          item.last_use,
          item.slot.page,
          item.slot.index(),
        ));
      });
    }
    while let Some((key, item)) = self.candidates.pop() {
      self.evicted.push(key);
      let page = item.slot.page;
      let allocator = &mut self.proposed[page];
      if let Some(area) = allocator.reclaim(item.slot.area, size) {
        return Some(Slot { page, area });
      }
    }
    return None;
  }

  /// Looks up the coordinates of one visible image in the current plan.
  ///
  /// # Arguments
  /// - `key` - Image key supplied to the successful plan.
  ///
  /// # Returns
  /// Its pinned or reserved location, or `None` outside this plan.
  pub fn slot(&self, key: ImageKey) -> Option<Slot> {
    return self.requested.get(&key).and_then(|(_, slot)| *slot);
  }

  /// Reads the ordered generation jobs for this plan.
  ///
  /// # Returns
  /// One job per unique missing key or an empty slice for a warm list.
  pub fn misses(&self) -> &[Miss] {
    return &self.misses;
  }

  /// Counts committed entries for removal accounting across a submission.
  ///
  /// # Returns
  /// Number of resident glyphs excluding all tentative mappings.
  #[cfg(feature = "profiling-render")]
  pub(super) fn resident_count(&self) -> usize {
    return self.resident.len();
  }

  /// Counts pages required to encode the current plan.
  ///
  /// # Returns
  /// The number of accepted and newly reserved pages together.
  pub fn page_count(&self) -> usize {
    return self.pages.len().max(self.proposed.len());
  }

  /// Compares permanent residency and all temporary reservations in tests.
  ///
  /// # Arguments
  /// - `other` - Independent control with the same committed inputs.
  ///
  /// # Returns
  /// True if both atlases have identical content and no leaked plans.
  #[cfg(all(test, lambda_text_fixtures))]
  pub(super) fn matches_idle(&self, other: &Self) -> bool {
    return self.pages == other.pages
      && self.resident == other.resident
      && self.clock == other.clock
      && [self, other].iter().all(|atlas| {
        atlas.requested.is_empty()
          && atlas.proposed.is_empty()
          && atlas.misses.is_empty()
          && atlas.evicted.is_empty()
          && atlas.candidates.is_empty()
      });
  }

  /// Commits an accepted list or discards the tentative state.
  ///
  /// # Arguments
  /// - `outcome` - Whether writes were accepted, impossible or uncertain.
  pub fn finish(&mut self, outcome: Outcome) {
    #[cfg(feature = "profiling-render")]
    {
      self.last_scratch_bytes = self.scratch_bytes();
    }
    if outcome == Outcome::Accepted {
      self.clock += 1;
      if !self.misses.is_empty() {
        std::mem::swap(&mut self.pages, &mut self.proposed);
        for key in &self.evicted {
          self.resident.remove(key);
        }
      }
      for (key, (_, slot)) in self.requested.drain() {
        if let Some(resident) = self.resident.get_mut(&key) {
          resident.last_use = self.clock;
        } else if let Some(slot) = slot {
          self.resident.insert(
            key,
            Resident {
              slot,
              last_use: self.clock,
            },
          );
        }
      }
    } else if let Outcome::Uncertain { attempted } = outcome {
      self.invalidate_writes(attempted);
    }
    self.requested.clear();
    self.misses.clear();
    self.proposed.clear();
    self.candidates.clear();
    self.evicted.clear();
  }

  /// Invalidates only old slots touched by potentially queued uploads.
  ///
  /// A failed submission can still flush its writes. Build a temporary
  /// one-bit-per-texel mask only on failure, bounded by one eighth of the
  /// atlas budget. Each write and each evicted region is visited once.
  ///
  /// # Arguments
  /// - `attempted` - Prefix of the ordered upload list that could have run.
  fn invalidate_writes(&mut self, attempted: usize) {
    if self.evicted.is_empty() || attempted == 0 {
      return;
    }
    let mut pages = vec![Vec::<u64>::new(); self.pages.len()];
    for miss in self.misses.iter().take(attempted) {
      let Some(slot) = self.slot(miss.key) else {
        continue;
      };
      // A newly allocated page has no previous occupants.
      let Some(words) = pages.get_mut(slot.page) else {
        continue;
      };
      if words.is_empty() {
        words.resize((EDGE * EDGE / u64::BITS) as usize, 0);
      }
      for (index, mask) in slot.words() {
        words[index] |= mask;
      }
    }
    #[cfg(feature = "profiling-render")]
    {
      self.last_scratch_bytes += pages.capacity() * size_of::<Vec<u64>>()
        + pages
          .iter()
          .map(|words| words.capacity() * size_of::<u64>())
          .sum::<usize>();
    }
    for key in &self.evicted {
      let Some(previous) = self.resident.get(key) else {
        continue;
      };
      let words = &pages[previous.slot.page];
      if words.is_empty()
        || !previous
          .slot
          .words()
          .any(|(index, mask)| words[index] & mask != 0)
      {
        continue;
      }
      if let Some(item) = self.resident.remove(key) {
        self.pages[item.slot.page].release(item.slot.area);
      }
    }
  }
}

#[cfg(test)]
mod tests;
