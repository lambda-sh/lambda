//! Viewport and scissor state for a render pass.
//!
//! Both rectangles use physical pixels from the destination's top left.
//! The right and bottom edges are exclusive.

use super::encoder::RenderPassError;

/// An absolute clip for draws, independent of viewport and depth mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScissorRect {
  /// Left edge in pixels.
  pub x: u32,
  /// Top edge in pixels.
  pub y: u32,
  /// Positive horizontal extent in pixels.
  pub width: u32,
  /// Positive vertical extent in pixels.
  pub height: u32,
}

impl From<&Viewport> for ScissorRect {
  /// Copies the pixel bounds, ignoring depth.
  ///
  /// # Arguments
  /// - `viewport` - Source mapping in destination coordinates.
  ///
  /// # Returns
  /// A clip with the same origin and dimensions.
  fn from(viewport: &Viewport) -> Self {
    return Self {
      x: viewport.x,
      y: viewport.y,
      width: viewport.width,
      height: viewport.height,
    };
  }
}

impl ScissorRect {
  /// Checks both edges without wrapping or truncating coordinates.
  ///
  /// # Arguments
  /// - `command` - Operation requesting this rectangle.
  /// - `size` - Destination width and height in physical pixels.
  ///
  /// # Returns
  /// Success for a nonempty rectangle entirely inside the destination.
  ///
  /// # Errors
  /// Reports empty, overflowing or out-of-bounds rectangles.
  pub(super) fn validate(
    self,
    command: &str,
    size: [u32; 2],
  ) -> Result<(), RenderPassError> {
    if self.width == 0
      || self.height == 0
      || self
        .x
        .checked_add(self.width)
        .is_none_or(|end| end > size[0])
      || self
        .y
        .checked_add(self.height)
        .is_none_or(|end| end > size[1])
    {
      return Err(RenderPassError::Validation(format!(
        "{command}: {self:?} must have positive dimensions and fit inside {}x{}",
        size[0], size[1]
      )));
    }
    return Ok(());
  }
}

/// Pixel and depth mapping for subsequent draws.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewport {
  pub x: u32,
  pub y: u32,
  pub width: u32,
  pub height: u32,
  pub min_depth: f32,
  pub max_depth: f32,
}

impl Viewport {
  /// Checks the current pixel and depth fields before encoding.
  ///
  /// # Arguments
  /// - `command` - Operation requesting this viewport.
  /// - `size` - Destination width and height in physical pixels.
  ///
  /// # Returns
  /// Success for an in-bounds viewport with ordered unit depths.
  ///
  /// # Errors
  /// Reports invalid bounds or non-finite, reversed or out-of-range depths.
  pub(super) fn validate(
    &self,
    command: &str,
    size: [u32; 2],
  ) -> Result<(), RenderPassError> {
    ScissorRect::from(self).validate(command, size)?;
    if !(0.0..=1.0).contains(&self.min_depth)
      || !(self.min_depth..=1.0).contains(&self.max_depth)
    {
      return Err(RenderPassError::Validation(format!(
        "{command}: {self:?} requires finite 0 <= min_depth <= max_depth <= 1 on {}x{}",
        size[0], size[1]
      )));
    }
    return Ok(());
  }

  pub(crate) fn viewport_f32(&self) -> (f32, f32, f32, f32, f32, f32) {
    (
      self.x as f32,
      self.y as f32,
      self.width as f32,
      self.height as f32,
      self.min_depth,
      self.max_depth,
    )
  }
}

/// One requested state change. Preserve the source for errors and timing.
#[derive(Clone, Copy)]
pub(super) enum Update<'a> {
  /// Only the mapping changes.
  Viewport(&'a Viewport),
  /// The named operation changes only the clip.
  Scissor(&'static str, ScissorRect),
  /// An explicit combined command changes both.
  Both(&'a Viewport),
  /// Pass initialization or a legacy operation also resets the clip.
  Reset(&'static str, &'a Viewport),
}

impl<'a> Update<'a> {
  /// Validates the whole update before either change can take effect.
  ///
  /// # Arguments
  /// - `size` - Current destination width and height in pixels.
  ///
  /// # Returns
  /// The new mapping and clip. Each absent value preserves that state.
  ///
  /// # Errors
  /// Reports invalid pixel bounds or viewport depths.
  pub(super) fn checked(
    self,
    size: [u32; 2],
  ) -> Result<(Option<&'a Viewport>, Option<ScissorRect>), RenderPassError> {
    let (command, viewport) = match self {
      Self::Scissor(command, rect) => {
        rect.validate(command, size)?;
        return Ok((None, Some(rect)));
      }
      Self::Viewport(view) => ("SetViewport", view),
      Self::Both(view) => ("SetViewportAndScissor", view),
      Self::Reset(command, view) => (command, view),
    };
    viewport.validate(command, size)?;

    let clip = (!matches!(self, Self::Viewport(_))).then(|| viewport.into());
    return Ok((Some(viewport), clip));
  }
}

/// Builder for viewports used within a render pass.
pub struct ViewportBuilder {
  x: i32,
  y: i32,
  min_depth: f32,
  max_depth: f32,
}

impl Default for ViewportBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl ViewportBuilder {
  /// Creates a new viewport builder.
  pub fn new() -> Self {
    Self {
      x: 0,
      y: 0,
      min_depth: 0.0,
      max_depth: 1.0,
    }
  }

  /// Set the top‑left coordinates for the viewport and scissor.
  pub fn with_coordinates(mut self, x: i32, y: i32) -> Self {
    self.x = x;
    self.y = y;
    self
  }

  /// Builds a viewport.
  pub fn build(self, width: u32, height: u32) -> Viewport {
    Viewport {
      x: self.x.max(0) as u32,
      y: self.y.max(0) as u32,
      width,
      height,
      min_depth: self.min_depth,
      max_depth: self.max_depth,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Both types accept exact edges and reject empty or overflowing axes.
  ///
  /// # Panics
  /// Fails if the two checks disagree or accept invalid pixel bounds.
  #[test]
  fn checks_both_axes_after_public_field_edits() {
    for (x, y, width, height, valid) in [
      (1, 2, 63, 30, true),
      (2, 3, 1, 1, true),
      (0, 0, 0, 1, false),
      (0, 0, 1, 0, false),
      (1, 0, 64, 1, false),
      (0, 1, 1, 32, false),
      (u32::MAX, 0, 2, 1, false),
      (0, u32::MAX, 1, 2, false),
    ] {
      let mut view = ViewportBuilder::new().build(width, height);
      view.x = x;
      view.y = y;
      let clip = ScissorRect::from(&view);

      assert_eq!(view.validate("viewport", [64, 32]).is_ok(), valid);
      assert_eq!(clip.validate("clip", [64, 32]).is_ok(), valid);
    }
  }

  /// Only viewports constrain the depth endpoints.
  ///
  /// # Panics
  /// Fails if a depth error affects the clip or escapes validation.
  #[test]
  fn accepts_only_finite_ordered_unit_depths() {
    let mut view = ViewportBuilder::new().build(1, 1);
    for (min, max, valid) in [
      (0.0, 1.0, true),
      (0.5, 0.5, true),
      (0.8, 0.2, false),
      (-0.1, 1.0, false),
      (0.0, 1.1, false),
      (f32::NEG_INFINITY, 1.0, false),
      (0.0, f32::INFINITY, false),
      (f32::NAN, 1.0, false),
      (0.0, f32::NAN, false),
    ] {
      view.min_depth = min;
      view.max_depth = max;
      assert_eq!(view.validate("viewport", [1, 1]).is_ok(), valid);
      assert!(ScissorRect::from(&view).validate("clip", [1, 1]).is_ok());
    }
  }

  /// Ensures negative viewport coordinates are clamped to zero to avoid
  /// underflow when converting into unsigned pixel coordinates.
  #[test]
  fn viewport_builder_clamps_negative_coordinates() {
    let viewport = ViewportBuilder::new()
      .with_coordinates(-10, -20)
      .build(3, 4);
    assert_eq!(viewport.x, 0);
    assert_eq!(viewport.y, 0);
    assert_eq!(viewport.width, 3);
    assert_eq!(viewport.height, 4);
  }

  /// Ensures helper methods return the expected tuple forms used by the
  /// platform viewport/scissor APIs.
  #[test]
  fn viewport_helpers_return_expected_tuples() {
    let viewport = Viewport {
      x: 1,
      y: 2,
      width: 3,
      height: 4,
      min_depth: 0.25,
      max_depth: 0.75,
    };

    assert_eq!(viewport.viewport_f32(), (1.0, 2.0, 3.0, 4.0, 0.25, 0.75));
    assert_eq!(
      ScissorRect::from(&viewport),
      ScissorRect {
        x: 1,
        y: 2,
        width: 3,
        height: 4
      }
    );
  }
}
