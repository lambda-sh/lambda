//! Project the selection counter and horizontal track in world units.

use lambda::{
  logging,
  render::{
    camera::{
      Camera,
      Camera2D,
    },
    command::RenderCommand,
    viewport::ViewportBuilder,
    RenderContext,
  },
};
use lambda_demos_render::{
  camera::fitted_camera,
  rectangles::Rectangles,
};

/// One camera and pipeline for the full display.
pub(super) struct Display {
  /// Shared pass resources for all the indicators.
  rectangles: Rectangles,
  /// Most recent camera whose matrix reached the uniform buffer.
  camera: Option<Camera2D>,
}

impl Display {
  /// Creates a rectangle pass for the input demo.
  ///
  /// # Arguments
  /// - `context`: Owner of the display resources.
  ///
  /// # Returns
  /// A display that fits its camera on the first usable draw.
  ///
  /// # Errors
  /// Propagates failure to create the shared view uniform.
  ///
  /// # Panics
  /// May panic if shader compilation or pipeline creation fails.
  pub(super) fn new(context: &mut RenderContext) -> Result<Self, &'static str> {
    return Ok(Self {
      rectangles: Rectangles::new(context)?,
      camera: None,
    });
  }

  /// Builds the track, marker and selection counter render commands.
  ///
  /// # Arguments
  /// - `context`: Render context used for camera uploads.
  /// - `(width, height)`: Physical target dimensions from window events.
  /// - `position`: Normalized horizontal position between -1 and 1.
  /// - `selections`: Number of presses to display.
  /// - `held`: Whether to draw the active selection color.
  ///
  /// # Returns
  /// A full scene pass or no commands during suspension or upload failure.
  pub(super) fn draw(
    &mut self,
    context: &RenderContext,
    (width, height): (u32, u32),
    position: f32,
    selections: u32,
    held: bool,
  ) -> Vec<RenderCommand> {
    if width == 0 || height == 0 {
      return Vec::new();
    }

    let viewport = ViewportBuilder::new().build(width, height);
    if self.camera.as_ref().map(Camera::viewport) != Some(&viewport) {
      let camera = match fitted_camera(&viewport) {
        Ok(camera) => camera,
        Err(error) => {
          logging::error!("Cannot frame input display: {}", error);
          return Vec::new();
        }
      };
      if let Err(error) = self.rectangles.upload(context, &camera) {
        logging::error!("Cannot upload input camera: {}", error);
        return Vec::new();
      }
      self.camera = Some(camera);
    }

    let mut commands = self.rectangles.begin(&viewport);
    let accent = if held {
      [1.0, 0.55, 0.08]
    } else {
      [0.06, 0.85, 0.68]
    };

    let mut rectangle = |x, y, horizontal, vertical, color| {
      self
        .rectangles
        .add(&mut commands, [x, y], [horizontal, vertical], color);
    };

    let track = [0.10, 0.17, 0.27];
    rectangle(0.0, -0.38, 0.8, 0.008, track);

    for tick in -4..=4 {
      rectangle(tick as f32 * 0.2, -0.38, 0.004, 0.04, track);
    }

    rectangle(position * 0.8, -0.38, 0.03, 0.10, accent);

    // Seven segments per digit, clockwise from the top, then the middle.
    let digits = format!("{selections:03}");

    let segments = [
      (0.0, 0.14, 0.034, 0.012),
      (0.04, 0.07, 0.007, 0.056),
      (0.04, -0.07, 0.007, 0.056),
      (0.0, -0.14, 0.034, 0.012),
      (-0.04, -0.07, 0.007, 0.056),
      (-0.04, 0.07, 0.007, 0.056),
      (0.0, 0.0, 0.034, 0.012),
    ];
    let masks = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];

    for (index, digit) in digits.bytes().enumerate() {
      let center = (index as f32 - (digits.len() - 1) as f32 / 2.0) * 0.14;
      let mask = masks[(digit - b'0') as usize];

      for (bit, (x, y, horizontal, vertical)) in segments.iter().enumerate() {
        if mask & (1 << bit) != 0 {
          rectangle(center + x, 0.25 + y, *horizontal, *vertical, accent);
        }
      }
    }

    commands.push(RenderCommand::EndRenderPass);

    return commands;
  }
}
