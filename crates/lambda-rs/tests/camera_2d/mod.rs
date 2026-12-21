//! Public camera behavior independent of a window or graphics device.

mod allocations;
mod picking;

use lambda::render::{
  camera::{
    Camera,
    Camera2D,
    Camera2DBuilder,
    Camera2DError,
  },
  scene_math::compute_view_matrix,
  viewport::{
    Viewport,
    ViewportBuilder,
  },
};

/// Projects points with a depth-dependent homogeneous coordinate.
struct PerspectiveFixture {
  /// Physical target rectangle owned by the fixture.
  viewport: Viewport,
}

impl Camera for PerspectiveFixture {
  fn viewport(&self) -> &Viewport {
    return &self.viewport;
  }

  fn view_matrix(&self) -> [[f32; 4]; 4] {
    return compute_view_matrix([0.0, 0.0, 2.0]);
  }

  fn projection_matrix(&self) -> [[f32; 4]; 4] {
    return [
      [1.0, 0.0, 0.0, 0.0],
      [0.0, 1.0, 0.0, 0.0],
      [0.0, 0.0, -1.0, -1.0],
      [0.0, 0.0, -1.0, 0.0],
    ];
  }
}

/// Checks the renderer's four reads through both dispatch paths.
///
/// # Arguments
/// - `camera`: Concrete camera to borrow through the shared interface.
///
/// # Panics
/// Panics if either path observes a different view.
fn assert_camera_reads(camera: &impl Camera) {
  let borrowed: &dyn Camera = camera;

  assert_eq!(camera.viewport(), borrowed.viewport());
  assert_eq!(camera.view_matrix(), borrowed.view_matrix());
  assert_eq!(camera.projection_matrix(), borrowed.projection_matrix());
  assert_eq!(
    camera.view_projection_matrix(),
    borrowed.view_projection_matrix()
  );
}

/// The last column is the transformed world origin. Its w must retain
/// view depth, catching reversed composition and premature division.
#[test]
fn shared_projection_preserves_homogeneous_depth() {
  let camera = PerspectiveFixture {
    viewport: ViewportBuilder::new().build(600, 600),
  };

  assert_camera_reads(&camera);
  let combined = camera.view_projection_matrix();
  assert_eq!(combined.map(|row| row[3]), [0.0, 0.0, 1.0, 2.0]);
}

/// A rotated camera maps its own center to clip origin and uses the
/// final position, scale, and orientation through either dispatch path.
#[test]
fn orthographic_camera_uses_final_settings() {
  let viewport = ViewportBuilder::new()
    .with_coordinates(100, 50)
    .build(800, 600);
  let camera = Camera2DBuilder::new()
    .with_position(0.0, 2.0)
    .with_position(10.0, 5.0)
    .with_rotation_in_turns(1.0)
    .with_rotation_in_turns(0.25)
    .with_zoom(0.0)
    .with_zoom(32.0)
    .build(&viewport)
    .unwrap();

  assert_camera_reads(&camera);
  assert_eq!(camera.viewport(), &viewport);
  assert_eq!(camera.position(), [10.0, 5.0]);
  assert_eq!(camera.rotation_in_turns(), 0.25);
  assert_eq!(camera.zoom(), 32.0);

  let combined = camera.view_projection_matrix();
  assert!((combined[0][1] - 0.08).abs() < 1e-5);
  assert!((combined[1][0] + 64.0 / 600.0).abs() < 1e-5);
  for row in &combined[..2] {
    assert!((row[0] * 10.0 + row[1] * 5.0 + row[3]).abs() < 1e-5);
  }
}

/// Checks the entire view observable to callers after a setter.
///
/// # Arguments
/// - `actual`: Camera that received the update.
/// - `expected`: Independently constructed camera or previous snapshot.
///
/// # Panics
/// Panics if the settings or any derived value differ.
fn assert_same_view(actual: &Camera2D, expected: &Camera2D) {
  assert_eq!(actual.position(), expected.position());
  assert_eq!(actual.rotation_in_turns(), expected.rotation_in_turns());
  assert_eq!(actual.zoom(), expected.zoom());
  assert_eq!(actual.viewport(), expected.viewport());
  let cursor = [2.25, 1.5];
  assert_eq!(
    actual.screen_to_world(cursor).unwrap(),
    expected.screen_to_world(cursor).unwrap()
  );
  assert_eq!(actual.view_matrix(), expected.view_matrix());
  assert_eq!(actual.projection_matrix(), expected.projection_matrix());
  assert_eq!(
    actual.view_projection_matrix(),
    expected.view_projection_matrix()
  );
}

/// Getters retain whole turns while the matrices describe the same view.
/// Saved matrices remain independent after a camera edit.
#[test]
fn setters_publish_an_entire_view_immediately() {
  let viewport = ViewportBuilder::new().build(800, 600);
  let initial = Camera2DBuilder::new().build(&viewport).unwrap();
  let mut camera = initial.clone();
  let saved = camera.view_projection_matrix();
  camera.set_position(10.0, 5.0).unwrap();
  camera.set_zoom(32.0).unwrap();

  let builder = Camera2DBuilder::new()
    .with_position(10.0, 5.0)
    .with_zoom(32.0);
  let reference = builder
    .with_rotation_in_turns(0.25)
    .build(&viewport)
    .unwrap();

  for turns in [-0.75, 0.25, 1.25] {
    camera.set_rotation_in_turns(turns).unwrap();
    assert_eq!(camera.rotation_in_turns(), turns);
    assert_same_view(
      &camera,
      &builder
        .with_rotation_in_turns(turns)
        .build(&viewport)
        .unwrap(),
    );

    for (actual, expected) in [
      (camera.view_matrix(), reference.view_matrix()),
      (
        camera.view_projection_matrix(),
        reference.view_projection_matrix(),
      ),
    ] {
      for (left, right) in
        actual.iter().flatten().zip(expected.iter().flatten())
      {
        assert!((left - right).abs() < 1e-5);
      }
    }
  }
  assert_eq!(saved, initial.view_projection_matrix());
  assert_ne!(saved, camera.view_projection_matrix());
}

/// A camera copies its entire viewport, so resizing one view never
/// changes the projection of another view built from the same source.
#[test]
fn viewport_changes_are_local_to_one_camera() {
  let mut source = ViewportBuilder::new().build(800, 600);
  source.min_depth = 0.2;
  source.max_depth = 0.8;
  let original = source.clone();
  let mut first = Camera2DBuilder::new().build(&source).unwrap();
  let second = Camera2DBuilder::new().build(&source).unwrap();

  source.width *= 2;
  source.min_depth = 0.0;
  assert_eq!(first.viewport(), &original);
  assert_eq!(second.viewport(), &original);

  first.set_viewport(&source).unwrap();
  source.width = 0;
  assert_ne!(first.viewport(), &source);
  assert_eq!(first.viewport().width, 1600);
  assert_eq!(second.viewport(), &original);
  let mut expected = second.projection_matrix();
  expected[0][0] *= 0.5;
  assert_eq!(first.projection_matrix(), expected);
}

/// Invalid inputs retain their exact payloads, including signed zero
/// and NaN. No failed edit affects a later read or prevents a retry.
#[test]
fn rejected_edits_preserve_the_previous_view() {
  let viewport = ViewportBuilder::new().build(4, 4);
  let original = Camera2DBuilder::new()
    .with_position(1.0, 2.0)
    .with_zoom(4.0)
    .build(&viewport)
    .unwrap();
  let mut camera = original.clone();

  for (width, height) in [(0, 4), (4, 0)] {
    let empty = ViewportBuilder::new().build(width, height);
    assert_eq!(
      camera.set_viewport(&empty),
      Err(Camera2DError::EmptyViewport { width, height })
    );
    assert_same_view(&camera, &original);
  }
  for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
    for point in [[invalid, 3.0], [4.0, invalid]] {
      let Err(Camera2DError::InvalidPosition { position }) =
        camera.set_position(point[0], point[1])
      else {
        panic!("expected a position error");
      };
      assert_eq!(position.map(f32::to_bits), point.map(f32::to_bits));
      assert_same_view(&camera, &original);
    }
    let Err(Camera2DError::InvalidRotation { turns }) =
      camera.set_rotation_in_turns(invalid)
    else {
      panic!("expected an angle error");
    };
    assert_eq!(turns.to_bits(), invalid.to_bits());
    assert_same_view(&camera, &original);
  }
  for invalid in [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
    let Err(Camera2DError::InvalidZoom { zoom }) = camera.set_zoom(invalid)
    else {
      panic!("expected a zoom error");
    };
    assert_eq!(zoom.to_bits(), invalid.to_bits());
    assert_same_view(&camera, &original);
  }

  assert_eq!(
    camera.set_position(f32::MAX, 0.0),
    Err(Camera2DError::UnrepresentableTransform {
      position: [f32::MAX, 0.0],
      turns: 0.0,
      zoom: 4.0,
      width: 4,
      height: 4,
    })
  );
  assert_same_view(&camera, &original);
  camera.set_position(0.0, 0.0).unwrap();
  camera.set_rotation_in_turns(1.0).unwrap();
  camera.set_zoom(1.0).unwrap();
  camera
    .set_viewport(&ViewportBuilder::new().build(8, 8))
    .unwrap();
  assert_ne!(
    camera.view_projection_matrix(),
    original.view_projection_matrix()
  );
}
