//! Create desktop windows on the active loop and forward native events.

use std::sync::Arc;
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
use std::time::{
  Duration,
  Instant,
};

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
use web_time::{
  Duration,
  Instant,
};
use winit::{
  dpi::{
    LogicalSize,
    PhysicalSize,
  },
  event::Event,
  event_loop::{
    ActiveEventLoop,
    ControlFlow,
    EventLoop,
    EventLoopProxy,
  },
  monitor::MonitorHandle,
  window::Window,
};

mod handler;

/// Embedded module for exporting data/types from winit as minimally/controlled
/// as possible. The exports from this module are not guaranteed to be stable.
pub mod winit_exports {
  pub use winit::{
    event::{
      ElementState,
      Event,
      KeyEvent,
      MouseButton,
      StartCause,
      WindowEvent,
    },
    event_loop::{
      ActiveEventLoop,
      ControlFlow,
      EventLoop,
      EventLoopProxy,
    },
    keyboard::{
      KeyCode,
      PhysicalKey,
    },
  };
}

/// Control flow policy for the winit event loop.
///
/// Lambda defaults to [`EventLoopPolicy::Poll`] for backwards compatibility.
/// Applications that don't require continuous updates (e.g., editors/tools)
/// should prefer [`EventLoopPolicy::Wait`] to reduce CPU usage when idle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventLoopPolicy {
  /// Continuous polling for games and real-time applications.
  Poll,
  /// Sleep until events arrive; ideal for tools and editors.
  Wait,
  /// Sleep until the next frame deadline to target a fixed update rate.
  ///
  /// Note: this is not a frame-pacing / vsync guarantee; it only controls how
  /// long the event loop waits between wakeups.
  WaitUntil { target_fps: u32 },
}

/// Limit timed wakeups to one per millisecond.
const MAX_TARGET_FPS: u32 = 1000;

/// Determine the next wakeup without postponing an existing deadline.
///
/// # Arguments
/// - `policy` - Requested update cadence in frames per second.
/// - `previous` - Last control flow selected by the handler.
/// - `now` - Clock sampled only when a deadline is needed.
///
/// # Returns
/// The next control flow. Zero frames per second waits for events.
fn next_flow(
  policy: EventLoopPolicy,
  previous: ControlFlow,
  now: impl FnOnce() -> Instant,
) -> ControlFlow {
  let rate = match policy {
    EventLoopPolicy::Poll => return ControlFlow::Poll,
    EventLoopPolicy::Wait | EventLoopPolicy::WaitUntil { target_fps: 0 } => {
      return ControlFlow::Wait;
    }
    EventLoopPolicy::WaitUntil { target_fps } => target_fps.min(MAX_TARGET_FPS),
  };
  let now = now();
  if matches!(previous, ControlFlow::WaitUntil(deadline) if deadline > now) {
    return previous;
  }

  let interval = Duration::from_nanos(1_000_000_000_u64.div_ceil(rate.into()));
  return ControlFlow::WaitUntil(now + interval);
}

/// Builder for the application's event loop.
pub struct LoopBuilder;

impl LoopBuilder {
  /// Start configuring an event loop.
  ///
  /// # Returns
  /// A builder with user event delivery enabled.
  pub fn new() -> Self {
    return Self;
  }

  /// Allocate the event loop on the platform's UI thread.
  ///
  /// # Returns
  /// The event loop that owns application event processing.
  ///
  /// # Errors
  /// Reports platform initialization failures, including loop recreation.
  ///
  /// # Panics
  /// Some window systems require creation on the main thread.
  pub fn build<Events: 'static>(self) -> Result<Loop<Events>, String> {
    let event_loop = EventLoop::<Events>::with_user_event()
      .build()
      .map_err(|error| format!("Failed to create event loop: {error}"))?;
    return Ok(Loop { event_loop });
  }
}

impl Default for LoopBuilder {
  /// Return a fresh event loop builder.
  ///
  /// # Returns
  /// The default builder.
  fn default() -> Self {
    return Self::new();
  }
}

/// A native event loop with application-defined user events.
pub struct Loop<E: 'static> {
  /// The loop is consumed when the application starts dispatching.
  event_loop: EventLoop<E>,
}

/// Initial window configuration.
pub struct WindowProperties {
  /// Title displayed by the window manager.
  pub name: String,
  /// Requested width and height in logical pixels.
  pub dimensions: (u32, u32),
}

/// Requested window dimensions at creation time.
#[derive(Clone, Copy)]
pub struct WindowSize {
  /// Requested logical width.
  pub width: u32,
  /// Requested logical height.
  pub height: u32,
  /// Original logical size before display scaling.
  pub logical: LogicalSize<u32>,
  /// Requested physical size at the initial display scale.
  pub physical: PhysicalSize<u32>,
}

/// Native window and initial display metadata.
pub struct WindowHandle {
  /// The surface shares ownership so its handles remain valid until drop.
  pub window_handle: Arc<Window>,
  /// Requested size at creation.
  pub size: WindowSize,
  /// Initial monitor, if identified by the window system.
  pub monitor_handle: Option<MonitorHandle>,
}

/// Window construction is valid only within an active loop callback.
pub struct WindowHandleBuilder {
  /// Requested title and dimensions.
  properties: WindowProperties,
}

impl WindowHandleBuilder {
  /// Prepare a window without accessing a native display.
  ///
  /// # Arguments
  /// - `properties` - Requested title and size in logical pixels.
  ///
  /// # Returns
  /// A builder ready for the active loop.
  pub fn new(properties: WindowProperties) -> Self {
    return Self { properties };
  }

  /// Create a window on the active display.
  ///
  /// # Arguments
  /// - `target` - Active event loop borrowed for this callback only.
  ///
  /// # Returns
  /// A shared native window and its initial display metadata.
  ///
  /// # Errors
  /// Reports window system failures with the requested title.
  pub fn build(self, target: &ActiveEventLoop) -> Result<WindowHandle, String> {
    let WindowProperties { name, dimensions } = self.properties;
    let logical = LogicalSize::from(dimensions);
    let attributes = Window::default_attributes()
      .with_title(&name)
      .with_inner_size(logical);

    let window = target
      .create_window(attributes)
      .map_err(|error| format!("Failed to create window '{name}': {error}"))?;
    let size = WindowSize {
      width: dimensions.0,
      height: dimensions.1,
      logical,
      physical: logical.to_physical(window.scale_factor()),
    };
    return Ok(WindowHandle {
      size,
      monitor_handle: window.current_monitor(),
      window_handle: Arc::new(window),
    });
  }
}

/// Publishes user events to an event loop.
pub struct LoopPublisher<E: 'static> {
  /// Handle that wakes the receiving loop.
  winit_proxy: EventLoopProxy<E>,
}

impl<E: 'static> LoopPublisher<E> {
  /// Connect to the event queue before the loop starts.
  ///
  /// # Arguments
  /// - `event_loop` - Loop that will receive the events.
  ///
  /// # Returns
  /// An independent publisher for the borrowed event loop.
  pub fn new(event_loop: &Loop<E>) -> Self {
    return Self {
      winit_proxy: event_loop.event_loop.create_proxy(),
    };
  }

  /// Enqueue an application event.
  ///
  /// # Arguments
  /// - `event` - Owned payload delivered when the event loop wakes.
  ///
  /// # Returns
  /// Success when the loop accepted the event.
  ///
  /// # Errors
  /// Returns the original event if the loop has closed.
  pub fn publish_event(&self, event: E) -> Result<(), E> {
    return self
      .winit_proxy
      .send_event(event)
      .map_err(|closed| closed.0);
  }
}

impl<E: 'static> Loop<E> {
  /// Create a publisher before starting this loop.
  ///
  /// # Returns
  /// A publisher tied to this event queue.
  pub fn create_event_publisher(&self) -> LoopPublisher<E> {
    return LoopPublisher::new(self);
  }

  /// Dispatch events with the default polling policy.
  ///
  /// # Arguments
  /// - `callback` - Synchronous receiver for native and user events.
  ///
  /// # Returns
  /// Success when the loop exits normally.
  ///
  /// # Errors
  /// Reports native event loop failures.
  pub fn run_forever(
    self,
    callback: impl FnMut(Event<E>, &ActiveEventLoop),
  ) -> Result<(), String> {
    return self.run_forever_with_policy(EventLoopPolicy::Poll, callback);
  }

  /// Start application state once and deliver events only after it exists.
  ///
  /// # Arguments
  /// - `policy` - Default wake policy for the event loop.
  /// - `initialize` - Creates window-dependent resources on the first resume.
  /// - `callback` - Receives live state and each event from that resume onward.
  ///
  /// # Returns
  /// Success after the loop and the last callback have finished.
  ///
  /// # Errors
  /// Returns the first setup or callback failure, or a native loop error.
  pub fn run_active<State>(
    self,
    policy: EventLoopPolicy,
    initialize: impl FnOnce(&ActiveEventLoop) -> Result<State, String>,
    mut callback: impl FnMut(
      &mut State,
      Event<E>,
      &ActiveEventLoop,
    ) -> Result<(), String>,
  ) -> Result<(), String> {
    let mut pending = Some(initialize);
    let mut active = None;
    let mut failure = None;
    let result = self.run_forever_with_policy(policy, |event, target| {
      if failure.is_some() {
        return;
      }

      let result = dispatch_active(
        &mut pending,
        &mut active,
        target,
        event,
        &mut callback,
      );
      if let Err(error) = result {
        failure = Some(error);
        target.exit();
      }
    });
    return failure.map_or(result, Err);
  }

  /// Dispatch native callbacks until the application exits.
  ///
  /// # Arguments
  /// - `policy` - Default wake policy, adjustable by the callback.
  /// - `callback` - Synchronous receiver that may borrow local application state.
  ///
  /// # Returns
  /// Success once the native loop has exited.
  ///
  /// # Errors
  /// Reports failures from the platform event loop.
  pub fn run_forever_with_policy(
    self,
    policy: EventLoopPolicy,
    mut callback: impl FnMut(Event<E>, &ActiveEventLoop),
  ) -> Result<(), String> {
    let mut flow = ControlFlow::Wait;
    let mut handler =
      handler::Handler::new(|event, target: &ActiveEventLoop| {
        flow = next_flow(policy, flow, Instant::now);
        target.set_control_flow(flow);
        callback(event, target);
      });
    return self
      .event_loop
      .run_app(&mut handler)
      .map_err(|error| format!("Event loop failed: {error}"));
  }
}

/// Gate event delivery on successful initialization at the first resume.
///
/// # Arguments
/// - `pending` - One-shot initializer consumed even when setup fails.
/// - `active` - State retained through subsequent suspend and resume cycles.
/// - `target` - The callback's borrowed event loop or a test substitute.
/// - `event` - Notification in native dispatch order.
/// - `callback` - Receiver for events after initialization.
///
/// # Returns
/// Success when the event was delivered or arrived before the first resume.
///
/// # Errors
/// Propagates setup and receiver errors to the loop owner.
fn dispatch_active<State, Target, Payload: 'static>(
  pending: &mut Option<impl FnOnce(&Target) -> Result<State, String>>,
  active: &mut Option<State>,
  target: &Target,
  event: Event<Payload>,
  callback: &mut impl FnMut(
    &mut State,
    Event<Payload>,
    &Target,
  ) -> Result<(), String>,
) -> Result<(), String> {
  if matches!(event, Event::Resumed) {
    if let Some(initialize) = pending.take() {
      *active = Some(initialize(target)?);
    }
  }
  if let Some(state) = active {
    return callback(state, event, target);
  }
  return Ok(());
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Pre-resume waits cannot update state, and subsequent resumes retain it.
  ///
  /// # Panics
  /// Fails on early, reordered or duplicate initialization.
  #[test]
  fn resumes_preserve_active_state_and_order() {
    let mut pending = Some(|_: &()| Ok(vec!["initialize"]));
    let mut active = None;
    for event in [
      Event::AboutToWait,
      Event::Resumed,
      Event::UserEvent("user"),
      Event::Suspended,
      Event::Resumed,
      Event::LoopExiting,
    ] {
      dispatch_active(
        &mut pending,
        &mut active,
        &(),
        event,
        &mut |state, event, _| {
          state.push(match event {
            Event::Resumed => "resume",
            Event::Suspended => "suspend",
            Event::UserEvent(value) => value,
            Event::LoopExiting => "exit",
            _ => "unexpected",
          });
          return Ok(());
        },
      )
      .unwrap();
    }
    assert_eq!(
      active.unwrap(),
      ["initialize", "resume", "user", "suspend", "resume", "exit"]
    );
  }

  /// Failed startup must leave no live callback state or second attempt.
  ///
  /// # Panics
  /// Fails when a setup error is lost or a callback receives invalid state.
  #[test]
  fn startup_failure_prevents_dispatch() {
    for reason in ["window creation", "renderer setup"] {
      let mut pending = Some(|_: &()| Err::<(), _>(reason.to_owned()));
      let mut active = None;
      let result = dispatch_active(
        &mut pending,
        &mut active,
        &(),
        Event::<()>::Resumed,
        &mut |_, _, _| panic!("unexpected dispatch"),
      );
      assert_eq!(result, Err(reason.to_owned()));
      assert!(active.is_none() && pending.is_none());
    }
  }

  /// Events before a deadline must not postpone the next scheduled update.
  ///
  /// # Panics
  /// Fails if the policy changes, drifts or spins on a zero frame rate.
  #[test]
  fn control_flow_keeps_deadlines_until_they_expire() {
    let now = Instant::now();
    let policy = EventLoopPolicy::WaitUntil { target_fps: 20 };
    let deadline = now + Duration::from_millis(50);
    let flow = next_flow(policy, ControlFlow::Wait, || now);
    assert_eq!(flow, ControlFlow::WaitUntil(deadline));
    assert_eq!(
      next_flow(policy, flow, || now + Duration::from_millis(1)),
      flow
    );
    assert_ne!(next_flow(policy, flow, || deadline), flow);
    assert_eq!(
      next_flow(EventLoopPolicy::WaitUntil { target_fps: 0 }, flow, || now),
      ControlFlow::Wait
    );
    assert_eq!(
      next_flow(EventLoopPolicy::Poll, flow, || now),
      ControlFlow::Poll
    );
  }
}
