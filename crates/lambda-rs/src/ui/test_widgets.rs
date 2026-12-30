//! Widgets shared by the arena, recorder and widget contract tests.
//!
//! The heading uses the default event and hit-test behavior. The slider
//! overrides both. Neither implements `Clone` or `Copy`, so a typed handle
//! must be copyable independently of the widget it identifies.

use super::{
  Constraints,
  EventPhase,
  Extent,
  Invalidation,
  Point,
  PropagationContext,
  Rect,
  UiDrawList,
  UiEvent,
  UiRenderContext,
  Widget,
};

/// A passive heading that uses the default hit test and draws nothing.
#[derive(Default)]
pub(super) struct Heading {
  /// Latest logical rectangle.
  bounds: Rect,
}

impl Widget for Heading {
  /// Reads the assigned heading rectangle.
  ///
  /// # Returns
  /// The stored bounds in logical pixels.
  fn bounds(&self) -> Rect {
    return self.bounds;
  }

  /// Places the heading.
  ///
  /// # Arguments
  /// - `bounds` - Rectangle in logical pixels.
  fn set_bounds(&mut self, bounds: Rect) {
    self.bounds = bounds;
  }

  /// Measures a single heading line.
  ///
  /// # Arguments
  /// - `constraints` - Available logical width and height.
  ///
  /// # Returns
  /// Up to 120 by 20 logical pixels.
  fn measure(&self, constraints: Constraints) -> Extent {
    return Extent {
      width: constraints.max_width().unwrap_or(120.0).min(120.0),
      height: constraints.max_height().unwrap_or(20.0).min(20.0),
    };
  }

  /// Leaves the heading blank.
  ///
  /// # Arguments
  /// - `context` - Current recording callback.
  ///
  /// # Returns
  /// This heading's empty group.
  fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList {
    return context.draw_list().finish();
  }
}

/// An interactive volume control with a narrow hit region.
#[derive(Default)]
pub(super) struct Slider {
  /// Assigned logical track rectangle.
  bounds: Rect,
  /// Normalized volume represented by the second fill.
  pub(super) value: f32,
}

impl Widget for Slider {
  /// Reads the track position.
  ///
  /// # Returns
  /// The assigned logical rectangle.
  fn bounds(&self) -> Rect {
    return self.bounds;
  }

  /// Places the track.
  ///
  /// # Arguments
  /// - `bounds` - Rectangle in logical pixels.
  fn set_bounds(&mut self, bounds: Rect) {
    self.bounds = bounds;
  }

  /// Uses the width offered by the parent.
  ///
  /// # Arguments
  /// - `constraints` - Available size in logical pixels.
  ///
  /// # Returns
  /// A track up to 12 pixels high, using 160 pixels for intrinsic width.
  fn measure(&self, constraints: Constraints) -> Extent {
    return Extent {
      width: constraints.max_width().unwrap_or(160.0),
      height: constraints.max_height().unwrap_or(12.0).min(12.0),
    };
  }

  /// Excludes the top two pixels of track padding.
  ///
  /// # Arguments
  /// - `point` - Candidate logical position.
  ///
  /// # Returns
  /// True inside the active track and false in padding or outside.
  fn hit_test(&self, point: Point) -> bool {
    return self.bounds.contains(point) && point.y >= self.bounds.y + 2.0;
  }

  /// Makes the slider eligible for focus.
  ///
  /// # Returns
  /// Always true for this fixture.
  fn focusable(&self) -> bool {
    return true;
  }

  /// Responds to an unclaimed focus change at the target.
  ///
  /// # Arguments
  /// - `event` - Shared notification.
  /// - `context` - Phase, handling and invalidation for this callback.
  fn on_event(
    &mut self,
    event: &UiEvent,
    context: &mut PropagationContext<'_>,
  ) {
    if !context.is_handled()
      && context.phase() == EventPhase::Target
      && matches!(event, UiEvent::FocusGained)
    {
      context.mark_handled();
      context.invalidate(Invalidation::Paint);
    }
  }

  /// Paints the track before the filled portion.
  ///
  /// # Arguments
  /// - `context` - Recorder for this slider.
  ///
  /// # Returns
  /// Two ordered rectangle operations.
  fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList {
    let mut draws = context.draw_list();
    draws.fill_rect(self.bounds, [0.0, 0.0, 0.0, 1.0]);

    let fill = Rect {
      width: self.bounds.width * self.value,
      ..self.bounds
    };
    draws.fill_rect(fill, [1.0; 4]);

    return draws.finish();
  }
}
