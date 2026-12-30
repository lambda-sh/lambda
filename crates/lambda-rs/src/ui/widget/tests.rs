//! Exercises widget dispatch through trait objects and event callbacks.

use super::*;
use crate::ui::{
  arena::Arena,
  test_widgets::{
    Heading,
    Slider,
  },
  EventPhase,
  Invalidation,
  UiRecorder,
};

/// Calling through `dyn Widget` must preserve each control's behavior.
///
/// Give both controls the same bounds and width limit. The heading
/// measures 20 pixels high and accepts a hit at the top edge. The
/// focusable slider measures 12 pixels high and excludes its top two
/// pixels. Both exclude the right edge. The shared recorder must accept
/// the heading's empty list followed by the slider's two fills.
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

/// The default handler leaves a focus notification unclaimed.
///
/// After the heading's default handler runs, the event must still be
/// available and no work may be pending. Passing the same notification
/// to the slider checks that an override can still claim it and request
/// a repaint without requesting layout.
#[test]
fn default_event_handler_leaves_the_route_unchanged() {
  let mut arena = Arena::new().unwrap();
  let target = arena.insert(Heading::default()).id();
  let event = UiEvent::FocusGained;

  let mut handled = false;
  let mut context = PropagationContext {
    target,
    current: target,
    phase: EventPhase::Target,
    handled: &mut handled,
    invalidation: None,
  };

  Heading::default().on_event(&event, &mut context);
  assert!(!context.is_handled());
  assert_eq!(context.invalidation, None);

  Slider::default().on_event(&event, &mut context);
  assert!(context.is_handled());
  assert_eq!(context.invalidation, Some(Invalidation::Paint));
}

/// Claiming an event twice in capture leaves it handled for the whole route.
///
/// Simulate capture, target and bubble with one shared flag. The target
/// ID must stay fixed as the current widget changes. The slider must
/// skip its usual repaint because the event is already handled. Within
/// each callback, a layout request must survive a later paint request.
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
    assert_eq!(context.phase(), phase);
    assert!(context.is_handled());
    assert_eq!(context.invalidation, None);

    context.invalidate(Invalidation::Paint);
    context.invalidate(Invalidation::Layout);
    context.invalidate(Invalidation::Paint);
    assert_eq!(context.invalidation, Some(Invalidation::Layout));
  }
}
