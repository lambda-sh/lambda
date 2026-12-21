//! Camera uniforms shared by the rendering and physics demos.

#![allow(clippy::needless_return)]

use lambda::{
  math::matrix::Matrix,
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayout,
      BindGroupLayoutBuilder,
      BindingVisibility,
    },
    buffer::{
      Buffer,
      BufferBuilder,
      Properties,
      Usage,
    },
    camera::{
      Camera,
      Camera2D,
      Camera2DBuilder,
      Camera2DError,
    },
    command::RenderCommand,
    viewport::Viewport,
    RenderContext,
    ResourceId,
  },
};

/// One vertex-stage view-projection matrix shared by every draw in a view.
pub struct CameraBinding {
  /// Layout at binding zero, shared with the scene pipeline.
  layout: BindGroupLayout,
  /// The view's 64-byte column-major uniform.
  uniform: Buffer,
  /// Bind group registered with the owning render context.
  group: ResourceId,
}

impl CameraBinding {
  /// Allocates a camera binding. Upload a view before its first draw.
  ///
  /// # Arguments
  /// - `context`: Owner of the bind group and rendering device.
  ///
  /// # Returns
  /// A reusable uniform and its binding resources.
  ///
  /// # Errors
  /// Returns the buffer creation error if the uniform cannot be built.
  pub fn new(context: &mut RenderContext) -> Result<Self, &'static str> {
    let layout = BindGroupLayoutBuilder::new()
      .with_uniform(0, BindingVisibility::Vertex)
      .build(context.gpu());
    let uniform = BufferBuilder::new()
      .with_usage(Usage::UNIFORM)
      .with_properties(Properties::CPU_VISIBLE)
      .with_label("view-projection")
      .build(context.gpu(), vec![[[0.0_f32; 4]; 4]])?;
    let group = BindGroupBuilder::new()
      .with_layout(&layout)
      .with_uniform(0, &uniform, 0, None)
      .build(context.gpu());

    return Ok(Self {
      layout,
      uniform,
      group: context.attach_bind_group(group),
    });
  }

  /// Borrows the vertex uniform layout for pipeline construction.
  ///
  /// # Returns
  /// The layout used to create this bind group.
  pub fn layout(&self) -> &BindGroupLayout {
    return &self.layout;
  }

  /// Writes one matrix for all draws using the supplied view.
  ///
  /// # Arguments
  /// - `context`: Render context that owns this binding.
  /// - `camera`: Camera whose viewport will be used by the scene pass.
  ///
  /// # Returns
  /// Success when the uniform is ready for the draw.
  ///
  /// # Errors
  /// Returns the buffer write error so callers can skip this view.
  pub fn upload<C: Camera + ?Sized>(
    &self,
    context: &RenderContext,
    camera: &C,
  ) -> Result<(), &'static str> {
    let columns = camera.view_projection_matrix().transpose();
    return self.uniform.try_write_value(context.gpu(), 0, &columns);
  }

  /// Binds this view for subsequent scene draws.
  ///
  /// # Arguments
  /// - `set`: Group index declared by the scene shader.
  ///
  /// # Returns
  /// The bind command for the active render pass.
  pub fn bind(&self, set: u32) -> RenderCommand {
    return RenderCommand::SetBindGroup {
      set,
      group: self.group,
      dynamic_offsets: Vec::new(),
    };
  }
}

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
