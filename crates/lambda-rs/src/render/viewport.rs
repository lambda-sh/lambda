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

#[cfg(test)]
thread_local! {
  /// Counts complete rectangle validations on the current thread.
  pub(super) static CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Pixel and depth mapping for subsequent draws.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewport {
  /// Left edge in destination pixels.
  pub x: u32,
  /// Top edge in destination pixels.
  pub y: u32,
  /// Positive width in pixels.
  pub width: u32,
  /// Positive height in pixels.
  pub height: u32,
  /// Finite depth at zero, between zero and `max_depth` inclusive.
  pub min_depth: f32,
  /// Finite depth at one, between `min_depth` and one inclusive.
  pub max_depth: f32,
}

impl Viewport {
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
pub(super) enum ViewportScissorUpdate<'a> {
  /// Only the mapping changes.
  Viewport(&'a Viewport),
  /// Only the absolute clip changes.
  Scissor(ScissorRect),
  /// An explicit combined command changes both.
  Both(&'a Viewport),
  /// The named pass command initializes the mapping and matching clip.
  Reset(&'static str, &'a Viewport),
}

impl<'a> ViewportScissorUpdate<'a> {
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
    #[cfg(test)]
    CHECKS.set(CHECKS.get() + 1);

    let (command, mapping, rect) = match self {
      Self::Scissor(rect) => ("SetScissor", None, rect),
      Self::Viewport(view) => ("SetViewport", Some(view), view.into()),
      Self::Both(view) => ("SetViewportAndScissor", Some(view), view.into()),
      Self::Reset(begin_command_name, view) => {
        (begin_command_name, Some(view), view.into())
      }
    };
    let [width, height] = size;
    let fits = |origin: u32, length: u32, limit| {
      return length > 0
        && origin.checked_add(length).is_some_and(|end| end <= limit);
    };
    if !fits(rect.x, rect.width, width) || !fits(rect.y, rect.height, height) {
      return Err(RenderPassError::Validation(format!(
        "{command}: {rect:?} must have positive dimensions and fit inside {width}x{height}"
      )));
    }
    if let Some(view) = mapping {
      if !(0.0..=1.0).contains(&view.min_depth)
        || !(view.min_depth..=1.0).contains(&view.max_depth)
      {
        return Err(RenderPassError::Validation(format!(
          "{command}: {view:?} requires finite 0 <= min_depth <= max_depth <= 1 on {width}x{height}"
        )));
      }
    }

    let clip = (!matches!(self, Self::Viewport(_))).then_some(rect);
    return Ok((mapping, clip));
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
      let clip = ViewportScissorUpdate::Scissor((&view).into());
      for update in [
        ViewportScissorUpdate::Viewport(&view),
        ViewportScissorUpdate::Both(&view),
        clip,
      ] {
        assert_eq!(update.checked([64, 32]).is_ok(), valid);
      }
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
      assert_eq!(
        ViewportScissorUpdate::Viewport(&view)
          .checked([1, 1])
          .is_ok(),
        valid
      );
      let clip = ViewportScissorUpdate::Scissor((&view).into());
      assert!(clip.checked([1, 1]).is_ok());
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
    let rect = ScissorRect::from(&viewport);
    assert_eq!((rect.x, rect.y, rect.width, rect.height), (1, 2, 3, 4));
  }
}
