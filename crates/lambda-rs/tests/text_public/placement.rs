//! Physical placement and picking using the public camera and text APIs.

use lambda::{
  render::{
    camera::Camera2DBuilder,
    text::{
      TextDraw,
      TextTechnique,
    },
    viewport::ViewportBuilder,
  },
  text::{
    Font,
    FontFamily,
    TextError,
    TextLayout,
    TextLayoutBuilder,
  },
};

/// Creates a retained label with a ligature and fractional caret positions.
///
/// # Returns
/// An immutable layout that is independent of the test cameras.
///
/// # Panics
/// Panics if the pinned face or layout is invalid.
fn label() -> TextLayout {
  let font = Font::from_bytes(font_fixture!("latin-variable.ttf")).unwrap();
  return TextLayoutBuilder::new(&FontFamily::new(&font), 16.0)
    .build("office")
    .unwrap();
}

/// Checks both directions against independent coordinates.
///
/// # Arguments
/// - `draw` - Snapshot to project and invert.
/// - `local` - Reference position in logical pixels.
/// - `target` - Reference position in physical target pixels.
///
/// # Panics
/// Panics on transform failure or at least 0.01 pixel of deviation.
fn check(draw: &TextDraw, local: [f32; 2], target: [f64; 2]) {
  let projected = draw.to_target(local).unwrap();
  let picked = draw.to_local(target).unwrap();
  for axis in 0..2 {
    assert!(
      (projected[axis] - target[axis]).abs() < 0.01,
      "{projected:?}"
    );
    assert!((picked[axis] - local[axis]).abs() < 0.01, "{picked:?}");
  }
}

/// Uses a quarter turn so projected offsets can be checked by swapping axes.
///
/// # Panics
/// Panics if the vertical sign, camera snapshot or viewport offset changes.
#[test]
fn keeps_screen_and_anchored_labels_upright_and_rotates_world_text() {
  let layout = label();
  let viewport = ViewportBuilder::new()
    .with_coordinates(41, 29)
    .build(801, 601);
  let mut camera = Camera2DBuilder::new()
    .with_position(10.0, 5.0)
    .with_rotation_in_turns(0.25)
    .with_zoom(4.0)
    .build(&viewport)
    .unwrap();
  let screen = TextDraw::screen(&layout, [12.25, 18.5]).with_scale(2.0);
  let anchored =
    TextDraw::anchored(&layout, &camera, [12.0, 4.0]).with_scale(2.0);
  let world = TextDraw::world(&layout, &camera, [12.0, 4.0]).with_scale(0.5);

  // Target center (441.5, 329.5) plus the rotated anchor offset (-4, 8).
  check(&world, [0.0; 2], [437.5, 337.5]);
  camera
    .set_viewport(&ViewportBuilder::new().build(700, 500))
    .unwrap();
  camera.set_rotation_in_turns(0.0).unwrap();
  camera.set_position(12.0, 4.0).unwrap();
  camera.set_zoom(2.0).unwrap();

  let local = [2.25, 3.5];
  check(&screen, local, [16.75, 25.5]);
  check(&anchored, local, [442.0, 344.5]);
  check(&world, local, [430.5, 342.0]);
  let resized = TextDraw::world(&layout, &camera, [12.0, 4.0]);
  check(&resized, local, [354.5, 257.0]);
}

/// Checks picking through a rotated layout after dragging outside a clip.
///
/// # Panics
/// Panics on clamping, altered geometry or lost fractional coordinates.
#[test]
fn picks_the_same_caret_after_technique_and_clip_changes() {
  let layout = label();
  let camera = Camera2DBuilder::new()
    .with_rotation_in_turns(0.125)
    .with_zoom(3.25)
    .build(&ViewportBuilder::new().build(801, 601))
    .unwrap();
  let world = TextDraw::world(&layout, &camera, [3.25, -1.0]).with_scale(0.25);
  let clip = ViewportBuilder::new().build(2, 2);
  let local = [17.5, 7.25];
  let target = world.to_target(local).unwrap();
  assert!(target[0] > 2.0 && target[1] > 2.0);
  let expected = layout.hit_test(local).unwrap();
  for technique in [
    TextTechnique::Auto,
    TextTechnique::Bitmap,
    TextTechnique::Sdf,
  ] {
    let draw = world.clone().with_clip(&clip).with_technique(technique);
    check(&draw, local, target);
    let picked = draw.to_local(target).unwrap();
    assert_eq!(layout.hit_test(picked).unwrap(), expected);
    check(
      &draw,
      [-7.25, -0.125],
      world.to_target([-7.25, -0.125]).unwrap(),
    );
  }
}

/// Verifies that the API rejects invalid coordinates before returning a point.
///
/// # Panics
/// Panics if scale, origin or conversion overflow produces a usable result.
#[test]
fn rejects_nonfinite_and_unrepresentable_coordinates() {
  let layout = label();
  let camera = Camera2DBuilder::new()
    .build(&ViewportBuilder::new().build(640, 480))
    .unwrap();
  let screen = TextDraw::screen(&layout, [0.0; 2]);
  for value in [0.0, -1.0, f32::NAN, f32::INFINITY] {
    let draw = screen.clone().with_scale(value);
    assert!(matches!(
      draw.to_target([0.0; 2]),
      Err(TextError::InvalidGeometry { field: "scale", .. })
    ));
    assert!(draw.to_local([0.0; 2]).is_err());
  }
  let invalid = TextDraw::anchored(&layout, &camera, [f32::NAN, 0.0]);
  assert!(invalid.to_target([0.0; 2]).is_err());
  assert!(invalid.to_local([0.0; 2]).is_err());
  assert!(screen.to_target([f32::INFINITY, 0.0]).is_err());
  assert!(screen.to_local([f64::NAN, 0.0]).is_err());
  assert!(screen.to_local([f64::MAX, 0.0]).is_err());
  let world = TextDraw::world(&layout, &camera, [0.0; 2]).with_scale(f32::MAX);
  assert!(world.to_target([2.0, 2.0]).is_err());
  assert!(world.to_local([f64::MAX, 0.0]).is_err());
}

/// Verifies small offsets survive projection and picking far from the origin.
///
/// # Panics
/// Panics if a short label collapses at high zoom or rotates incorrectly.
#[test]
fn keeps_world_offsets_relative_to_a_distant_anchor() {
  let anchor = [1_000_000.0, -1_000_000.0];
  for (turns, target) in [(0.0, [336.0, 244.5]), (0.25, [315.5, 256.0])] {
    let camera = Camera2DBuilder::new()
      .with_position(anchor[0], anchor[1])
      .with_zoom(1000.0)
      .with_rotation_in_turns(turns)
      .build(&ViewportBuilder::new().build(640, 480))
      .unwrap();
    let world = TextDraw::world(&label(), &camera, anchor).with_scale(0.001);
    check(&world, [16.0, 4.5], target);
  }
}
