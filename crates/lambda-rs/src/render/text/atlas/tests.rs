//! Compare atlas reservations against fixed grids and independent key sequences.

use super::*;
#[cfg(lambda_text_fixtures)]
use crate::{
  render::{
    camera::Camera2DBuilder,
    text::TextDraw,
    viewport::ViewportBuilder,
  },
  text::{
    Font,
    FontFamily,
    TextLayoutBuilder,
  },
};

/// Builds an identity for a synthetic image whose dimensions are test inputs.
///
/// # Arguments
/// - `identity` - Unique immutable font load identifier.
///
/// # Returns
/// A key for the same shaped glyph in the given font.
fn key(identity: u64) -> ImageKey {
  return ImageKey {
    source: Some((identity, 12)),
    generation: Generation::Bitmap(64),
  };
}

/// Compares fixed grids against the two-page layout without using its allocator.
///
/// # Panics
/// Panics on nondeterministic positions, overlapping gutters or early eviction.
#[test]
fn fills_each_page_before_growing_and_breaks_ties_by_slot() {
  let mut atlas = Atlas::new(2);
  assert_eq!(atlas.page_count(), 0);
  atlas
    .plan((0..8).map(|index| (key(index), [510; 2])))
    .unwrap();
  assert_eq!(atlas.page_count(), 2);
  assert_eq!(atlas.misses().len(), 8);
  for index in 0..8 {
    let slot = atlas.slot(key(index)).unwrap();
    let column = index as u32 % 2;
    let row = index as u32 / 2 % 2;
    assert_eq!(slot.page, index as usize / 4);
    assert_eq!(slot.origin(), [column * 512, row * 512]);
    assert_eq!(slot.size(), [512; 2]);
  }
  atlas.finish(Outcome::Accepted);
  let first = atlas.resident[&key(0)].slot;
  let second = atlas.resident[&key(1)].slot;
  let last = atlas.resident[&key(7)].slot;
  atlas
    .plan([(key(8), [510; 2]), (key(9), [510; 2])])
    .unwrap();
  assert_eq!(atlas.slot(key(8)), Some(first));
  assert_eq!(atlas.slot(key(9)), Some(second));
  assert_eq!(atlas.evicted, [key(0), key(1)]);
  atlas.finish(Outcome::Accepted);
  assert_eq!(atlas.resident[&key(7)].slot, last);
}

/// Pins a late pass before reserving a miss in the first pass.
///
/// # Panics
/// Panics if the late image moves, duplicates trigger work or recency is lost.
#[test]
fn pins_late_hits_and_deduplicates_early_misses() {
  let mut atlas = Atlas::new(2);
  let full = [1022; 2];
  atlas.plan([(key(1), full), (key(2), full)]).unwrap();
  atlas.finish(Outcome::Accepted);
  let pinned = atlas.resident[&key(1)].slot;
  let first_pass = [(key(3), full), (key(3), full)];
  let last_pass = [(key(1), full), (key(3), full)];
  atlas.plan(first_pass.into_iter().chain(last_pass)).unwrap();
  assert_eq!(atlas.misses().len(), 1);
  assert_eq!(atlas.misses()[0].instance, 0);
  assert_eq!(atlas.slot(key(1)), Some(pinned));
  assert_eq!(atlas.slot(key(3)).unwrap().page, 1);
  assert_eq!(atlas.evicted, [key(2)]);
  atlas.finish(Outcome::Accepted);

  // Touch page zero alone so that recency now outranks the page tie break.
  atlas.plan([(key(1), full)]).unwrap();
  assert!(atlas.misses().is_empty());
  atlas.finish(Outcome::Accepted);
  atlas.plan([(key(4), full)]).unwrap();
  assert_eq!(atlas.evicted, [key(3)]);
  atlas.finish(Outcome::Accepted);
  assert_eq!(atlas.resident[&key(1)].slot, pinned);
}

/// Confirms that two released adjacent squares form one wider rectangle.
///
/// # Panics
/// Panics on a moved pinned slot, bad coalescing or inconsistent dimensions.
#[test]
fn combines_released_neighbors_for_a_wider_glyph() {
  let mut atlas = Atlas::new(1);
  let square = [510; 2];
  let wide = [1022, 510];
  atlas
    .plan((1..=4).map(|identity| (key(identity), square)))
    .unwrap();
  atlas.finish(Outcome::Accepted);
  let original = atlas.resident.clone();
  assert!(atlas.plan([(key(5), wide), (key(5), square)]).is_err());
  assert!(atlas.plan([(key(1), wide)]).is_err());
  assert_eq!(atlas.resident, original);

  atlas
    .plan([(key(5), wide), (key(3), square), (key(4), square)])
    .unwrap();
  assert_eq!(atlas.evicted, [key(1), key(2)]);
  assert_eq!(atlas.slot(key(5)).unwrap().origin(), [0, 0]);
  assert_eq!(atlas.slot(key(5)).unwrap().size(), [1024, 512]);
  atlas.finish(Outcome::Accepted);
  for identity in [3, 4] {
    assert_eq!(
      atlas.resident[&key(identity)].slot,
      original[&key(identity)].slot
    );
  }
}

/// Ensures rejected lists preserve free space, mappings, and eviction order.
///
/// # Panics
/// Panics on leaked pins, lost slots or a failed smaller retry.
#[test]
fn rejects_oversized_lists_without_disturbing_residency() {
  let mut atlas = Atlas::new(2);
  let full = [1022; 2];
  atlas.plan([(key(1), full), (key(2), full)]).unwrap();
  atlas.finish(Outcome::Accepted);
  let pages = atlas.pages.clone();
  let resident = atlas.resident.clone();
  let clock = atlas.clock;

  for size in [[0, 1], [1, 1023], [u32::MAX, 1], full] {
    assert!(atlas
      .plan([(key(3), full), (key(1), full), (key(4), size)])
      .is_err());
    assert_eq!(atlas.pages, pages);
    assert_eq!(atlas.resident, resident);
    assert_eq!(atlas.clock, clock);
    assert!(atlas.requested.is_empty());
    assert!(atlas.misses().is_empty());
    assert!(atlas.evicted.is_empty());
  }
  atlas.plan([(key(3), full)]).unwrap();
  assert_eq!(atlas.evicted, [key(1)]);
  atlas.finish(Outcome::Unwritten);
  assert_eq!(atlas.resident, resident);
  atlas.plan([(key(1), full), (key(2), full)]).unwrap();
  assert!(atlas.misses().is_empty());
  atlas.finish(Outcome::Accepted);
}

/// Exercises partial overwrite recovery independently of submission success.
///
/// # Panics
/// Panics on a stale hit, lost untouched page or a failed regeneration.
#[test]
fn abandons_uncertain_slots_after_writes() {
  let mut atlas = Atlas::new(2);
  let full = [1022; 2];
  atlas.plan([(key(1), full), (key(2), full)]).unwrap();
  atlas.finish(Outcome::Accepted);
  atlas.plan([(key(3), full)]).unwrap();
  let replacement = atlas.slot(key(3));
  atlas.finish(Outcome::Uncertain { attempted: 1 });
  assert!(!atlas.resident.contains_key(&key(1)));
  assert!(!atlas.resident.contains_key(&key(3)));
  atlas.plan([(key(2), full), (key(1), full)]).unwrap();
  assert_eq!(atlas.misses().len(), 1);
  assert_eq!(atlas.misses()[0].instance, 1);
  assert_eq!(atlas.slot(key(1)), replacement);
  atlas.finish(Outcome::Accepted);
}

/// Checks the key generation policy over zoom, size, placement and color.
///
/// # Panics
/// Panics on incorrect rounding, a misplaced new key or unnecessary generation.
#[cfg(lambda_text_fixtures)]
#[test]
fn reuses_fields_and_only_generates_a_missing_bitmap_size_once() {
  let font = Font::from_bytes(font_fixture!("latin-variable.ttf")).unwrap();
  let layout = TextLayoutBuilder::new(&FontFamily::new(&font), 16.0)
    .build("A")
    .unwrap();
  let viewport = ViewportBuilder::new().build(800, 600);
  let mut camera = Camera2DBuilder::new()
    .with_zoom(2.0)
    .build(&viewport)
    .unwrap();
  let source = Some((1, 34));
  let screen = TextDraw::screen(&layout, [0.25, 1.0]).projection().unwrap();
  let anchored = TextDraw::anchored(&layout, &camera, [10.0, 11.0])
    .with_tint([0.3; 4])
    .with_clip(&viewport);
  let first = ImageKey::new(&screen, source, 16.5).unwrap();
  assert_eq!(first.generation, Generation::Bitmap(17));
  assert_eq!(
    first,
    ImageKey::new(&anchored.projection().unwrap(), source, 16.5).unwrap()
  );
  assert_ne!(first, ImageKey::new(&screen, None, 16.5).unwrap());
  assert_ne!(first, ImageKey::new(&screen, Some((1, 35)), 16.5).unwrap());
  assert_ne!(first, ImageKey::new(&screen, Some((2, 34)), 16.5).unwrap());
  assert_eq!(
    ImageKey::new(&screen, source, 0.1).unwrap().generation,
    Generation::Bitmap(1)
  );
  assert!(ImageKey::new(&screen, source, f32::MAX).is_err());

  let world = TextDraw::world(&layout, &camera, [3.0, 1.0]);
  let field =
    ImageKey::new(&world.projection().unwrap(), source, 16.5).unwrap();
  let bitmap = world.with_technique(TextTechnique::Bitmap);
  let second =
    ImageKey::new(&bitmap.projection().unwrap(), source, 16.5).unwrap();
  assert_eq!(second.generation, Generation::Bitmap(33));
  camera.set_zoom(4.0).unwrap();
  camera.set_rotation_in_turns(0.125).unwrap();
  let moved = TextDraw::world(&layout, &camera, [-8.0, 0.0]).with_scale(0.75);
  assert_eq!(
    field,
    ImageKey::new(&moved.projection().unwrap(), source, 128.0).unwrap()
  );
  assert_ne!(field, second);

  let mut atlas = Atlas::new(1);
  atlas.plan([(first, [11, 13])]).unwrap();
  atlas.finish(Outcome::Accepted);
  for (image, misses) in
    [(first, 0), (first, 0), (second, 1), (first, 0), (second, 0)]
  {
    let size = if image == first { [11, 13] } else { [22, 25] };
    atlas.plan([(image, size); 3]).unwrap();
    assert_eq!(atlas.misses().len(), misses);
    atlas.finish(Outcome::Accepted);
  }
}

/// Verifies bounded storage after many reloads of a discarded font.
///
/// # Panics
/// Panics if numeric keys retain handles, pages grow or old identities leak.
#[test]
fn reclaims_old_font_identities_with_bounded_metadata() {
  assert!(!std::mem::needs_drop::<ImageKey>());
  let mut atlas = Atlas::new(2);
  for identity in 0..2000 {
    atlas.plan([(key(identity), [510; 2])]).unwrap();
    atlas.finish(Outcome::Accepted);
    assert!(atlas.page_count() <= 2);
    assert!(atlas.resident.len() <= 8);
    assert!(atlas.resident.keys().all(|stored| {
      return stored.source.unwrap().0 + 8 > identity;
    }));
    assert!(atlas.candidates.capacity() <= 16);
  }
}

/// Ensures a failed wide upload invalidates every overlapped slot but
/// preserves two adjacent slots tentatively reserved for the next upload.
///
/// # Panics
/// Fails on stale pixels or unnecessary eviction across an exact edge.
#[test]
fn keeps_unwritten_neighbors_on_a_partially_updated_page() {
  let mut atlas = Atlas::new(1);
  let square = [510; 2];
  let wide = [1022, 510];
  atlas
    .plan((1..=4).map(|identity| (key(identity), square)))
    .unwrap();
  atlas.finish(Outcome::Accepted);
  let original = atlas.resident.clone();
  atlas.plan([(key(5), wide), (key(6), wide)]).unwrap();
  assert_eq!(atlas.evicted.len(), 4);
  atlas.finish(Outcome::Uncertain { attempted: 1 });
  assert_eq!(atlas.resident.len(), 2);
  for identity in [3, 4] {
    assert_eq!(atlas.resident[&key(identity)], original[&key(identity)]);
  }
  atlas
    .plan((1..=4).map(|identity| (key(identity), square)))
    .unwrap();
  assert_eq!(atlas.misses().len(), 2);
  assert_eq!(atlas.misses()[0].instance, 0);
  assert_eq!(atlas.misses()[1].instance, 1);
  atlas.finish(Outcome::Accepted);
}

/// Times failed reservations on checkerboards of increasing density.
///
/// Every other slot stays pinned. The request needs two adjacent slots,
/// so every unpinned slot must be considered before rejection. Run with
/// `--release -- --nocapture` for local comparisons on the same machine.
///
/// # Panics
/// Fails if the allocator moves a pin, accepts a noncontiguous area,
/// or changes the accepted page after a rejected reservation.
#[test]
fn benchmarks_fragmented_page_rejection() {
  for edge in [32, 16, 8] {
    let mut atlas = Atlas::new(1);
    let side = EDGE / edge;
    let count = side * side;
    let square = [edge - 2; 2];
    atlas
      .plan((0..count).map(|index| (key(u64::from(index)), square)))
      .unwrap();
    atlas.finish(Outcome::Accepted);
    let pinned: Vec<_> = atlas
      .resident
      .iter()
      .filter_map(|(identity, item)| {
        let [left, top] = item.slot.origin();
        return ((left / edge + top / edge) % 2 == 0)
          .then_some((*identity, square));
      })
      .collect();
    assert_eq!(pinned.len(), count as usize / 2);
    let before = atlas.resident.clone();
    let wide = (key(u64::from(count)), [2 * edge - 2, edge - 2]);
    let mut samples = [std::time::Duration::ZERO; 5];
    for elapsed in &mut samples {
      let start = std::time::Instant::now();
      assert!(atlas.plan(pinned.iter().copied().chain([wide])).is_err());
      *elapsed = start.elapsed();
      assert_eq!(atlas.resident, before);
    }
    samples.sort_unstable();
    eprintln!(
      "{count} fragmented slots, median rejection {:?}",
      samples[2]
    );
  }
}

/// Times recovery for a full page after all but one transfer were attempted.
///
/// # Panics
/// Fails if any potentially overwritten image survives or the untouched
/// final mapping is lost. The last attempted write shares an exact edge
/// and a mask word with that mapping.
#[test]
fn recovers_a_large_partial_replacement() {
  let mut atlas = Atlas::new(1);
  let slots = 4096;
  let mut samples = [std::time::Duration::ZERO; 5];
  for elapsed in &mut samples {
    atlas
      .plan((0..slots).map(|index| (key(index), [14; 2])))
      .unwrap();
    atlas.finish(Outcome::Accepted);
    atlas
      .plan((slots..2 * slots).map(|index| (key(index), [14; 2])))
      .unwrap();
    let untouched = atlas.slot(key(2 * slots - 1)).unwrap();
    let start = std::time::Instant::now();
    atlas.finish(Outcome::Uncertain {
      attempted: slots as usize - 1,
    });
    *elapsed = start.elapsed();
    assert_eq!(atlas.resident.len(), 1);
    assert_eq!(atlas.resident.values().next().unwrap().slot, untouched);
  }
  samples.sort_unstable();
  eprintln!("4096 slots, median recovery {:?}", samples[2]);
}

/// Compares unaligned mask edges to independent texel coordinates.
///
/// # Panics
/// Fails if a shared word alters a neighbor or crosses the end of a row.
#[test]
fn masks_exact_padded_texels_across_word_boundaries() {
  for (left, width) in [(0, 64), (60, 4), (61, 79), (1021, 3), (0, EDGE)] {
    let slot = Slot {
      page: 0,
      area: Rectangle {
        origin: [left, EDGE - 3],
        size: [width, 3],
      },
    };
    let mut marked = vec![0u64; (EDGE * EDGE / u64::BITS) as usize];
    for (index, mask) in slot.words() {
      marked[index] |= mask;
    }
    for row in EDGE - 4..EDGE {
      for column in 0..EDGE {
        let index = row * EDGE + column;
        let word = marked[(index / u64::BITS) as usize];
        assert_eq!(
          word & (1 << (index % u64::BITS)) != 0,
          row >= EDGE - 3 && (left..left + width).contains(&column)
        );
      }
    }
  }
}
