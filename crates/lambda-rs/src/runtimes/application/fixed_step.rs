//! Resolve clock ownership once, keeping ordinary frame dispatch unchanged.

use std::{
  mem,
  time::Duration,
};

use super::ComponentResult;
use crate::{
  component::Component,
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
  time::FixedStepScheduler,
};

/// An owned entry in the application's ordered component stack.
pub(super) type Entry = Box<dyn Component<ComponentResult, String>>;

/// Attachment and readiness state kept across application resumes.
#[derive(Default)]
pub(super) struct Lifecycle {
  /// Original stack indices requiring teardown, drained exactly once.
  attached: Vec<usize>,
  /// Absent before the first resume, then the startup outcome.
  ready: Option<bool>,
}

impl Lifecycle {
  /// Attach the stack once and install clocks only after successful attachment.
  ///
  /// # Arguments
  /// - `components` - Ordered stack whose indices must remain stable.
  /// - `begin` - Initializes frame timing on the first resume.
  /// - `attach` - Runs the real attachment with the live render context.
  /// - `report_error` - Records startup failures for shutdown.
  ///
  /// # Returns
  /// True if all components and clocks initialized. False requires shutdown.
  pub(super) fn resume(
    &mut self,
    components: &mut Vec<Entry>,
    begin: impl FnOnce(),
    mut attach: impl FnMut(
      usize,
      &mut dyn Component<ComponentResult, String>,
    ) -> Result<ComponentResult, String>,
    mut report_error: impl FnMut(String),
  ) -> bool {
    if let Some(ready) = self.ready {
      return ready;
    }

    begin();
    self.attached.reserve(components.len());
    for (index, component) in components.iter_mut().enumerate() {
      match attach(index, component.as_mut()) {
        Ok(_) => self.attached.push(index),
        Err(error) => report_error(error),
      }
    }

    let mut ready = self.attached.len() == components.len();
    if ready {
      // Keep every entry on failure. LoopExiting still owns teardown of
      // the whole attached stack, including earlier successful adapters.
      *components = mem::take(components)
        .into_iter()
        .enumerate()
        .map(|(index, component)| -> Entry {
          return match component.create_fixed_step_scheduler() {
            Ok(None) => component,
            Ok(Some(clock)) => Box::new(Scheduled {
              index,
              component,
              clock,
            }),
            Err(error) => {
              ready = false;
              report_error(format!(
                "Component {index} clock setup failed: {error}"
              ));
              component
            }
          };
        })
        .collect();
    }

    self.ready = Some(ready);
    return ready;
  }

  /// Detach each successfully attached component once, even after failure.
  ///
  /// # Arguments
  /// - `detach` - Releases resources for the supplied stack index.
  /// - `report_error` - Records a failure without skipping later components.
  pub(super) fn detach(
    &mut self,
    mut detach: impl FnMut(usize) -> Result<ComponentResult, String>,
    mut report_error: impl FnMut(String),
  ) {
    for index in self.attached.drain(..) {
      if let Err(error) = detach(index) {
        report_error(format!("Failed to detach component {index}: {error}"));
      }
    }
  }
}

/// Private adapter installed only for an instance that supplied a clock.
struct Scheduled {
  /// Index shared with listener, presentation and profiling state.
  index: usize,
  /// Original attached component, still owning its input and render state.
  component: Entry,
  /// Independent clock preserved across frames and resumes.
  clock: FixedStepScheduler,
}

impl Component<ComponentResult, String> for Scheduled {
  /// Run variable updates, due ticks and the successful report in one scope.
  ///
  /// # Arguments
  /// - `last_frame` - Full measured time since the previous frame.
  ///
  /// # Returns
  /// The inner update result after successful scheduling.
  ///
  /// # Errors
  /// Reports the failing phase and index. Clock failures retain the
  /// original cause and any finalized tick report in the diagnostic.
  fn on_update(
    &mut self,
    last_frame: &Duration,
  ) -> Result<ComponentResult, String> {
    let index = self.index;
    let result = self.component.on_update(last_frame).map_err(|error| {
      format!("Component {index} on_update failed: {error}")
    })?;

    let report = self
      .clock
      .advance(*last_frame, |interval| {
        return self.component.on_fixed_update(interval);
      })
      .map_err(|error| format!("Component {index} advance failed: {error}"))?;
    self.component.on_fixed_step_report(report);
    return Ok(result);
  }

  /// Preserve the component's event subscriptions.
  ///
  /// # Returns
  /// The original event categories.
  fn event_mask(&self) -> EventMask {
    return self.component.event_mask();
  }

  /// Borrow the same input state used during mask validation.
  ///
  /// # Returns
  /// The component's map, or `None` for raw input only.
  #[cfg(feature = "input-mapping")]
  fn input_state(&mut self) -> Option<&mut crate::input::InputState> {
    return self.component.input_state();
  }

  /// Draw the component under the runtime's existing presentation rules.
  ///
  /// # Arguments
  /// - `render_context` - Current rendering resources.
  ///
  /// # Returns
  /// Commands submitted by the original component in order.
  fn on_render(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Vec<RenderCommand> {
    return self.component.on_render(render_context);
  }

  /// Attach the inner component when explicitly requested.
  ///
  /// # Arguments
  /// - `render_context` - Live rendering resources.
  ///
  /// # Returns
  /// The original result after the attachment.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_attach(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return self.component.on_attach(render_context);
  }

  /// Release the original component's resources.
  ///
  /// # Arguments
  /// - `render_context` - Live rendering resources.
  ///
  /// # Returns
  /// The original result after the teardown.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_detach(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return self.component.on_detach(render_context);
  }

  /// Deliver the original window notification.
  ///
  /// # Arguments
  /// - `event` - Borrowed window event.
  ///
  /// # Returns
  /// The original result after event handling.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    return self.component.on_window_event(event);
  }

  /// Forward keyboard input.
  ///
  /// # Arguments
  /// - `event` - Borrowed key transition.
  ///
  /// # Returns
  /// The original result after event handling.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_keyboard_event(&mut self, event: &Key) -> Result<(), String> {
    return self.component.on_keyboard_event(event);
  }

  /// Forward mouse input.
  ///
  /// # Arguments
  /// - `event` - Borrowed mouse event.
  ///
  /// # Returns
  /// The original result after event handling.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_mouse_event(&mut self, event: &Mouse) -> Result<(), String> {
    return self.component.on_mouse_event(event);
  }

  /// Forward application lifecycle notifications.
  ///
  /// # Arguments
  /// - `event` - Borrowed runtime notification.
  ///
  /// # Returns
  /// The original result after event handling.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_runtime_event(&mut self, event: &RuntimeEvent) -> Result<(), String> {
    return self.component.on_runtime_event(event);
  }

  /// Forward messages addressed to components.
  ///
  /// # Arguments
  /// - `event` - Borrowed component message.
  ///
  /// # Returns
  /// The original result after event handling.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_component_event(
    &mut self,
    event: &ComponentEvent,
  ) -> Result<(), String> {
    return self.component.on_component_event(event);
  }

  /// Forward visibility transitions.
  ///
  /// # Arguments
  /// - `occluded` - True while the window is hidden.
  ///
  /// # Returns
  /// The original result after event handling.
  ///
  /// # Errors
  /// Propagates the component's error unchanged.
  fn on_window_occlusion_changed(
    &mut self,
    occluded: bool,
  ) -> Result<(), String> {
    return self.component.on_window_occlusion_changed(occluded);
  }
}
