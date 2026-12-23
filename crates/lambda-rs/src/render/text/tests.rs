//! Snapshot ownership and image technique checks without a device.

use super::*;
use crate::{
  render::camera::Camera2DBuilder,
  text::{
    Font,
    FontFamily,
    TextLayoutBuilder,
  },
};

/// Builds a sample draw input with a distinctive diagnostic sentinel.
///
/// # Returns
/// A layout retaining the fixture and visible text.
///
/// # Panics
/// Panics if the fixture fails to load or shape.
fn layout() -> TextLayout {
  let font = Font::from_bytes(include_bytes!(
    "../../../assets/fonts/latin-variable.ttf"
  ))
  .unwrap();
  return TextLayoutBuilder::new(&FontFamily::new(&font), 16.0)
    .build("private label")
    .unwrap();
}

/// Confirms that clearing or appending after cloning preserves recorded data.
///
/// # Panics
/// Panics on an unnecessary copy, stale snapshot, lost capacity or leaked text.
#[test]
fn batch_shares_until_mutation_and_reuses_unique_capacity() {
  let draw = TextDraw::screen(&layout(), [1.5, 2.0]);
  let mut live = TextBatch::new();
  live.push(draw.clone());
  let saved = live.clone();
  assert!(Arc::ptr_eq(&live.draws, &saved.draws));

  live.push(draw);
  assert_eq!(saved.draws.len(), 1);
  assert_eq!(live.draws.len(), 2);
  let storage = live.draws.as_ptr();
  let capacity = live.draws.capacity();
  live.clear();
  assert!(live.draws.is_empty());
  assert_eq!(live.draws.as_ptr(), storage);
  assert_eq!(live.draws.capacity(), capacity);

  let mut shared = saved.clone();
  shared.clear();
  assert!(shared.draws.is_empty());
  assert_eq!(saved.draws.len(), 1);
  assert!(!format!("{saved:?}").contains("private label"));
}

/// Verifies automatic selection, override precedence and independent paint.
///
/// # Panics
/// Panics on a wrong technique or shared mutable clip or tint.
#[test]
fn resolves_modes_and_retains_independent_draw_settings() {
  let mut clip =
    crate::render::viewport::ViewportBuilder::new().build(800, 600);
  let camera = Camera2DBuilder::new().build(&clip).unwrap();
  let layout = layout();
  for draw in [
    TextDraw::screen(&layout, [0.0; 2]),
    TextDraw::anchored(&layout, &camera, [0.0; 2]),
    TextDraw::world(&layout, &camera, [0.0; 2]),
  ] {
    let expected = if matches!(draw.placement, Placement::World(_)) {
      TextTechnique::Sdf
    } else {
      TextTechnique::Bitmap
    };
    assert_eq!(draw.resolved_technique(), expected);
    for setting in [TextTechnique::Bitmap, TextTechnique::Sdf] {
      let changed = draw.clone().with_technique(setting);
      assert_eq!(changed.resolved_technique(), setting);
      assert_eq!(
        changed
          .with_technique(TextTechnique::Auto)
          .resolved_technique(),
        expected
      );
    }
  }
  let original = TextDraw::screen(&layout, [0.0; 2]);
  let changed = original.clone().with_clip(&clip).with_tint([0.5; 4]);
  clip.width = 30;
  let resized = changed.clone().with_clip(&clip);
  assert_eq!(resized.clip.unwrap().width, 30);
  assert_eq!(changed.clip.unwrap().width, 800);
  assert_eq!(changed.tint, [0.5; 4]);
  assert_eq!(original.tint, [1.0; 4]);
  assert!(original.clip.is_none());
}
