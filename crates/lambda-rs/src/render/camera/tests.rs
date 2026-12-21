//! Construction, projection, and validation of orthographic views.

use super::*;
use crate::render::viewport::ViewportBuilder;

/// The default view spans the viewport dimensions in world units and
/// preserves the full layer interval, including both endpoints.
#[test]
fn default_projection_maps_edges_and_preserves_depth() {
  let viewport = ViewportBuilder::new().build(800, 600);
  let camera = Camera2DBuilder::default().build(&viewport).unwrap();
  assert_eq!(camera.position(), [0.0, 0.0]);
  assert_eq!(camera.rotation_in_turns(), 0.0);
  assert_eq!(camera.zoom(), 1.0);
  assert_eq!(camera.view_matrix(), compute_view_matrix([0.0; 3]));

  let combined = camera.view_projection_matrix();
  for layer in [0.0, 0.5, 1.0] {
    for sign in [-1.0, 1.0] {
      let point = [sign * 400.0, -sign * 300.0, layer, 1.0];
      let clip = combined.map(|row| {
        return row.iter().zip(point).map(|(a, b)| a * b).sum::<f32>();
      });

      assert!((clip[0] - sign).abs() < 1e-5);
      assert!((clip[1] + sign).abs() < 1e-5);
      assert_eq!(clip[2], layer);
      assert_eq!(clip[3], 1.0);
    }
  }
}

/// Errors identify the first invalid final field in contract order.
#[test]
fn builder_reports_errors_in_order() {
  let empty = ViewportBuilder::new().build(0, 10);
  let viewport = ViewportBuilder::new().build(10, 10);
  let invalid = Camera2DBuilder::new()
    .with_zoom(-1.0)
    .with_rotation_in_turns(f32::INFINITY)
    .with_position(2.0, f32::NEG_INFINITY);

  assert_eq!(
    invalid.build(&empty).unwrap_err(),
    Camera2DError::EmptyViewport {
      width: 0,
      height: 10
    }
  );
  assert_eq!(
    invalid.build(&viewport).unwrap_err(),
    Camera2DError::InvalidPosition {
      position: [2.0, f32::NEG_INFINITY]
    }
  );

  let centered = invalid.with_position(0.0, 0.0);
  assert_eq!(
    centered.build(&viewport).unwrap_err(),
    Camera2DError::InvalidRotation {
      turns: f32::INFINITY
    }
  );
  let upright = centered.with_rotation_in_turns(0.0);
  assert_eq!(
    upright.build(&viewport).unwrap_err(),
    Camera2DError::InvalidZoom { zoom: -1.0 }
  );
  assert!(upright.with_zoom(1.0).build(&viewport).is_ok());
}

/// Ratios are checked after narrowing. Translation can also overflow
/// either while rotating the center or while applying projection.
#[test]
fn extreme_transforms_are_checked_before_publication() {
  let viewport = ViewportBuilder::new().build(4, 4);
  let builder = Camera2DBuilder::new();
  let mut camera = builder.with_zoom(f32::MAX).build(&viewport).unwrap();
  assert_eq!(camera.projection_matrix()[0][0], f32::MAX / 2.0);

  let narrow = ViewportBuilder::new().build(1, 4);
  let error = camera.set_viewport(&narrow).unwrap_err();
  assert_eq!(
    error,
    Camera2DError::UnrepresentableTransform {
      position: [0.0; 2],
      turns: 0.0,
      zoom: f32::MAX,
      width: 1,
      height: 4,
    }
  );
  assert_eq!(camera.viewport(), &viewport);

  for (position, turns, zoom) in [
    ([0.0; 2], 0.0, f32::MIN_POSITIVE),
    ([0.0; 2], 0.0, f32::from_bits(1)),
    ([f32::MAX; 2], 0.125, 1.0),
    ([f32::MAX, 0.0], 0.0, 4.0),
  ] {
    let candidate = builder
      .with_position(position[0], position[1])
      .with_rotation_in_turns(turns)
      .with_zoom(zoom);

    assert_eq!(
      candidate.build(&viewport).unwrap_err(),
      Camera2DError::UnrepresentableTransform {
        position,
        turns,
        zoom,
        width: 4,
        height: 4,
      }
    );
  }
}
