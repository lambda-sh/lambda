//! Scene framing shared by the rendering and physics demos.

#![allow(clippy::needless_return)]

use lambda::render::{
  bind::BindGroupLayout,
  camera::{
    Camera,
    Camera2D,
    Camera2DBuilder,
    Camera2DError,
    CameraBinding,
  },
  command::RenderCommand,
  viewport::Viewport,
  RenderContext,
};

/// Frames the two-unit square centered at the world origin.
///
/// # Arguments
/// - `viewport`: Physical destination, including any offset in the target.
///
/// # Returns
/// An orthographic camera with equal pixel scale along both axes. The
/// longer axis reveals more of the scene.
///
/// # Errors
/// Returns the camera validation error for an unusable viewport.
pub fn fitted_camera(viewport: &Viewport) -> Result<Camera2D, Camera2DError> {
  let zoom = viewport.width.min(viewport.height) as f32 * 0.5;
  return Camera2DBuilder::new().with_zoom(zoom).build(viewport);
}

/// A fixed view that refits the scene when the render target changes.
pub struct SceneCamera {
  /// Uniform shared across all draws in the scene pass.
  binding: CameraBinding,
  /// Last view successfully uploaded, absent until the first draw.
  uploaded: Option<Camera2D>,
}

impl SceneCamera {
  /// Creates a scene binding before pipeline construction.
  ///
  /// # Arguments
  /// - `context`: Owner of the rendering resources.
  ///
  /// # Returns
  /// A camera ready to prepare its first viewport.
  ///
  /// # Errors
  /// Propagates failure to create the uniform buffer.
  pub fn new(context: &mut RenderContext) -> Result<Self, &'static str> {
    return Ok(Self {
      binding: CameraBinding::new(context)?,
      uploaded: None,
    });
  }

  /// Borrows the camera layout for the scene's pipeline.
  ///
  /// # Returns
  /// A layout with a single vertex uniform at binding zero.
  pub fn layout(&self) -> &BindGroupLayout {
    return self.binding.layout();
  }

  /// Prepares one viewport and bind command for the entire scene.
  ///
  /// # Arguments
  /// - `context`: Render context owning the uniform.
  /// - `viewport`: Physical bounds of the scene pass.
  /// - `set`: Camera bind group index in the vertex shader.
  ///
  /// # Returns
  /// The uploaded camera's viewport and binding. An empty target or a
  /// failed update skips the pass. The next frame can retry the upload.
  pub fn prepare(
    &mut self,
    context: &RenderContext,
    viewport: Viewport,
    set: u32,
  ) -> Option<(Viewport, RenderCommand)> {
    if viewport.width == 0 || viewport.height == 0 {
      return None;
    }

    if self.uploaded.as_ref().map(Camera::viewport) != Some(&viewport) {
      let camera = match fitted_camera(&viewport) {
        Ok(camera) => camera,
        Err(error) => {
          lambda::logging::error!("Failed to frame the scene: {}", error);
          return None;
        }
      };
      if let Err(error) = self.binding.upload(context, &camera) {
        lambda::logging::error!("Failed to upload the camera: {}", error);
        return None;
      }
      self.uploaded = Some(camera);
    }

    let camera = self.uploaded.as_ref()?;
    return Some((camera.viewport().clone(), self.binding.bind(set)));
  }
}

#[cfg(test)]
mod tests {
  use lambda::render::viewport::ViewportBuilder;

  use super::*;

  /// The camera keeps a two-unit scene square through landscape and
  /// portrait resizes and applies the target origin exactly once.
  #[test]
  fn scene_fits_the_shorter_axis() {
    for (width, height, center) in [
      (800, 600, [420.0, 330.0]),
      (600, 800, [320.0, 430.0]),
      (600, 600, [320.0, 330.0]),
    ] {
      let viewport = ViewportBuilder::new()
        .with_coordinates(20, 30)
        .build(width, height);
      let camera = fitted_camera(&viewport).unwrap();
      assert_eq!(camera.viewport(), &viewport);
      assert_eq!(camera.world_to_screen([0.0; 2]).unwrap(), center);
      assert_eq!(
        camera.world_to_screen([1.0, 1.0]).unwrap(),
        [center[0] + 300.0, center[1] - 300.0]
      );
    }
  }
}
