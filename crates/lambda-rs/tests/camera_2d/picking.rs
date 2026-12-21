//! Compare physical cursor samples with independent vertex projection.

use super::{
  Camera,
  Camera2D,
  Camera2DBuilder,
  Camera2DError,
  ViewportBuilder,
};

/// Emulates a vertex shader and the viewport transform without calling
/// either point conversion.
///
/// # Arguments
/// - `camera`: View used by the draw.
/// - `world`: Vertex on the picking plane.
///
/// # Returns
/// The projected vertex in physical target pixels.
fn project_vertex(camera: &impl Camera, world: [f32; 2]) -> [f64; 2] {
  let position = [world[0], world[1], 0.0, 1.0];
  let clip = camera.view_projection_matrix().map(|row| {
    return row
      .iter()
      .zip(position)
      .map(|(coefficient, coordinate)| coefficient * coordinate)
      .sum::<f32>();
  });
  let viewport = camera.viewport();
  let horizontal = f64::from(clip[0] / clip[3]);
  let vertical = f64::from(clip[1] / clip[3]);

  return [
    f64::from(viewport.x)
      + (horizontal + 1.0) * f64::from(viewport.width) / 2.0,
    f64::from(viewport.y) + (1.0 - vertical) * f64::from(viewport.height) / 2.0,
  ];
}

/// Compares both round trips, the analytic map, and the shader path.
///
/// # Arguments
/// - `camera`: View shared by rendering and picking.
/// - `world`: Expected point in world units.
/// - `screen`: Expected physical target pixel.
///
/// # Panics
/// Panics on conversion errors or a mismatch beyond the fixture tolerances.
fn assert_mapping(camera: &Camera2D, world: [f32; 2], screen: [f64; 2]) {
  let picked = camera.screen_to_world(screen).unwrap();
  let projected = camera.world_to_screen(world).unwrap();

  for sample in [
    projected,
    project_vertex(camera, world),
    camera.world_to_screen(picked).unwrap(),
  ] {
    for (actual, expected) in sample.into_iter().zip(screen) {
      assert!(
        (actual - expected).abs() <= 1e-3,
        "{sample:?} vs {screen:?}"
      );
    }
  }
  for sample in [picked, camera.screen_to_world(projected).unwrap()] {
    for (actual, expected) in sample.into_iter().zip(world) {
      assert!((actual - expected).abs() <= 1e-4, "{sample:?} vs {world:?}");
    }
  }
}

/// The offset enters once and a positive quarter turn moves right down.
#[test]
fn reference_points_follow_each_edit() {
  let mut viewport = ViewportBuilder::new()
    .with_coordinates(100, 50)
    .build(800, 600);
  let mut camera = Camera2DBuilder::new()
    .with_position(10.0, 5.0)
    .with_zoom(32.0)
    .build(&viewport)
    .unwrap();
  assert_mapping(&camera, [10.0, 5.0], [500.0, 350.0]);
  assert_mapping(&camera, [11.0, 6.0], [532.0, 318.0]);

  camera.set_rotation_in_turns(0.25).unwrap();
  assert_mapping(&camera, [11.0, 5.0], [500.0, 382.0]);
  assert_mapping(&camera, [10.0, 6.0], [532.0, 350.0]);
  camera.set_zoom(64.0).unwrap();
  assert_mapping(&camera, [11.0, 5.0], [500.0, 414.0]);
  assert_mapping(&camera, [10.0, 6.0], [564.0, 350.0]);

  let other = camera.clone();
  viewport.x += 20;
  viewport.y += 30;
  camera.set_viewport(&viewport).unwrap();
  assert_mapping(&camera, [11.0, 5.0], [520.0, 444.0]);
  assert_mapping(&other, [11.0, 5.0], [500.0, 414.0]);
  viewport.min_depth = 0.1;
  viewport.max_depth = 0.9;
  camera.set_viewport(&viewport).unwrap();
  assert_mapping(&camera, [11.0, 5.0], [520.0, 444.0]);
  camera.set_position(11.0, 5.0).unwrap();
  assert_mapping(&camera, [11.0, 5.0], [520.0, 380.0]);
}

/// Fractional cursor samples straddle all four rotated view boundaries.
/// The GPU calculation must agree even outside the scissor.
#[test]
fn rotated_edges_allow_unclamped_subpixel_picks() {
  let viewport = ViewportBuilder::new()
    .with_coordinates(100, 50)
    .build(801, 601);
  let camera = Camera2DBuilder::new()
    .with_position(10.0, 5.0)
    .with_rotation_in_turns(0.125)
    .with_zoom(23.75)
    .build(&viewport)
    .unwrap();
  assert_mapping(&camera, [10.0, 5.0], [500.5, 350.5]);

  for offset in [-0.25, 0.0, 0.25] {
    for screen in [
      [100.0 + offset, 350.5],
      [901.0 + offset, 350.5],
      [500.5, 50.0 + offset],
      [500.5, 651.0 + offset],
    ] {
      let world = camera.screen_to_world(screen).unwrap();
      assert_mapping(&camera, world, screen);
    }
  }
}

/// A sprite whose center is outside the viewport still overlaps its
/// right edge by five pixels. The camera preserves the projected corners.
#[test]
fn sprite_crossing_the_right_edge_keeps_its_projected_width() {
  let viewport = ViewportBuilder::new()
    .with_coordinates(100, 50)
    .build(800, 600);
  let camera = Camera2DBuilder::new()
    .with_position(10.0, 5.0)
    .with_zoom(32.0)
    .build(&viewport)
    .unwrap();
  let right = f64::from(viewport.x + viewport.width);

  for height in [-10.0, 10.0] {
    let left_corner = [10.0 + 395.0 / 32.0, 5.0 + height / 32.0];
    let right_corner = [10.0 + 415.0 / 32.0, left_corner[1]];
    assert_mapping(&camera, left_corner, [895.0, 350.0 - f64::from(height)]);
    assert_mapping(&camera, right_corner, [915.0, 350.0 - f64::from(height)]);
    let left = camera.world_to_screen(left_corner).unwrap()[0];
    let end = camera.world_to_screen(right_corner).unwrap()[0];
    assert!((left + end) / 2.0 > right);
    assert_eq!(end.min(right) - left, 5.0);
  }
}

/// Rounding a large viewport origin to f32 would lose the cursor offset.
#[test]
fn large_target_coordinates_keep_fractional_pixels() {
  let viewport = ViewportBuilder::new()
    .with_coordinates(100_000_001, 0)
    .build(801, 601);
  let camera = Camera2DBuilder::new().build(&viewport).unwrap();
  assert_mapping(&camera, [0.25, 0.5], [100_000_401.75, 300.0]);
}

/// Invalid points preserve the input payload. An inverse overflowing
/// either f64 arithmetic or f32 storage leaves subsequent picks usable.
#[test]
fn failed_conversions_do_not_corrupt_the_view() {
  let viewport = ViewportBuilder::new().build(800, 600);
  let camera = Camera2DBuilder::new()
    .with_zoom(0.5)
    .build(&viewport)
    .unwrap();

  for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
    for point in [[invalid, 0.0], [0.0, invalid]] {
      let Err(Camera2DError::InvalidWorldPoint { world }) =
        camera.world_to_screen(point)
      else {
        panic!("expected a world point error");
      };
      assert_eq!(world.map(f32::to_bits), point.map(f32::to_bits));

      let cursor = point.map(f64::from);
      let Err(Camera2DError::InvalidScreenPoint { screen }) =
        camera.screen_to_world(cursor)
      else {
        panic!("expected a screen point error");
      };
      assert_eq!(screen.map(f64::to_bits), cursor.map(f64::to_bits));
    }
  }
  for screen in [[f64::MAX, 0.0], [0.0, -f64::from(f32::MAX)]] {
    assert_eq!(
      camera.screen_to_world(screen),
      Err(Camera2DError::WorldPointOutOfRange { screen })
    );
  }
  assert_mapping(&camera, [0.0, 0.0], [400.0, 300.0]);
}
