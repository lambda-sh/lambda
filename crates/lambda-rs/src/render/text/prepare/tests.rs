//! Headless checks of list preparation before encoding or page writes.

use super::*;
use crate::{
  render::{
    camera::Camera2DBuilder,
    viewport::ViewportBuilder,
    RenderContextBuilder,
  },
  runtimes::application::ApplicationRuntimeBuilder,
  text::{
    Font,
    FontFamily,
    TextLayout,
    TextLayoutBuilder,
  },
};

/// Limits of a simulated device with room for all default instances.
const DEVICE: (u32, u64) = (8192, 256 * PAGE_BYTES);

/// Shapes the pinned Latin fixture at a known logical size.
///
/// # Arguments
/// - `text` - Visible source string.
/// - `size` - Logical pixels per em.
///
/// # Returns
/// A retained label with reproducible bearings and advances.
///
/// # Panics
/// Panics if loading or shaping the fixture fails.
fn label(text: &str, size: f32) -> TextLayout {
  let face = Font::from_bytes(include_bytes!(
    "../../../../assets/fonts/latin-variable.ttf"
  ))
  .unwrap();
  return TextLayoutBuilder::new(&FontFamily::new(&face), size)
    .build(text)
    .unwrap();
}

/// Records the supplied draws in their original painter's order.
///
/// # Arguments
/// - `draws` - Immutable snapshots to include.
///
/// # Returns
/// A batch owning all placements.
fn batch(draws: impl IntoIterator<Item = TextDraw>) -> TextBatch {
  let mut batch = TextBatch::new();
  for draw in draws {
    batch.push(draw);
  }
  return batch;
}

/// Describes a color command with a matching target and scissor.
///
/// # Arguments
/// - `command` - Original list index.
/// - `viewport` - Active rectangle known to fit the test target.
/// - `batch` - Ordered labels at this list index.
///
/// # Returns
/// One borrowed preparation input.
fn input<'list>(
  command: usize,
  viewport: &'list Viewport,
  batch: &'list TextBatch,
) -> BatchInput<'list> {
  return BatchInput {
    command,
    target: [viewport.x + viewport.width, viewport.y + viewport.height],
    viewport,
    scissor: viewport,
    batch,
  };
}

/// Checks lazy validation, whole pages and host and hardware ceilings.
///
/// # Panics
/// Panics if construction allocates scratch early or accepts a bad budget.
#[test]
fn validates_builder_limits_only_on_first_use() {
  let mut defaults = RenderContextBuilder::new("defaults");
  assert_eq!(defaults.text.atlas_bytes, 16 * PAGE_BYTES);
  assert_eq!(defaults.text.max_instances, 65_536);
  assert!(defaults.text.storage.is_none());
  assert_eq!(size_of::<Instance>(), 60);
  let storage = defaults.text.prepare(DEVICE).unwrap();
  assert_eq!(storage.atlas.page_count(), 0);
  assert_eq!(storage.instances.capacity(), 0);

  let _runtime = ApplicationRuntimeBuilder::new("test")
    .with_renderer_configured_as(|builder| {
      let builder = builder
        .with_text_limits(0, 0)
        .with_text_limits(2 * PAGE_BYTES - 1, 3);
      assert_eq!(builder.text.atlas_bytes / PAGE_BYTES, 1);
      assert_eq!(builder.text.max_instances, 3);
      assert!(builder.text.storage.is_none());
      return builder;
    });
  for (budget, count, device) in [
    (PAGE_BYTES - 1, 1, DEVICE),
    (u64::MAX, 1, DEVICE),
    (PAGE_BYTES, 0, DEVICE),
    (PAGE_BYTES, u32::MAX, DEVICE),
    (PAGE_BYTES, 1, (1023, 60)),
    (PAGE_BYTES, 2, (1024, 119)),
  ] {
    let mut state = State::new(budget, count);
    assert!(state.prepare(device).is_err());
    assert!(state.storage.is_none());
  }
  let mut exact = State::new(PAGE_BYTES, 2);
  assert!(exact.prepare((1024, 120)).is_ok());
}

/// Reconstructs the right edge from the bytes destined for the shader.
///
/// # Arguments
/// - `instance` - Axis-aligned quad in a 64-pixel viewport at the origin.
///
/// # Returns
/// Right edge in physical pixels before clipping.
fn right_edge(instance: &Instance) -> f32 {
  return (instance[0][0] + instance[0][1] + 1.0) * 32.0;
}

/// Verifies the approved fractional-size rule on both sides of a rounding tie.
///
/// # Panics
/// Panics on a cache request for invisible ink, a rounded pen or an unscaled
/// bitmap bearing, width or height.
#[test]
fn scales_the_raster_back_before_culling_and_encoding() {
  let mut state = State::default();
  let storage = state.prepare(DEVICE).unwrap();
  let viewport = ViewportBuilder::new().build(64, 64);
  for (size, raster, width, height) in [(20.49, 20, 13, 15), (20.5, 21, 14, 16)]
  {
    let layout = label("A", size);
    let draw = TextDraw::screen(&layout, [0.25, 0.0]);
    let clipped = batch([draw.clone().with_clip(
      &ViewportBuilder::new().with_coordinates(14, 0).build(50, 64),
    )]);
    storage.plan([input(1, &viewport, &clipped)]).unwrap();
    assert!(storage.instances.is_empty());
    assert!(storage.atlas.misses().is_empty());
    assert_eq!(storage.atlas.page_count(), 0);
    storage.finish(Outcome::Unwritten);

    let visible = batch([draw.with_clip(
      &ViewportBuilder::new().with_coordinates(13, 0).build(51, 64),
    )]);
    storage.plan([input(1, &viewport, &visible)]).unwrap();
    assert_eq!(storage.instances.len(), 1);
    assert_eq!(
      storage.visible[0].key.generation,
      Generation::Bitmap(raster)
    );
    assert_eq!(storage.visible[0].size, [width, height]);
    let instance = &storage.instances[0];
    let factor = size / raster as f32;
    let expected = 0.25 + width as f32 * factor;
    assert!((right_edge(instance) - expected).abs() < 0.0001);
    let top = (1.0 - instance[1][0]) * 32.0;
    let baseline = layout.lines()[0].baseline;
    assert!((top - (baseline - height as f32 * factor)).abs() < 0.0001);
    assert_eq!(instance[2][0], 1.0 / 1024.0);
    storage.finish(Outcome::Unwritten);
  }
}

/// Checks spread, whitespace, a half-open scissor and a clip outside the target.
///
/// # Panics
/// Panics if an empty draw costs an instance or the field margin is culled.
#[test]
fn includes_distance_spread_and_ignores_spacing_and_empty_intersections() {
  let viewport = ViewportBuilder::new().build(64, 64);
  let mut scissor = ViewportBuilder::new().with_coordinates(14, 0).build(8, 64);
  let layout = label("A", 20.5);
  let draw = TextDraw::screen(&layout, [0.25, 0.0]);
  let field = draw.clone().with_technique(TextTechnique::Sdf);
  let clipped = field
    .clone()
    .with_clip(&ViewportBuilder::new().build(14, 64));
  let draws = batch([
    TextDraw::screen(&label(" \t ", 16.0), [0.0; 2]),
    draw,
    clipped,
    field,
    TextDraw::screen(&label("A", 2048.0), [65.0, -720.0]),
  ]);
  let mut state = State::new(PAGE_BYTES, 1);
  let storage = state.prepare(DEVICE).unwrap();
  storage
    .plan([BatchInput {
      scissor: &scissor,
      ..input(5, &viewport, &draws)
    }])
    .unwrap();
  assert_eq!(storage.runs.len(), 1);
  assert_eq!(storage.runs[0].technique, TextTechnique::Sdf);
  assert_eq!(storage.runs[0].clip.start, [14, 0]);
  assert_eq!(storage.runs[0].clip.end, [22, 64]);
  assert_eq!(storage.instances.len(), 1);
  assert_eq!(storage.atlas.misses().len(), 1);
  assert!(matches!(storage.visible[0].source, GlyphSource::Face(_, _)));
  storage.finish(Outcome::Accepted);
  scissor.x = u32::MAX;
  storage
    .plan([BatchInput {
      scissor: &scissor,
      ..input(5, &viewport, &draws)
    }])
    .unwrap();
  assert!(storage.runs.is_empty());
  assert!(storage.instances.is_empty());
  storage.finish(Outcome::Accepted);
}

/// Compares rotated intersection with known points around a diamond.
///
/// # Panics
/// Panics if a bounding-box corner or edge-only contact counts as visible.
#[test]
fn rejects_clips_in_empty_corners_of_rotated_quads() {
  let quad = [[10.0, 0.0], [20.0, 10.0], [0.0, 10.0]];
  let clip = |end| Clip { start: [0, 0], end };
  assert!(!clip([2, 2]).overlaps(quad));
  assert!(!clip([5, 5]).overlaps(quad));
  assert!(clip([6, 5]).overlaps(quad));
}

/// Checks order, per-view ranges, tint and one shared image across commands.
///
/// # Panics
/// Panics on incorrect viewport conversion, color or cross-command merging.
#[test]
fn keeps_views_disjoint_and_combines_only_compatible_neighbors() {
  let layout = label("A", 16.0)
    .recolored(0..1, [0.5, 0.25, 1.0, 0.75])
    .unwrap();
  let first = ViewportBuilder::new().build(64, 64);
  let second = ViewportBuilder::new()
    .with_coordinates(100, 50)
    .build(64, 64);
  let draw = TextDraw::screen(&layout, [0.25, 0.0]).with_tint([0.5; 4]);
  let mut clip = ViewportBuilder::new().build(32, 64);
  clip.min_depth = f32::NAN;
  let draws = batch([
    draw.clone(),
    draw.clone(),
    draw.clone().with_clip(&clip),
    draw.clone().with_technique(TextTechnique::Sdf),
    draw,
  ]);
  let inset = batch([TextDraw::screen(&layout, [108.25, 50.0])]);
  let mut state = State::default();
  let storage = state.prepare(DEVICE).unwrap();
  storage
    .plan([input(1, &first, &draws), input(7, &second, &inset)])
    .unwrap();
  assert_eq!(storage.instances.len(), 6);
  assert_eq!(storage.atlas.misses().len(), 2);
  assert_eq!(storage.runs.len(), 5);
  assert_eq!(storage.runs[0].instances, 0..2);
  assert_eq!(storage.runs[4].instances, 5..6);
  assert_eq!(storage.runs[4].command, 7);
  assert_eq!(storage.instances[0][4], [0.25, 0.125, 0.5]);
  assert_eq!(storage.instances[0][3][1], 0.375);
  assert_eq!(
    storage.instances[5][0][0] - storage.instances[0][0][0],
    0.25
  );
  assert_eq!(storage.instances[0][2], storage.instances[5][2]);
  storage.finish(Outcome::Accepted);
  assert!(storage.visible.is_empty());
}

/// Exercises whole-list rollback for invalid geometry, limits and draw state.
///
/// # Panics
/// Panics on an accepted invalid input, stale reservations or lost warm hits.
#[test]
fn rejects_invalid_lists_and_retries_without_disturbing_warm_images() {
  let viewport = ViewportBuilder::new().build(64, 64);
  let other = ViewportBuilder::new().with_coordinates(1, 0).build(64, 64);
  let camera = Camera2DBuilder::new().build(&other).unwrap();
  let layout = label("A", 16.0);
  let draw = TextDraw::screen(&layout, [0.0; 2]);
  let valid = batch([draw.clone()]);
  let mut state = State::new(PAGE_BYTES, 1);
  let storage = state.prepare(DEVICE).unwrap();
  storage.plan([input(0, &viewport, &valid)]).unwrap();
  let key = storage.visible[0].key;
  let slot = storage.atlas.slot(key).unwrap();
  storage.finish(Outcome::Accepted);
  let oversized = batch([TextDraw::screen(&label("A", 2048.0), [0.0, -720.0])]);
  let error = storage.plan([input(8, &viewport, &oversized)]).unwrap_err();
  assert!(error.contains("padded image"), "{error}");
  assert!(storage.atlas.misses().is_empty());
  for invalid in [
    draw.clone(),
    draw.clone().with_scale(0.0),
    draw.clone().with_tint([f32::NAN; 4]),
    draw.clone().with_tint([1.1; 4]),
    TextDraw::world(&layout, &camera, [0.0; 2]),
    TextDraw::anchored(&layout, &camera, [0.0; 2]),
    draw.with_scale(f32::MAX),
  ] {
    let bad = batch([invalid]);
    let error = storage
      .plan([input(0, &viewport, &valid), input(9, &viewport, &bad)])
      .unwrap_err();
    assert!(error.contains("command 9, draw 0"), "{error}");
    assert!(storage.instances.is_empty());
    assert!(storage.runs.is_empty());
    assert!(storage.atlas.misses().is_empty());
    storage.plan([input(1, &viewport, &valid)]).unwrap();
    assert!(storage.atlas.misses().is_empty());
    assert_eq!(storage.atlas.slot(key), Some(slot));
    storage.finish(Outcome::Accepted);
  }
  assert!(storage
    .plan([BatchInput {
      target: [63, 64],
      ..input(3, &viewport, &valid)
    }])
    .is_err());
}
