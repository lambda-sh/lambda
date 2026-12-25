//! Camera transforms for rendering into a physical viewport.
//!
//! Use the camera that drew the current frame to interpret each click.
//! Store the world position before updating the camera for the next frame.
//!
//! ```
//! use lambda::{
//!   events::{Button, Mouse},
//!   render::{camera::Camera2DBuilder, viewport::ViewportBuilder},
//! };
//!
//! let viewport = ViewportBuilder::new()
//!   .with_coordinates(100, 50)
//!   .build(800, 600);
//! let mut camera = Camera2DBuilder::new()
//!   .with_position(10.0, 5.0)
//!   .with_zoom(32.0)
//!   .build(&viewport)?;
//!
//! let event = Mouse::Pressed {
//!   x: 532.0, y: 318.0, button: Button::Left, device_id: 0,
//! };
//! if let Mouse::Pressed { x, y, .. } = event {
//!   let selected = camera.screen_to_world([x, y])?;
//!   assert_eq!(selected, [11.0, 6.0]);
//!
//!   camera.set_position(11.0, 5.0)?;
//!   assert_eq!(camera.world_to_screen(selected)?, [500.0, 318.0]);
//! }
//! # Ok::<(), lambda::render::camera::Camera2DError>(())
//! ```
//!
//! Use [`CameraBinding`] to allocate a vertex-stage uniform, include its
//! layout in the pipeline at the chosen set index, and upload the camera's
//! matrix when the view changes.
//!
//! ```no_run
//! use lambda::render::{
//!   camera::{Camera, CameraBinding},
//!   command::RenderCommand,
//!   pipeline::RenderPipelineBuilder,
//!   RenderContext, ResourceId,
//! };
//!
//! fn setup(context: &mut RenderContext) -> Result<CameraBinding, &'static str> {
//!   let binding = CameraBinding::new(context)?;
//!   // Configure the remaining pipeline resources and shaders as needed.
//!   let _pipeline = RenderPipelineBuilder::new().with_layouts(&[binding.layout()]);
//!   return Ok(binding);
//! }
//!
//! fn draw<C: Camera + ?Sized>(
//!   context: &RenderContext,
//!   camera: &C,
//!   binding: &CameraBinding,
//!   render_pass: ResourceId,
//!   pipeline: ResourceId,
//! ) -> Result<Vec<RenderCommand>, &'static str> {
//!   binding.upload(context, camera)?;
//!   return Ok(vec![
//!     RenderCommand::BeginRenderPass {
//!       render_pass,
//!       viewport: camera.viewport().clone(),
//!     },
//!     RenderCommand::SetPipeline { pipeline },
//!     binding.bind(0),
//!     RenderCommand::Draw { vertices: 0..3, instances: 0..1 },
//!     RenderCommand::EndRenderPass,
//!   ]);
//! }
//! ```
//! The vertex shader declares a `mat4` uniform at `layout(set = 0, binding = 0)`
//! and multiplies it by the homogeneous world position.

use crate::{
  math::matrix::Matrix,
  render::{
    scene_math::compute_view_matrix,
    viewport::Viewport,
  },
};

mod binding;
mod error;
pub use binding::CameraBinding;
pub use error::Camera2DError;

/// Supplies a consistent viewport and transforms for a scene.
///
/// Matrices store rows and act on column vectors. Each returned matrix
/// is an independent value that can outlive subsequent camera updates.
/// Transpose once when uploading to a column-major shader uniform.
pub trait Camera {
  /// Borrows the viewport for which the projection was computed.
  ///
  /// # Returns
  /// The target rectangle in physical pixels and its depth range.
  fn viewport(&self) -> &Viewport;

  /// Expresses world coordinates relative to the camera.
  ///
  /// # Returns
  /// The world-to-view matrix.
  fn view_matrix(&self) -> [[f32; 4]; 4];

  /// Projects view coordinates into homogeneous clip space.
  ///
  /// # Returns
  /// The view-to-clip matrix, with visible depth in `[0, 1]` after division
  /// by the homogeneous coordinate.
  fn projection_matrix(&self) -> [[f32; 4]; 4];

  /// Combines the view and projection for all objects in this view.
  ///
  /// # Returns
  /// The world-to-clip product `projection * view`. The graphics pipeline
  /// clips vertices before dividing by their individual `w` values.
  fn view_projection_matrix(&self) -> [[f32; 4]; 4] {
    return self.projection_matrix().multiply(&self.view_matrix());
  }
}

/// Configures a 2D view, validating the final settings at build time.
///
/// Repeated settings replace earlier ones. The default view centers on
/// the world origin with zero rotation and one physical pixel per unit.
#[derive(Clone, Copy, Debug)]
pub struct Camera2DBuilder {
  /// World point that projects to the viewport center.
  position: [f32; 2],
  /// Original angle in counterclockwise turns about positive Z.
  turns: f32,
  /// Physical pixels per world unit along either camera axis.
  zoom: f32,
}

impl Default for Camera2DBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl Camera2DBuilder {
  /// Starts an unrotated view centered on the origin.
  ///
  /// # Returns
  /// A builder with one physical pixel per world unit.
  pub fn new() -> Self {
    return Self {
      position: [0.0, 0.0],
      turns: 0.0,
      zoom: 1.0,
    };
  }

  /// Chooses the world point at the center of the view.
  ///
  /// # Arguments
  /// - `x`: Horizontal world coordinate, positive right.
  /// - `y`: Vertical world coordinate, positive up.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_position(mut self, x: f32, y: f32) -> Self {
    self.position = [x, y];
    return self;
  }

  /// Rotates the camera around its center.
  ///
  /// # Arguments
  /// - `turns`: Counterclockwise revolutions, including negative angles.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_rotation_in_turns(mut self, turns: f32) -> Self {
    self.turns = turns;
    return self;
  }

  /// Sets a uniform scale for both camera axes.
  ///
  /// # Arguments
  /// - `zoom`: Positive physical pixels per world unit.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_zoom(mut self, zoom: f32) -> Self {
    self.zoom = zoom;
    return self;
  }

  /// Builds an orthographic camera for a physical target rectangle.
  ///
  /// # Arguments
  /// - `viewport`: Render viewport to copy, including its depth range.
  ///
  /// # Returns
  /// A camera with validated, ready-to-use matrices.
  ///
  /// # Errors
  /// Reports the first empty dimension, nonfinite position or angle,
  /// invalid zoom, or unrepresentable transform, in that order.
  pub fn build(self, viewport: &Viewport) -> Result<Camera2D, Camera2DError> {
    let Self {
      position,
      turns,
      zoom,
    } = self;
    let (width, height) = (viewport.width, viewport.height);

    if width == 0 || height == 0 {
      return Err(Camera2DError::EmptyViewport { width, height });
    }
    if !position.into_iter().all(f32::is_finite) {
      return Err(Camera2DError::InvalidPosition { position });
    }
    if !turns.is_finite() {
      return Err(Camera2DError::InvalidRotation { turns });
    }
    if !zoom.is_finite() || zoom <= 0.0 {
      return Err(Camera2DError::InvalidZoom { zoom });
    }

    // Widen before doubling so even the largest finite zoom can fit
    // when the viewport spans more than two pixels.
    let scale =
      |extent: u32| (2.0 * f64::from(zoom) / f64::from(extent)) as f32;
    let horizontal = scale(width);
    let vertical = scale(height);
    let invalid_transform = Camera2DError::UnrepresentableTransform {
      position,
      turns,
      zoom,
      width,
      height,
    };
    if !horizontal.is_normal() || !vertical.is_normal() {
      return Err(invalid_transform);
    }

    let projection = [
      [horizontal, 0.0, 0.0, 0.0],
      [0.0, vertical, 0.0, 0.0],
      [0.0, 0.0, 1.0, 0.0],
      [0.0, 0.0, 0.0, 1.0],
    ];

    // Translate to the camera center before resolving the displacement
    // along the camera's right and up axes.
    let angle = f64::from(turns).fract() * std::f64::consts::TAU;
    let (sine, cosine) = angle.sin_cos();
    let inverse_rotation = [
      [cosine as f32, sine as f32, 0.0, 0.0],
      [-sine as f32, cosine as f32, 0.0, 0.0],
      [0.0, 0.0, 1.0, 0.0],
      [0.0, 0.0, 0.0, 1.0],
    ];
    let translation = compute_view_matrix([position[0], position[1], 0.0]);
    let view = inverse_rotation.multiply(&translation);
    let combined = projection.multiply(&view);

    if !view
      .iter()
      .chain(&combined)
      .flatten()
      .all(|value| value.is_finite())
    {
      return Err(invalid_transform);
    }

    return Ok(Camera2D {
      settings: self,
      viewport: viewport.clone(),
      right: [cosine, sine],
      view,
      projection,
      combined,
    });
  }
}

/// An orthographic view of a right-handed 2D world.
///
/// A positive camera rotation turns the scene clockwise on screen.
/// The projection preserves depth in `[0, 1]` and scales both axes
/// equally in physical pixels. Construct a view with [`Camera2DBuilder`].
#[derive(Clone, Debug)]
pub struct Camera2D {
  /// Validated settings, retaining the caller's original turn count.
  settings: Camera2DBuilder,
  /// Independent snapshot of the target rectangle and depth range.
  viewport: Viewport,
  /// World direction of camera right, before narrowing for GPU matrices.
  right: [f64; 2],
  /// World-to-camera transform about the configured center.
  view: [[f32; 4]; 4],
  /// Orthographic scales for the current zoom and dimensions.
  projection: [[f32; 4]; 4],
  /// Validated projection times view, shared across draws.
  combined: [[f32; 4]; 4],
}

impl Camera for Camera2D {
  fn viewport(&self) -> &Viewport {
    return &self.viewport;
  }

  fn view_matrix(&self) -> [[f32; 4]; 4] {
    return self.view;
  }

  fn projection_matrix(&self) -> [[f32; 4]; 4] {
    return self.projection;
  }

  fn view_projection_matrix(&self) -> [[f32; 4]; 4] {
    return self.combined;
  }
}

impl Camera2D {
  /// Reads the camera center.
  ///
  /// # Returns
  /// The world point at the center of the viewport.
  pub fn position(&self) -> [f32; 2] {
    return self.settings.position;
  }

  /// Reads the camera's counterclockwise rotation.
  ///
  /// # Returns
  /// The supplied angle in turns, including complete revolutions.
  pub fn rotation_in_turns(&self) -> f32 {
    return self.settings.turns;
  }

  /// Reads the scale shared by both axes.
  ///
  /// # Returns
  /// The number of physical pixels per world unit.
  pub fn zoom(&self) -> f32 {
    return self.settings.zoom;
  }

  /// Moves the center without changing scale or orientation.
  ///
  /// # Arguments
  /// - `x`: Horizontal world coordinate.
  /// - `y`: Vertical world coordinate.
  ///
  /// # Returns
  /// Success once all reads reflect the new position.
  ///
  /// # Errors
  /// A nonfinite position or overflowing transform leaves the view intact.
  pub fn set_position(&mut self, x: f32, y: f32) -> Result<(), Camera2DError> {
    *self = self.settings.with_position(x, y).build(&self.viewport)?;
    return Ok(());
  }

  /// Rotates the view around its current center.
  ///
  /// # Arguments
  /// - `turns`: Counterclockwise angle in revolutions.
  ///
  /// # Returns
  /// Success once all reads reflect the new angle.
  ///
  /// # Errors
  /// A nonfinite angle or overflowing transform leaves the view intact.
  pub fn set_rotation_in_turns(
    &mut self,
    turns: f32,
  ) -> Result<(), Camera2DError> {
    *self = self
      .settings
      .with_rotation_in_turns(turns)
      .build(&self.viewport)?;
    return Ok(());
  }

  /// Changes the scale of both axes around the viewport center.
  ///
  /// # Arguments
  /// - `zoom`: Positive physical pixels per world unit.
  ///
  /// # Returns
  /// Success once all reads reflect the new scale.
  ///
  /// # Errors
  /// A nonpositive or nonfinite zoom or an unrepresentable transform
  /// leaves the view intact.
  pub fn set_zoom(&mut self, zoom: f32) -> Result<(), Camera2DError> {
    *self = self.settings.with_zoom(zoom).build(&self.viewport)?;
    return Ok(());
  }

  /// Reframes the scene while preserving pose and pixels per world unit.
  ///
  /// # Arguments
  /// - `viewport`: Physical rectangle and depth range to copy.
  ///
  /// # Returns
  /// Success once all reads reflect the new viewport.
  ///
  /// # Errors
  /// An empty rectangle or unrepresentable transform leaves the view intact.
  pub fn set_viewport(
    &mut self,
    viewport: &Viewport,
  ) -> Result<(), Camera2DError> {
    *self = self.settings.build(viewport)?;
    return Ok(());
  }

  /// Computes the center in target pixels, retaining half-pixel offsets.
  ///
  /// # Returns
  /// The screen point corresponding to the camera position.
  fn screen_center(&self) -> [f64; 2] {
    return [
      f64::from(self.viewport.x) + f64::from(self.viewport.width) / 2.0,
      f64::from(self.viewport.y) + f64::from(self.viewport.height) / 2.0,
    ];
  }

  /// Shares the camera orientation for anchor-relative projections.
  ///
  /// # Returns
  /// World-space unit direction of screen right in double precision.
  #[cfg(feature = "text-rendering")]
  pub(super) fn right_axis(&self) -> [f64; 2] {
    return self.right;
  }

  /// Projects a world point to physical target pixels.
  ///
  /// # Arguments
  /// - `world`: Position in the same units as the camera center.
  ///
  /// # Returns
  /// Fractional coordinates from the target's top left, with Y increasing
  /// downward. Points outside the viewport remain outside.
  ///
  /// # Errors
  /// Returns [`Camera2DError::InvalidWorldPoint`] for a nonfinite input.
  pub fn world_to_screen(
    &self,
    world: [f32; 2],
  ) -> Result<[f64; 2], Camera2DError> {
    if !world.into_iter().all(f32::is_finite) {
      return Err(Camera2DError::InvalidWorldPoint { world });
    }

    let [center_x, center_y] = self.screen_center();
    let [cosine, sine] = self.right;
    let zoom = f64::from(self.zoom());
    let [origin_x, origin_y] = self.position().map(f64::from);
    let x = f64::from(world[0]) - origin_x;
    let y = f64::from(world[1]) - origin_y;

    return Ok([
      center_x + zoom * (cosine * x + sine * y),
      center_y - zoom * (-sine * x + cosine * y),
    ]);
  }

  /// Maps a physical target pixel back to the world plane.
  ///
  /// # Arguments
  /// - `screen`: Fractional coordinates relative to the target's top left,
  ///   including the viewport offset. Supply window mouse positions directly
  ///   when rendering to the window.
  ///
  /// # Returns
  /// The world point under the cursor, extrapolated outside the viewport.
  ///
  /// # Errors
  /// Returns [`Camera2DError::InvalidScreenPoint`] for nonfinite inputs or
  /// [`Camera2DError::WorldPointOutOfRange`] if the inverse overflows.
  pub fn screen_to_world(
    &self,
    screen: [f64; 2],
  ) -> Result<[f32; 2], Camera2DError> {
    if !screen.into_iter().all(f64::is_finite) {
      return Err(Camera2DError::InvalidScreenPoint { screen });
    }

    let [center_x, center_y] = self.screen_center();
    let zoom = f64::from(self.zoom());
    let horizontal = (screen[0] - center_x) / zoom;
    let vertical = (center_y - screen[1]) / zoom;

    // Reconstruct the displacement along the perpendicular unit axes.
    let [cosine, sine] = self.right;
    let [origin_x, origin_y] = self.position().map(f64::from);
    let world = [
      origin_x + cosine * horizontal - sine * vertical,
      origin_y + sine * horizontal + cosine * vertical,
    ];
    if !world
      .into_iter()
      .all(|value| value.abs() <= f64::from(f32::MAX))
    {
      return Err(Camera2DError::WorldPointOutOfRange { screen });
    }

    return Ok(world.map(|value| value as f32));
  }
}

#[cfg(test)]
mod tests;
