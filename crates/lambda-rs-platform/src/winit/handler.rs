//! Translate the native application callbacks into Lambda's event stream.

use winit::{
  application::ApplicationHandler,
  event::{
    DeviceEvent,
    DeviceId,
    Event,
    StartCause,
    WindowEvent,
  },
  event_loop::ActiveEventLoop,
  window::WindowId,
};

/// Synchronous adapter that borrows the runtime's event receiver.
pub(super) struct Handler<Receiver> {
  /// Receives each native event in its original order.
  receiver: Receiver,
}

impl<Receiver> Handler<Receiver> {
  /// Wrap the runtime's event receiver.
  ///
  /// # Arguments
  /// - `receiver` - Callback retained until the event loop returns.
  ///
  /// # Returns
  /// An adapter suitable for the native application loop.
  pub(super) fn new(receiver: Receiver) -> Self {
    return Self { receiver };
  }
}

impl<Payload: 'static, Receiver> ApplicationHandler<Payload>
  for Handler<Receiver>
where
  Receiver: FnMut(Event<Payload>, &ActiveEventLoop),
{
  /// Report why the event loop woke.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  /// - `cause` - Source of this wakeup.
  fn new_events(&mut self, target: &ActiveEventLoop, cause: StartCause) {
    (self.receiver)(Event::NewEvents(cause), target);
  }

  /// Notify the runtime that native windows can be created.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  fn resumed(&mut self, target: &ActiveEventLoop) {
    (self.receiver)(Event::Resumed, target);
  }

  /// Deliver a queued application event.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  /// - `event` - Owned payload submitted by a publisher.
  fn user_event(&mut self, target: &ActiveEventLoop, event: Payload) {
    (self.receiver)(Event::UserEvent(event), target);
  }

  /// Deliver an event for the specified window.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  /// - `window_id` - Window that received the event.
  /// - `event` - Window system notification.
  fn window_event(
    &mut self,
    target: &ActiveEventLoop,
    window_id: WindowId,
    event: WindowEvent,
  ) {
    (self.receiver)(Event::WindowEvent { window_id, event }, target);
  }

  /// Forward raw input from the originating device.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  /// - `device_id` - Originating input device.
  /// - `event` - Raw input data.
  fn device_event(
    &mut self,
    target: &ActiveEventLoop,
    device_id: DeviceId,
    event: DeviceEvent,
  ) {
    (self.receiver)(Event::DeviceEvent { device_id, event }, target);
  }

  /// Notify the runtime before the next wait.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  fn about_to_wait(&mut self, target: &ActiveEventLoop) {
    (self.receiver)(Event::AboutToWait, target);
  }

  /// Report native application suspension.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  fn suspended(&mut self, target: &ActiveEventLoop) {
    (self.receiver)(Event::Suspended, target);
  }

  /// Report memory pressure to the runtime.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  fn memory_warning(&mut self, target: &ActiveEventLoop) {
    (self.receiver)(Event::MemoryWarning, target);
  }

  /// Deliver the final opportunity for component teardown.
  ///
  /// # Arguments
  /// - `target` - Active event loop for this callback.
  fn exiting(&mut self, target: &ActiveEventLoop) {
    (self.receiver)(Event::LoopExiting, target);
  }
}
