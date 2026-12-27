//! Host input and the per-handler view of a propagating event.

use super::{
  Point,
  WidgetId,
};
use crate::events::{
  Button,
  Key,
};

/// Modifier keys held at the time of an input sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
  /// Either Shift key is down.
  pub shift: bool,
  /// Either Control key is down.
  pub control: bool,
  /// Either Alt or Option key is down.
  pub alt: bool,
  /// Either Super or Command key is down.
  pub super_key: bool,
}

/// One physical input or window transition supplied by a host.
///
/// Positions stay in physical pixels until mapped into the UI viewport.
/// A button transition uses the last valid sample, which may be absent.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum UiInput {
  /// The pointer entered the window without necessarily supplying a position.
  PointerEntered,
  /// The pointer left the window.
  PointerLeft,
  /// A new pointer sample relative to the window's top left.
  PointerMoved {
    /// Horizontal coordinate in physical pixels.
    x: f64,
    /// Vertical coordinate in physical pixels.
    y: f64,
  },
  /// A physical pointer button went down.
  PointerPressed(Button),
  /// A physical pointer button went up.
  PointerReleased(Button),
  /// A physical keyboard transition.
  Key {
    /// Lambda's key identity and transition.
    key: Key,
    /// True only for a repeated press while the key remains down.
    repeat: bool,
  },
  /// Replace all previous modifier states with this snapshot.
  ModifiersChanged(Modifiers),
  /// True when the host window gains focus, false when it loses focus.
  WindowFocused(bool),
}

/// Data shared unchanged by the handlers of a single event.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum UiEvent {
  /// An input and its logical coordinates at the start of propagation.
  Input {
    /// Original host sample, including physical coordinates where applicable.
    input: UiInput,
    /// Pointer in logical pixels, or `None` without a valid pointer sample.
    position: Option<Point>,
    /// Full modifier state when the event began.
    modifiers: Modifiers,
  },
  /// The widget became the topmost hit at this logical point.
  PointerEntered(Point),
  /// The pointer no longer hovers over this widget.
  PointerLeft,
  /// This widget became the keyboard target.
  FocusGained,
  /// This widget stopped being the keyboard target.
  FocusLost,
}

/// Which part of the root-to-target path receives the current callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventPhase {
  /// An ancestor receives the event on the way to the target.
  Capture,
  /// The target receives the event once.
  Target,
  /// An ancestor receives the event on the way back to the root.
  Bubble,
}

/// The recipient of a physical input after UI handling and default actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRoute {
  /// Consume the input before gameplay mapping and raw callbacks.
  Ui,
  /// Deliver the input to the existing gameplay path.
  Gameplay,
}

impl InputRoute {
  /// Determines whether the host should continue normal input delivery.
  ///
  /// # Returns
  /// True for gameplay input and false for input owned by the UI.
  pub fn forward_to_gameplay(self) -> bool {
    return self == Self::Gameplay;
  }
}

/// Work a widget requests after changing its state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalidation {
  /// The appearance changed without affecting measured geometry.
  Paint,
  /// Size or layout dependencies may have changed. Also requests paint.
  Layout,
}

impl Invalidation {
  /// Preserves the strongest outstanding request for a widget.
  ///
  /// # Arguments
  /// - `pending` - Previous request, or `None` when the widget was clean.
  pub(super) fn merge_into(self, pending: &mut Option<Self>) {
    if *pending != Some(Self::Layout) {
      *pending = Some(self);
    }
  }
}

/// The state a widget can access during one event handler call.
///
/// Access ends when [`Widget::on_event`](super::Widget::on_event) returns.
/// The [target](Self::target) stays fixed for the event, while the
/// [current widget](Self::current) and [phase](Self::phase) describe
/// this particular call.
///
/// If an ancestor [claims the event](Self::mark_handled) during capture,
/// later handlers still run and [`is_handled()`](Self::is_handled) returns
/// true. A slider can check that flag before changing its value to avoid
/// acting on the same key press twice. A handler can independently
/// [request a repaint or layout](Self::invalidate) for its own widget.
pub struct PropagationContext<'event> {
  /// Widget chosen to receive the event before capture began.
  pub(super) target: WidgetId,
  /// Widget whose handler is running, which can be an ancestor of the target.
  pub(super) current: WidgetId,
  /// Whether the handler runs during capture, at the target or during bubbling.
  pub(super) phase: EventPhase,
  /// Borrows the event's shared flag for this call. It starts false for
  /// a new event. Once a handler sets it to true, it stays true through
  /// the remaining phases and suppresses the event's default action.
  pub(super) handled: &'event mut bool,
  /// Work requested by this handler for `current`. Starts at `None` for
  /// each call. A layout request takes precedence over any paint request.
  pub(super) invalidation: Option<Invalidation>,
}

impl PropagationContext<'_> {
  /// Identifies the destination of the event.
  ///
  /// # Returns
  /// The same target ID during capture, target and bubble.
  pub fn target(&self) -> WidgetId {
    return self.target;
  }

  /// Identifies the widget currently handling the event.
  ///
  /// # Returns
  /// The target during its own callback or an ancestor during propagation.
  pub fn current(&self) -> WidgetId {
    return self.current;
  }

  /// Identifies the current phase.
  ///
  /// # Returns
  /// Capture, target or bubble for this callback.
  pub fn phase(&self) -> EventPhase {
    return self.phase;
  }

  /// Checks whether this handler or an earlier one has claimed the event.
  ///
  /// # Returns
  /// True once any handler claims the event, false while still unclaimed.
  pub fn is_handled(&self) -> bool {
    return *self.handled;
  }

  /// Claims the event without suppressing subsequent handlers.
  ///
  /// Call this after acting on an event to suppress its default action.
  /// Repeated calls leave the original claim in place.
  pub fn mark_handled(&mut self) {
    *self.handled = true;
  }

  /// Records a change to the current widget.
  ///
  /// # Arguments
  /// - `change` - Work requested. A layout request takes priority over paint.
  pub fn invalidate(&mut self, change: Invalidation) {
    change.merge_into(&mut self.invalidation);
  }
}

#[cfg(test)]
mod tests {
  use super::InputRoute;

  /// Only gameplay-owned input should reach the host's gameplay callbacks.
  ///
  /// Check both route values so a UI action cannot also trigger gameplay
  /// and an unclaimed event remains available to the application.
  #[test]
  fn only_gameplay_input_is_forwarded() {
    assert!(InputRoute::Gameplay.forward_to_gameplay());
    assert!(!InputRoute::Ui.forward_to_gameplay());
  }
}
