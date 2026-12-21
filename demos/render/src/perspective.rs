//! Adapt the existing perspective helpers to the shared camera interface.
//! This adapter belongs to the demos and uses their fixed clipping planes.

#![allow(clippy::needless_return)]

use lambda::{
  math::matrix::Matrix,
  render::{
    camera::Camera,
    scene_math::{
      compute_model_matrix_about_pivot,
      compute_perspective_projection,
      compute_view_matrix,
      SimpleCamera,
    },
    viewport::{
      Viewport,
      ViewportBuilder,
    },
  },
};

/// Perspective view for one physical demo surface.
pub struct PerspectiveView {
  /// Full target rectangle used to compute the aspect ratio.
  viewport: Viewport,
  /// World-to-view transform, including any scene-specific orientation.
  view: [[f32; 4]; 4],
  /// Perspective projection with Lambda's zero-to-one depth interval.
  projection: [[f32; 4]; 4],
}

impl PerspectiveView {
  /// Builds a view from an existing demo's camera settings.
  ///
  /// # Arguments
  /// - `camera`: Scene position, field of view in turns, and clipping planes.
  /// - `width`: Physical surface width in pixels.
  /// - `height`: Physical surface height in pixels.
  ///
  /// # Returns
  /// A view for these dimensions, or `None` during a zero-size resize.
  pub fn new(camera: SimpleCamera, width: u32, height: u32) -> Option<Self> {
    if width == 0 || height == 0 {
      return None;
    }

    return Some(Self {
      viewport: ViewportBuilder::new().build(width, height),
      view: compute_view_matrix(camera.position),
      projection: compute_perspective_projection(
        camera.field_of_view_in_turns,
        width,
        height,
        camera.near_clipping_plane,
        camera.far_clipping_plane,
      ),
    });
  }

  /// Applies a view rotation about the translated camera center.
  ///
  /// # Arguments
  /// - `rotation`: Inverse orientation in row-indexed matrix form.
  ///
  /// # Returns
  /// The same viewport and projection with the rotated view axes.
  pub fn with_view_rotation(mut self, rotation: [[f32; 4]; 4]) -> Self {
    self.view = rotation.multiply(&self.view);
    return self;
  }
}

impl Camera for PerspectiveView {
  fn viewport(&self) -> &Viewport {
    return &self.viewport;
  }

  fn view_matrix(&self) -> [[f32; 4]; 4] {
    return self.view;
  }

  fn projection_matrix(&self) -> [[f32; 4]; 4] {
    return self.projection;
  }
}

/// Parameters shared by the uniform and immediate triangle examples.
const TRIANGLE_CAMERA: SimpleCamera = SimpleCamera {
  position: [0.0, 0.0, 3.0],
  field_of_view_in_turns: 0.25,
  near_clipping_plane: 0.1,
  far_clipping_plane: 100.0,
};

/// Prepares a spinning triangle and the matching pass rectangle.
///
/// # Arguments
/// - `width`: Physical target width.
/// - `height`: Physical target height.
/// - `turns`: Triangle rotation about its local centroid.
///
/// # Returns
/// The viewport and the column-major matrix ready for a shader upload.
/// Returns `None` while the surface is empty.
pub fn triangle_frame(
  width: u32,
  height: u32,
  turns: f32,
) -> Option<(Viewport, [[f32; 4]; 4])> {
  let camera = PerspectiveView::new(TRIANGLE_CAMERA, width, height)?;
  let model = compute_model_matrix_about_pivot(
    [0.0, -1.0 / 3.0, 0.0],
    [0.0, 1.0, 0.0],
    turns,
    0.5,
    [0.0, 1.0 / 3.0, 0.0],
  );
  let columns = camera.view_projection_matrix().multiply(&model).transpose();
  return Some((camera.viewport().clone(), columns));
}

#[cfg(test)]
mod tests {
  use lambda::render::scene_math::compute_model_view_projection_matrix_about_pivot;

  use super::*;

  /// Check both initialization and animation against the original helper.
  /// Transposing back once must recover the same clip transform.
  #[test]
  fn triangle_matches_the_original_pivot_at_both_aspect_ratios() {
    for (width, height) in [(1200, 600), (600, 1200)] {
      for turns in [0.0, 0.125, 0.5] {
        let expected = compute_model_view_projection_matrix_about_pivot(
          &TRIANGLE_CAMERA,
          width,
          height,
          [0.0, -1.0 / 3.0, 0.0],
          [0.0, 1.0, 0.0],
          turns,
          0.5,
          [0.0, 1.0 / 3.0, 0.0],
        );
        let (viewport, columns) = triangle_frame(width, height, turns).unwrap();
        assert_eq!((viewport.width, viewport.height), (width, height));
        assert_eq!(columns.transpose(), expected);
      }
    }
  }

  /// A quarter turn about the camera's X axis rotates the translated
  /// origin while preserving the projection used for the floor and cube.
  #[test]
  fn pitch_rotates_about_the_camera_center() {
    let parameters = SimpleCamera {
      position: [0.0, 3.0, 4.0],
      ..TRIANGLE_CAMERA
    };
    let camera = PerspectiveView::new(parameters, 800, 600).unwrap();
    let projection = camera.projection_matrix();
    let pitched = camera.with_view_rotation([
      [1.0, 0.0, 0.0, 0.0],
      [0.0, 0.0, 1.0, 0.0],
      [0.0, -1.0, 0.0, 0.0],
      [0.0, 0.0, 0.0, 1.0],
    ]);

    assert_eq!(
      pitched.view_matrix(),
      [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, -4.0],
        [0.0, -1.0, 0.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
      ]
    );
    assert_eq!(pitched.projection_matrix(), projection);
  }

  /// No perspective calculation or draw is needed for an empty surface.
  #[test]
  fn empty_surfaces_suspend_projection() {
    assert!(triangle_frame(0, 600, 0.0).is_none());
    assert!(triangle_frame(800, 0, 0.0).is_none());
  }
}
