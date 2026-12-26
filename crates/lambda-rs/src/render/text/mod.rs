//! Place immutable text layouts in physical screen or 2D world coordinates.
//!
//! A draw captures its camera at construction. Rebuild the placement when
//! the view changes and retain the layout while content and constraints match.
//!
//! Enable `text-rendering` to record a [`TextBatch`] inside a color pass.
//! This example builds the command without submitting it. Use an attached
//! pass and its active viewport when rendering. Rebind the pipeline,
//! buffers, bind groups and immediates before drawing other geometry.
//!
//! Here `fonts` is the path to the application's font directory.
//!
//! ```
//! use lambda::{
//!   render::{
//!     camera::Camera2DBuilder, command::RenderCommand,
//!     text::{TextBatch, TextDraw, TextTechnique}, viewport::ViewportBuilder,
//!   },
//!   text::{Font, FontFamily, TextLayoutBuilder},
//! };
//!
//! # if !cfg!(lambda_text_fixtures) { return Ok(()); }
//! # let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
//! #   .join("../../demos/render/assets/fonts/fixtures");
//! let font = Font::from_file(&fonts.join("latin-variable.ttf"))?;
//! let label = TextLayoutBuilder::new(&FontFamily::new(&font), 16.0)
//!   .build("Alex")?;
//! let viewport = ViewportBuilder::new().build(800, 600);
//! let camera = Camera2DBuilder::new().build(&viewport)?;
//! let screen = TextDraw::screen(&label, [12.0, 24.0]).with_scale(1.5);
//! let pointer = [15.0, 24.0];
//! let caret = label.caret(label.hit_test(screen.to_local(pointer)?)?)?;
//! assert_eq!(caret.size[0], 0.0);
//!
//! let mut batch = TextBatch::new();
//! batch.push(screen);
//! batch.push(TextDraw::anchored(&label, &camera, [2.0, 4.0]));
//! batch.push(
//!   TextDraw::world(&label, &camera, [0.0, 0.0])
//!     .with_scale(0.05)
//!     .with_technique(TextTechnique::Sdf),
//! );
//! let command = RenderCommand::DrawText { batch };
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod atlas;
mod batch;
#[cfg(all(test, lambda_text_fixtures, feature = "text-markup"))]
mod benchmark_tests;
mod pipeline;
mod prepare;
#[cfg(all(test, lambda_text_fixtures))]
pub(super) mod recovery;
mod submission;
#[cfg(all(
  test,
  lambda_text_fixtures,
  feature = "profiling-render",
  feature = "profiling-runtime",
  feature = "profiling-gpu"
))]
mod text_profile;

use std::{
  fmt,
  sync::Arc,
};

pub(super) use prepare::State;

use super::{
  camera::Camera2D,
  viewport::Viewport,
};
use crate::text::{
  TextError,
  TextLayout,
};

/// Selects the glyph image representation for an entire draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextTechnique {
  /// Use bitmaps for upright text and distance fields for world geometry.
  #[default]
  Auto,
  /// Rasterize coverage at the rounded physical display size.
  Bitmap,
  /// Reuse a fixed-resolution signed distance field across display scales.
  Sdf,
}

/// Coordinate system and immutable camera state captured by a draw.
#[derive(Clone)]
enum Placement {
  /// The origin is already in physical target coordinates.
  Screen,
  /// Project only the anchor, keeping the glyph axes screen-aligned.
  Anchored(Camera2D),
  /// Project the whole layout, converting downward local Y to upward world Y.
  World(Camera2D),
}

/// A positioned, independently styled snapshot of a text layout.
#[derive(Clone)]
pub struct TextDraw {
  /// Retained geometry and per-glyph paint.
  layout: TextLayout,
  /// The original view, including its viewport offset and zoom.
  placement: Placement,
  /// Top-left layout anchor in target pixels or world units.
  origin: [f32; 2],
  /// Target pixels or world units per logical layout pixel.
  scale: f32,
  /// Straight linear multiplier applied after span colors.
  tint: [f32; 4],
  /// Optional physical target rectangle. Its depth fields are ignored.
  clip: Option<Viewport>,
  /// Requested image generation strategy before resolving automatic mode.
  technique: TextTechnique,
}

impl fmt::Debug for TextDraw {
  /// Reports placement settings without printing text, fonts or matrices.
  ///
  /// # Arguments
  /// - `formatter` - Diagnostic destination.
  ///
  /// # Returns
  /// Success after writing the draw summary.
  ///
  /// # Errors
  /// Propagates formatting errors from the destination.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    let space = match self.placement {
      Placement::Screen => "screen",
      Placement::Anchored(_) => "anchored",
      Placement::World(_) => "world",
    };
    return formatter
      .debug_struct("TextDraw")
      .field("size", &self.layout.size())
      .field("space", &space)
      .field("origin", &self.origin)
      .field("scale", &self.scale)
      .field("tint", &self.tint)
      .field("clip", &self.clip)
      .field("technique", &self.resolved_technique())
      .finish();
  }
}

impl TextDraw {
  /// Places an upright layout in physical target pixels.
  ///
  /// # Arguments
  /// - `layout` - Shared text and geometry to retain.
  /// - `origin` - Top-left anchor relative to the target, including any
  ///   viewport offset.
  ///
  /// # Returns
  /// A draw at unit scale with white tint, automatic technique and no clip.
  pub fn screen(layout: &TextLayout, origin: [f32; 2]) -> Self {
    return Self {
      layout: layout.clone(),
      placement: Placement::Screen,
      origin,
      scale: 1.0,
      tint: [1.0; 4],
      clip: None,
      technique: TextTechnique::Auto,
    };
  }

  /// Anchors upright text at a point in the scene.
  ///
  /// # Arguments
  /// - `layout` - Shared text and geometry to retain.
  /// - `camera` - View to snapshot for projection of the anchor.
  /// - `point` - Top-left anchor in world units.
  ///
  /// # Returns
  /// A draw whose text size and orientation are independent of camera zoom
  /// and rotation.
  pub fn anchored(
    layout: &TextLayout,
    camera: &Camera2D,
    point: [f32; 2],
  ) -> Self {
    return Self {
      placement: Placement::Anchored(camera.clone()),
      ..Self::screen(layout, point)
    };
  }

  /// Places a layout on the 2D world plane.
  ///
  /// # Arguments
  /// - `layout` - Shared text and geometry to retain.
  /// - `camera` - View to snapshot for projection and picking.
  /// - `point` - Top-left anchor in world units.
  ///
  /// # Returns
  /// A draw that scales and turns with the scene.
  pub fn world(
    layout: &TextLayout,
    camera: &Camera2D,
    point: [f32; 2],
  ) -> Self {
    return Self {
      placement: Placement::World(camera.clone()),
      ..Self::screen(layout, point)
    };
  }

  /// Sets the conversion from logical layout pixels.
  ///
  /// # Arguments
  /// - `scale` - Positive finite world units per pixel for world text,
  ///   otherwise physical pixels per layout pixel.
  ///
  /// # Returns
  /// The draw with the replacement scale, checked at transformation time.
  #[must_use]
  pub fn with_scale(mut self, scale: f32) -> Self {
    self.scale = scale;
    return self;
  }

  /// Multiplies every span's color without changing the retained layout.
  ///
  /// # Arguments
  /// - `tint` - Straight linear red, green, blue and alpha in `[0, 1]`.
  ///
  /// # Returns
  /// The draw with the replacement tint.
  #[must_use]
  pub fn with_tint(mut self, tint: [f32; 4]) -> Self {
    self.tint = tint;
    return self;
  }

  /// Limits drawing without constraining pointer conversion.
  ///
  /// # Arguments
  /// - `clip` - Half-open physical rectangle relative to the target.
  ///   Depth fields have no effect.
  ///
  /// # Returns
  /// The draw with a snapshot of the clip.
  #[must_use]
  pub fn with_clip(mut self, clip: &Viewport) -> Self {
    self.clip = Some(clip.clone());
    return self;
  }

  /// Overrides image generation across every span.
  ///
  /// # Arguments
  /// - `technique` - Preferred representation or automatic selection.
  ///
  /// # Returns
  /// The draw with unchanged layout and coordinate conversions.
  #[must_use]
  pub fn with_technique(mut self, technique: TextTechnique) -> Self {
    self.technique = technique;
    return self;
  }

  /// Selects the representation after applying the last override.
  ///
  /// # Returns
  /// Bitmap or signed distance field, with automatic mode resolved.
  fn resolved_technique(&self) -> TextTechnique {
    return match self.technique {
      TextTechnique::Auto if matches!(self.placement, Placement::World(_)) => {
        TextTechnique::Sdf
      }
      TextTechnique::Auto => TextTechnique::Bitmap,
      explicit => explicit,
    };
  }

  /// Projects a local point into fractional physical target pixels.
  ///
  /// # Arguments
  /// - `local` - Logical pixels measured right and down from the layout origin.
  ///
  /// # Returns
  /// Target coordinates including any camera viewport offset.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidGeometry`] for nonfinite coordinates,
  /// nonpositive scale or a world point outside camera precision.
  pub fn to_target(&self, local: [f32; 2]) -> Result<[f64; 2], TextError> {
    return self.projection()?.project(local.map(f64::from));
  }

  /// Converts a target point for local hit testing, even outside the clip.
  ///
  /// Invert offsets relative to the projected anchor so small features
  /// remain pickable far from the world origin.
  ///
  /// # Arguments
  /// - `target` - Physical target pixels, including any viewport offset.
  ///
  /// # Returns
  /// Logical pixels relative to the layout origin, with Y increasing down.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidGeometry`] on nonfinite input, invalid
  /// scale or an unrepresentable world or layout coordinate.
  pub fn to_local(&self, target: [f64; 2]) -> Result<[f32; 2], TextError> {
    let projection = self.projection()?;
    if !target.iter().all(|value| value.is_finite()) {
      return Err(invalid("target", "expected finite target coordinates"));
    }
    let [cosine, sine] = projection.right;
    let horizontal = (target[0] - projection.anchor[0]) / projection.pixels;
    let vertical = (target[1] - projection.anchor[1]) / projection.pixels;
    let local = [
      cosine * horizontal + sine * vertical,
      cosine * vertical - sine * horizontal,
    ];
    projection.validate_world(local)?;
    return narrow(local, "local");
  }

  /// Resolves the scale, axes and anchor once for the entire draw.
  ///
  /// # Returns
  /// A projection shared by glyph placement and coordinate queries.
  ///
  /// # Errors
  /// Rejects nonfinite anchors and invalid scales.
  fn projection(&self) -> Result<Projection, TextError> {
    let scale = self.checked_scale()?;
    let anchor = match &self.placement {
      Placement::Screen => self.origin.map(f64::from),
      Placement::Anchored(camera) | Placement::World(camera) => camera
        .world_to_screen(self.origin)
        .map_err(|error| invalid("origin", error.to_string()))?,
    };
    let mut projection = Projection {
      anchor,
      right: [1.0, 0.0],
      pixels: scale,
      technique: self.resolved_technique(),
      world: None,
    };
    if let Placement::World(camera) = &self.placement {
      projection.right = camera.right_axis();
      projection.pixels *= f64::from(camera.zoom());
      projection.world = Some((self.origin.map(f64::from), scale));
    }
    return Ok(projection);
  }

  /// Checks common parameters before either coordinate conversion.
  ///
  /// # Returns
  /// Scale widened for fractional target arithmetic.
  ///
  /// # Errors
  /// Rejects nonfinite anchors or nonpositive or nonfinite scales.
  fn checked_scale(&self) -> Result<f64, TextError> {
    if !self.origin.iter().all(|value| value.is_finite()) {
      return Err(invalid("origin", "expected a finite text anchor"));
    }
    if !self.scale.is_finite() || self.scale <= 0.0 {
      return Err(invalid("scale", "expected a positive finite scale"));
    }
    return Ok(f64::from(self.scale));
  }
}

/// Uniform transform shared by a draw's glyphs, raster keys and picking.
struct Projection {
  /// Physical target coordinates of the layout origin.
  anchor: [f64; 2],
  /// Unit direction of increasing local X on the target.
  right: [f64; 2],
  /// Positive physical pixels per logical layout pixel.
  pixels: f64,
  /// Resolved image representation for this draw.
  technique: TextTechnique,
  /// World origin and units per layout pixel for coordinate range checks.
  world: Option<([f64; 2], f64)>,
}

impl Projection {
  /// Checks the camera range without rounding the projected displacement.
  ///
  /// # Arguments
  /// - `local` - Offset in logical pixels.
  ///
  /// # Errors
  /// Rejects world points outside the camera's finite coordinate range.
  fn validate_world(&self, local: [f64; 2]) -> Result<(), TextError> {
    if let Some(([left, top], scale)) = self.world {
      narrow([left + local[0] * scale, top - local[1] * scale], "world")?;
    }
    return Ok(());
  }

  /// Rotates and scales a displacement before adding the target anchor.
  ///
  /// # Arguments
  /// - `local` - Offset in logical pixels, positive Y down.
  ///
  /// # Returns
  /// Fractional target pixels including the viewport offset.
  ///
  /// # Errors
  /// Rejects nonfinite or unrepresentable layout and world coordinates.
  fn project(&self, local: [f64; 2]) -> Result<[f64; 2], TextError> {
    narrow(local, "local")?;
    self.validate_world(local)?;
    let [cosine, sine] = self.right;
    let [horizontal, vertical] = local;
    return Ok([
      self.anchor[0] + (cosine * horizontal - sine * vertical) * self.pixels,
      self.anchor[1] + (sine * horizontal + cosine * vertical) * self.pixels,
    ]);
  }
}

/// Creates an actionable error for a failed placement conversion.
///
/// # Arguments
/// - `field` - Input or result that could not be represented.
/// - `reason` - Explanation of the failed numeric constraint.
///
/// # Returns
/// A recoverable geometry error without user text.
fn invalid(field: &'static str, reason: impl Into<String>) -> TextError {
  return TextError::InvalidGeometry {
    field,
    reason: reason.into(),
  };
}

/// Narrows an intermediate result only after the arithmetic is complete.
///
/// # Arguments
/// - `point` - World or local result at double precision.
/// - `field` - Coordinate space reported on overflow.
///
/// # Returns
/// Two finite single-precision coordinates.
///
/// # Errors
/// Rejects values outside the finite single-precision range.
fn narrow(point: [f64; 2], field: &'static str) -> Result<[f32; 2], TextError> {
  if !point.iter().all(|value| value.abs() <= f64::from(f32::MAX)) {
    return Err(invalid(field, "coordinate exceeds the finite f32 range"));
  }
  return Ok(point.map(|value| value as f32));
}

/// An ordered collection of draws. Clones share a snapshot until mutation.
#[derive(Clone, Debug, Default)]
pub struct TextBatch {
  /// Shared storage in painter's order, detached on mutation.
  draws: Arc<Vec<TextDraw>>,
}

impl TextBatch {
  /// Creates an empty batch.
  ///
  /// # Returns
  /// A batch ready for its first draw.
  pub fn new() -> Self {
    return Self::default();
  }

  /// Appends a draw while preserving all earlier snapshots.
  ///
  /// # Arguments
  /// - `draw` - Layout, placement and paint to retain by value.
  pub fn push(&mut self, draw: TextDraw) {
    Arc::make_mut(&mut self.draws).push(draw);
  }

  /// Removes every draw, retaining capacity when the storage is unique.
  pub fn clear(&mut self) {
    if let Some(draws) = Arc::get_mut(&mut self.draws) {
      draws.clear();
    } else {
      *self = Self::new();
    }
  }
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
