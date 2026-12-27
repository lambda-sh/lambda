//! Two application controls with different measurement and input behavior.

use super::*;
use crate::ui::{
  arena::Arena,
  EventPhase,
  InputRoute,
  Invalidation,
  UiRecorder,
};

/// A passive heading with no paint until the application supplies text.
#[derive(Default)]
pub(in crate::ui) struct Heading {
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
pub(in crate::ui) struct Slider {
  /// Assigned logical track rectangle.
  bounds: Rect,
  /// Normalized volume represented by the second fill.
  pub(in crate::ui) value: f32,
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

/// Mixed dynamic widgets retain their own measurements, hit tests and paint.
#[test]
fn heterogeneous_widgets_share_a_recorder() {
  let mut heading = Heading::default();
  let mut slider = Slider::default();
  let bounds = Rect::new(5.0, 10.0, 100.0, 20.0).unwrap();
  let widgets: [&mut dyn Widget; 2] = [&mut heading, &mut slider];
  let mut recorder = UiRecorder::new().unwrap();

  for (index, widget) in widgets.into_iter().enumerate() {
    widget.set_bounds(bounds);
    assert_eq!(widget.bounds(), bounds);
    let size = widget.measure(Constraints::new(Some(100.0), None).unwrap());
    assert_eq!(size.width, 100.0);
    assert_eq!(size.height, [20.0, 12.0][index]);
    assert_eq!(widget.focusable(), index == 1);
    assert_eq!(widget.hit_test(Point { x: 5.0, y: 10.0 }), index == 0);
    assert!(widget.hit_test(Point { x: 5.0, y: 12.0 }));
    assert!(!widget.hit_test(Point { x: 105.0, y: 12.0 }));
    let group = recorder.record(widget).unwrap();
    assert_eq!(group.len(), index * 2);
    assert_eq!(group.is_empty(), index == 0);
  }
}

/// The default handler observes without claiming or scheduling an update.
#[test]
fn default_event_handler_leaves_the_route_unchanged() {
  let mut arena = Arena::new().unwrap();
  let target = arena.insert(Heading::default()).id();
  let mut handled = false;
  let mut context = PropagationContext {
    target,
    current: target,
    phase: EventPhase::Target,
    handled: &mut handled,
    invalidation: None,
  };
  let event = UiEvent::FocusGained;
  Heading::default().on_event(&event, &mut context);
  assert!(!context.is_handled());
  assert_eq!(context.invalidation, None);

  Slider::default().on_event(&event, &mut context);
  assert!(context.is_handled());
  assert_eq!(context.invalidation, Some(Invalidation::Paint));
}

/// A capture claim survives both subsequent phases and repeated claims.
#[test]
fn handlers_share_a_monotonic_claim() {
  let mut arena = Arena::new().unwrap();
  let parent = arena.insert(Heading::default()).id();
  let target = arena.insert(Slider::default()).id();
  let mut handled = false;
  let event = UiEvent::FocusGained;
  for (phase, current) in [
    (EventPhase::Capture, parent),
    (EventPhase::Target, target),
    (EventPhase::Bubble, parent),
  ] {
    let mut context = PropagationContext {
      target,
      current,
      phase,
      handled: &mut handled,
      invalidation: None,
    };
    if phase == EventPhase::Capture {
      context.mark_handled();
      context.mark_handled();
    }
    Slider::default().on_event(&event, &mut context);
    assert_eq!(context.target(), target);
    assert_eq!(context.current(), current);
    assert!(context.is_handled());
    assert_eq!(context.invalidation, None);
    context.invalidate(Invalidation::Paint);
    context.invalidate(Invalidation::Layout);
    context.invalidate(Invalidation::Paint);
    assert_eq!(context.invalidation, Some(Invalidation::Layout));
  }
  assert!(InputRoute::Gameplay.forward_to_gameplay());
  assert!(!InputRoute::Ui.forward_to_gameplay());
}
