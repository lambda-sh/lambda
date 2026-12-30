//! The object-safe interface implemented by each control.

use std::any::Any;

use super::{
  Constraints,
  Extent,
  Point,
  PropagationContext,
  Rect,
  UiDrawList,
  UiEvent,
  UiRenderContext,
};

/// A control that measures its content, receives input and records its draws.
///
/// A widget owns its content and remembers the last rectangle assigned by
/// layout. All geometry uses logical pixels. Implementations can share
/// resources through owned handles but cannot borrow from a shorter-lived
/// application stack frame because [`Any`] requires a static type.
pub trait Widget: Any {
  /// Reads the most recently assigned layout rectangle.
  ///
  /// # Returns
  /// The exact bounds given to [`Widget::set_bounds`], or the widget's
  /// initial rectangle before its first arrangement.
  fn bounds(&self) -> Rect;

  /// Stores the assigned rectangle for painting and hit testing.
  ///
  /// # Arguments
  /// - `bounds` - Final rectangle in logical pixels, including its origin.
  fn set_bounds(&mut self, bounds: Rect);

  /// Measures content independently of its last position.
  ///
  /// # Arguments
  /// - `constraints` - Per-axis limits in logical pixels, possibly unbounded.
  ///
  /// # Returns
  /// The desired finite, nonnegative size. Measurement must not mutate
  /// the widget tree.
  fn measure(&self, constraints: Constraints) -> Extent;

  /// Tests the widget's shape after ancestor clipping.
  ///
  /// # Arguments
  /// - `point` - Position in the same logical coordinates as the bounds.
  ///
  /// # Returns
  /// True for a hit, false for a miss. The default uses [`Rect::contains`].
  fn hit_test(&self, point: Point) -> bool {
    return self.bounds().contains(point);
  }

  /// Reports whether this widget can receive keyboard focus.
  ///
  /// # Returns
  /// True to participate in focus selection, false by default.
  fn focusable(&self) -> bool {
    return false;
  }

  /// Observes one event on its route. The default leaves it unclaimed.
  ///
  /// Check [`PropagationContext::is_handled`] before acting on an event.
  /// If this widget handles it, call [`PropagationContext::mark_handled`]
  /// so later handlers can see that the action has already run.
  ///
  /// # Arguments
  /// - `_event` - Immutable data shared with the other handlers.
  /// - `_context` - Phase, claim and invalidation access for this call only.
  fn on_event(
    &mut self,
    _event: &UiEvent,
    _context: &mut PropagationContext<'_>,
  ) {
  }

  /// Records the widget's appearance in paint order.
  ///
  /// Call [`UiRenderContext::draw_list`] once, append the widget's draws
  /// and return the finished list. For an empty widget, return
  /// `context.draw_list().finish()`.
  ///
  /// # Arguments
  /// - `context` - Shared recording storage borrowed for this callback.
  ///
  /// # Returns
  /// The group finished during this call, which may be empty.
  fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList;
}

#[cfg(test)]
mod tests;
