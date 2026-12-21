//! Pan with Left and Right, double zoom with Z, rotate with Q, and
//! reset with R. Click the orange square to mark a world point.
//!
//! Run with `cargo run -p lambda-demos-render --bin camera_2d`.

#![allow(clippy::needless_return)]

use std::time::Duration;

use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    Mouse,
    VirtualKey,
    WindowEvent,
  },
  logging,
  render::{
    camera::{
      Camera,
      Camera2D,
      Camera2DBuilder,
      Camera2DError,
      CameraBinding,
    },
    command::RenderCommand,
    viewport::{
      Viewport,
      ViewportBuilder,
    },
    RenderContext,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::rectangles::Rectangles;

/// Keeps input on the last drawn view until its replacement uploads.
#[derive(Default)]
struct Views {
  /// The view eligible for picking, absent during suspension and resize.
  displayed: Option<Camera2D>,
  /// Edits awaiting one shared uniform upload.
  pending: Option<Camera2D>,
  /// A zero dimension suspends draws even if the context retains its size.
  suspended: bool,
}

impl Views {
  /// Frames the square one world unit right of the origin.
  ///
  /// # Arguments
  /// - `viewport`: Usable physical surface rectangle.
  ///
  /// # Returns
  /// An unrotated camera showing eight units along its shorter axis.
  ///
  /// # Errors
  /// Returns the camera builder's validation error.
  fn initial(viewport: &Viewport) -> Result<Camera2D, Camera2DError> {
    let zoom = viewport.width.min(viewport.height) as f32 / 8.0;
    return Camera2DBuilder::new().with_zoom(zoom).build(viewport);
  }

  /// Suspends an empty window or prepares a replacement viewport.
  ///
  /// # Arguments
  /// - `width`: New physical width in pixels.
  /// - `height`: New physical height in pixels.
  ///
  /// # Returns
  /// Success once the old rectangle can no longer receive clicks.
  ///
  /// # Errors
  /// Returns the camera error if the new projection is unrepresentable.
  fn resize(&mut self, width: u32, height: u32) -> Result<(), Camera2DError> {
    self.pending = self.pending.take().or(self.displayed.take());
    self.suspended = true;
    if width == 0 || height == 0 {
      return Ok(());
    }

    let viewport = ViewportBuilder::new().build(width, height);
    if let Some(camera) = &mut self.pending {
      camera.set_viewport(&viewport)?;
    } else {
      self.pending = Some(Self::initial(&viewport)?);
    }
    self.suspended = false;
    return Ok(());
  }

  /// Applies a key press to the next view without disturbing picking.
  ///
  /// # Arguments
  /// - `key`: Physical key pressed since the last update.
  ///
  /// # Returns
  /// Success after queuing the edit, or if there is no active view.
  ///
  /// # Errors
  /// Returns an invalid camera edit, retaining the last valid settings.
  fn edit(&mut self, key: VirtualKey) -> Result<(), Camera2DError> {
    if self.suspended {
      return Ok(());
    }
    if self.pending.is_none() {
      self.pending.clone_from(&self.displayed);
    }
    let Some(camera) = self.pending.as_mut() else {
      return Ok(());
    };

    let [x, y] = camera.position();
    match key {
      VirtualKey::ArrowLeft => camera.set_position(x - 0.25, y)?,
      VirtualKey::ArrowRight => camera.set_position(x + 0.25, y)?,
      VirtualKey::KeyZ => camera.set_zoom(camera.zoom() * 2.0)?,
      VirtualKey::KeyQ => {
        camera.set_rotation_in_turns(camera.rotation_in_turns() + 0.25)?
      }
      VirtualKey::KeyR => *camera = Self::initial(camera.viewport())?,
      _ => {}
    }
    return Ok(());
  }

  /// Publishes a changed view only after its uniform is ready.
  ///
  /// # Arguments
  /// - `upload`: Writes the shared matrix for this pass.
  ///
  /// # Returns
  /// The drawable view or no view while suspended.
  ///
  /// # Errors
  /// On upload failure, skips the draw and keeps the candidate for retry.
  fn prepare(
    &mut self,
    upload: impl FnOnce(&Camera2D) -> Result<(), &'static str>,
  ) -> Result<Option<&Camera2D>, &'static str> {
    if self.suspended {
      return Ok(None);
    }
    if let Some(next) = &self.pending {
      upload(next)?;
      self.displayed = self.pending.take();
    }
    return Ok(self.displayed.as_ref());
  }
}

/// A world-space origin, a square, and the last selected point.
#[derive(Default)]
struct CameraDemo {
  /// Current and staged camera views.
  views: Views,
  /// Key presses applied in event order during the next update.
  controls: Vec<VirtualKey>,
  /// Last press in world units, retained through camera edits.
  selection: Option<[f32; 2]>,
  /// Rectangle pass and its camera uniform, available after attachment.
  graphics: Option<(Rectangles, CameraBinding)>,
}

impl Component<ComponentResult, String> for CameraDemo {
  fn on_attach(
    &mut self,
    context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    let (width, height) = context.surface_size();
    self
      .views
      .resize(width, height)
      .map_err(|error| error.to_string())?;
    let binding = CameraBinding::new(context)?;
    let rectangles = Rectangles::new(context, binding.layout());
    self.graphics = Some((rectangles, binding));
    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    self.graphics = None;
    return Ok(ComponentResult::Success);
  }

  fn event_mask(&self) -> EventMask {
    return EventMask::MOUSE | EventMask::KEYBOARD | EventMask::WINDOW;
  }

  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    if let WindowEvent::Resize { width, height } = *event {
      self
        .views
        .resize(width, height)
        .map_err(|error| error.to_string())?;
    }
    return Ok(());
  }

  fn on_keyboard_event(&mut self, event: &Key) -> Result<(), String> {
    if let Key::Pressed {
      virtual_key: Some(key),
      ..
    } = *event
    {
      if matches!(
        key,
        VirtualKey::ArrowLeft
          | VirtualKey::ArrowRight
          | VirtualKey::KeyQ
          | VirtualKey::KeyZ
          | VirtualKey::KeyR
      ) {
        self.controls.push(key);
      }
    }
    return Ok(());
  }

  fn on_mouse_event(&mut self, event: &Mouse) -> Result<(), String> {
    if let (Some(camera), Mouse::Pressed { x, y, .. }) =
      (&self.views.displayed, event)
    {
      match camera.screen_to_world([*x, *y]) {
        Ok(world) => self.selection = Some(world),
        Err(error) => logging::warn!("Skipped camera pick: {}", error),
      }
    }
    return Ok(());
  }

  fn on_update(
    &mut self,
    _elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    for key in self.controls.drain(..) {
      if let Err(error) = self.views.edit(key) {
        logging::warn!("Skipped camera edit: {}", error);
      }
    }
    return Ok(ComponentResult::Success);
  }

  fn on_render(&mut self, context: &mut RenderContext) -> Vec<RenderCommand> {
    let Some((rectangles, binding)) = &self.graphics else {
      return Vec::new();
    };
    let camera = match self.views.prepare(|next| binding.upload(context, next))
    {
      Ok(Some(camera)) => camera,
      Ok(None) => return Vec::new(),
      Err(error) => {
        logging::error!("Skipped camera draw: {}", error);
        return Vec::new();
      }
    };

    let mut commands = rectangles.begin(camera.viewport());
    commands.push(binding.bind(0));
    let mut draw = |center, radius, color| {
      rectangles.add(&mut commands, center, radius, color);
    };

    // Cross the world origin. The orange square is one unit to its right.
    let white = [0.80, 0.91, 1.0];
    draw([0.0; 2], [0.14, 0.018], white);
    draw([0.0; 2], [0.018, 0.14], white);
    draw([1.0, 0.0], [0.32; 2], [1.0, 0.27, 0.04]);

    // A dark border keeps the selection visible over either shape.
    if let Some(point) = self.selection {
      draw(point, [0.085; 2], [0.0, 0.01, 0.02]);
      draw(point, [0.055; 2], [0.04, 1.0, 0.8]);
    }

    commands.push(RenderCommand::EndRenderPass);
    return commands;
  }
}

/// Starts a resizable camera demo using raw window input.
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("2D Camera")
    .with_window_configured_as(|window| {
      return window.with_dimensions(800, 600).with_name("2D Camera");
    })
    .with_component(|runtime, demo: CameraDemo| (runtime, demo))
    .build();

  start_runtime(runtime);
}

#[cfg(test)]
#[path = "camera_2d/tests.rs"]
mod tests;
