//! Deterministic work and shutdown listeners for the profiler demo.

use std::time::Duration;

use lambda::{
  component::Component,
  events::{
    EventMask,
    RuntimeEvent,
  },
  profiling,
  render::{
    command::RenderCommand,
    RenderContext,
  },
  runtimes::application::ComponentResult,
};

/// A small, deterministic update with no surface submission.
#[derive(Default)]
pub(super) struct Simulation {
  /// Whether to reject attachment before any update can run.
  pub(super) fail_attach: bool,
  /// Whether to inject a failure on the first update.
  pub(super) fail_first: bool,
  /// Wrapping simulation state advanced once per step.
  position: u64,
  /// Whether to register this component as an event listener.
  pub(super) listener: bool,
}

impl Component<ComponentResult, String> for Simulation {
  /// Join the component stack without creating rendering resources.
  ///
  /// # Arguments
  /// - `_context` - Renderer shared with the other components.
  ///
  /// # Returns
  /// Success once the runtime attaches this component.
  ///
  /// # Errors
  /// Reports the requested attachment failure for lifecycle verification.
  fn on_attach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    if self.fail_attach {
      return Err("intentional attachment failure".into());
    }
    return Ok(ComponentResult::Success);
  }

  /// Complete detachment after shutdown listener delivery.
  ///
  /// # Arguments
  /// - `_context` - Renderer still available during detachment.
  ///
  /// # Returns
  /// Success without submitting additional work.
  ///
  /// # Errors
  /// This component has no fallible cleanup.
  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Select runtime events for the two-component scenario.
  ///
  /// # Returns
  /// The runtime mask when listening, otherwise an empty mask.
  fn event_mask(&self) -> EventMask {
    if self.listener {
      return EventMask::RUNTIME;
    }
    return EventMask::NONE;
  }

  /// Mark this listener's position in the shutdown sequence.
  ///
  /// # Arguments
  /// - `event` - Runtime notification, ignored unless it signals shutdown.
  ///
  /// # Returns
  /// Success after handling or skipping the notification.
  ///
  /// # Errors
  /// This listener never rejects an event.
  fn on_runtime_event(&mut self, event: &RuntimeEvent) -> Result<(), String> {
    if matches!(event, RuntimeEvent::Shutdown) {
      profiling::marker!("profiler.first_listener");
    }
    return Ok(());
  }

  /// Advance four steps within one measured child scope.
  ///
  /// # Arguments
  /// - `_elapsed` - Time since the last update. The step count is fixed.
  ///
  /// # Returns
  /// Success after recording the step count and catch-up marker.
  ///
  /// # Errors
  /// The failure scenario rejects only the first update so the trace
  /// can show skipped rendering and recovery on the next update.
  fn on_update(
    &mut self,
    _elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    if std::mem::take(&mut self.fail_first) {
      profiling::marker!("profiler.update_failed");
      return Err("intentional first update failure".into());
    }

    let _simulation = profiling::scope!("profiler.simulation");
    let steps = 4_u32;
    for _ in 0..steps {
      self.position = std::hint::black_box(self.position.wrapping_add(1));
    }

    profiling::counter!("profiler.steps", steps);
    profiling::marker!("profiler.catch_up");
    return Ok(ComponentResult::Success);
  }

  /// Exercise render preparation without a surface submission.
  ///
  /// # Arguments
  /// - `_context` - Renderer available for this update.
  ///
  /// # Returns
  /// An empty command list so the runtime skips presentation.
  fn on_render(&mut self, _context: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// A second component that listens for shutdown and draws nothing.
#[derive(Default)]
pub(super) struct Observer;

impl Component<ComponentResult, String> for Observer {
  /// Join the component stack without creating rendering resources.
  ///
  /// # Arguments
  /// - `_context` - Renderer shared with the other components.
  ///
  /// # Returns
  /// Success once the runtime attaches this component.
  ///
  /// # Errors
  /// This component never fails to attach.
  fn on_attach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Complete detachment after shutdown listener delivery.
  ///
  /// # Arguments
  /// - `_context` - Renderer still available during detachment.
  ///
  /// # Returns
  /// Success without submitting additional work.
  ///
  /// # Errors
  /// This component has no fallible cleanup.
  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Subscribe the observer to shutdown notifications.
  ///
  /// # Returns
  /// The runtime event mask.
  fn event_mask(&self) -> EventMask {
    return EventMask::RUNTIME;
  }

  /// Mark this listener's position in the shutdown sequence.
  ///
  /// # Arguments
  /// - `event` - Runtime notification, ignored unless it signals shutdown.
  ///
  /// # Returns
  /// Success after handling or skipping the notification.
  ///
  /// # Errors
  /// This listener never rejects an event.
  fn on_runtime_event(&mut self, event: &RuntimeEvent) -> Result<(), String> {
    if matches!(event, RuntimeEvent::Shutdown) {
      profiling::marker!("profiler.second_listener");
    }
    return Ok(());
  }

  /// Complete an update independently of the simulation.
  ///
  /// # Arguments
  /// - `_elapsed` - Time since the last update, unused by the observer.
  ///
  /// # Returns
  /// Success without changing the simulation or emitting its probes.
  ///
  /// # Errors
  /// Observer updates always succeed.
  fn on_update(
    &mut self,
    _elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Exercise render preparation without a surface submission.
  ///
  /// # Arguments
  /// - `_context` - Renderer available for this update.
  ///
  /// # Returns
  /// An empty command list so the runtime skips presentation.
  fn on_render(&mut self, _context: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}
