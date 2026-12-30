use std::{
  fmt::Debug,
  time::Duration,
};

use crate::{
  events::{
    ComponentEvent,
    EventMask,
    Key,
    Mouse,
    RuntimeEvent,
    WindowEvent,
  },
  render::{
    command::RenderCommand,
    RenderContext,
  },
  time::{
    FixedStepReport,
    FixedStepScheduler,
  },
};

/// The Component Interface for allowing Component based data structures
/// like the ComponentStack to store components with various purposes
/// and implementations to work together.
pub trait Component<R, E>
where
  R: Sized + Debug,
  E: Sized + Debug,
{
  /// The attach function is called when the component is added to the
  /// component data storage a runtime is using.
  fn on_attach(&mut self, render_context: &mut RenderContext) -> Result<R, E>;

  /// The detach function is called when the component is removed from the
  /// component data storage a runtime is using.
  fn on_detach(&mut self, render_context: &mut RenderContext) -> Result<R, E>;

  /// Declares which event categories this component wants to receive.
  ///
  /// Runtimes MAY use this to skip dispatch for components that are not
  /// interested in a given event category.
  fn event_mask(&self) -> EventMask {
    return EventMask::NONE;
  }

  /// Exposes the component's input state for automatic mapping.
  ///
  /// Initialize the state before startup and return the same instance
  /// throughout the run. Include its
  /// [required categories](crate::input::InputState::required_event_mask)
  /// in [`Self::event_mask`]. The application runtime validates the mask
  /// before opening the window, updates mapped controls before raw event
  /// handlers, clears transitions after each frame, and resets the state
  /// on focus loss.
  ///
  /// # Returns
  /// A mutable borrow of the component-owned state, or `None` to opt out
  /// of automatic mapping and continue receiving subscribed raw events.
  #[cfg(feature = "input-mapping")]
  fn input_state(&mut self) -> Option<&mut crate::input::InputState> {
    return None;
  }

  /// Called when a window event is received.
  fn on_window_event(&mut self, _event: &WindowEvent) -> Result<(), E> {
    return Ok(());
  }

  /// Receives window system occlusion reports after presentation state changes.
  ///
  /// Subscribe to [`EventMask::WINDOW`] to receive these notifications.
  /// Surface acquisition failures do not generate this callback.
  ///
  /// # Arguments
  /// - `occluded`: True when the system reports the window hidden, false
  ///   when that condition clears.
  ///
  /// # Returns
  /// Success when handled or ignored by the default implementation.
  ///
  /// # Errors
  /// Handler failures follow the window event error path. Other listeners
  /// still receive the notification.
  fn on_window_occlusion_changed(&mut self, occluded: bool) -> Result<(), E> {
    let _ = occluded;
    return Ok(());
  }

  /// Called when a keyboard event is received.
  fn on_keyboard_event(&mut self, _event: &Key) -> Result<(), E> {
    return Ok(());
  }

  /// Called when a mouse event is received.
  fn on_mouse_event(&mut self, _event: &Mouse) -> Result<(), E> {
    return Ok(());
  }

  /// Called when a runtime event is received.
  fn on_runtime_event(&mut self, _event: &RuntimeEvent) -> Result<(), E> {
    return Ok(());
  }

  /// Called when a component event is received.
  fn on_component_event(&mut self, _event: &ComponentEvent) -> Result<(), E> {
    return Ok(());
  }

  /// The update function is called every frame and is used to update
  /// the state of the component.
  fn on_update(&mut self, last_frame: &Duration) -> Result<R, E>;

  /// Supply a clock for this instance after attachment.
  ///
  /// The application runtime asks once before the first update. It preserves
  /// pending time and keeps this clock through subsequent resumes.
  ///
  /// # Returns
  /// `Ok(None)` leaves ordinary dispatch unchanged (the default).
  /// `Ok(Some(clock))` transfers scheduling to the runtime. Remove any
  /// manual accumulator for the same simulation when opting in.
  ///
  /// # Errors
  /// A setup failure prevents frame callbacks and triggers teardown.
  fn create_fixed_step_scheduler(
    &self,
  ) -> Result<Option<FixedStepScheduler>, E> {
    return Ok(None);
  }

  /// Run one tick after a successful ordinary update and before drawing.
  ///
  /// This callback runs only for components supplying a clock. Apply
  /// continuous forces on each call and consume queued actions once.
  ///
  /// # Arguments
  /// - `interval` - The clock's full fixed duration for this tick.
  ///
  /// # Returns
  /// Success after one tick. The default performs no work.
  ///
  /// # Errors
  /// An error consumes this interval and skips further ticks, reporting
  /// and drawing for this component in the current frame.
  fn on_fixed_update(&mut self, interval: Duration) -> Result<(), E> {
    let _ = interval;
    return Ok(());
  }

  /// Observe a successful advance, even if no tick ran or drawing is skipped.
  ///
  /// # Arguments
  /// - `report` - Work and pending time for this component's clock.
  fn on_fixed_step_report(&mut self, report: FixedStepReport) {
    let _ = report;
  }

  /// Render commands returned from this function will be executed
  /// by the renderer immediately.
  ///
  /// The windowed runtime can skip this callback while the window is
  /// hidden or has zero area if the component last rendered to the
  /// surface. Keep simulation in `on_update` or `on_fixed_update` and
  /// independent offscreen work in a separate component so both can
  /// continue while hidden.
  fn on_render(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Vec<RenderCommand>;
}
