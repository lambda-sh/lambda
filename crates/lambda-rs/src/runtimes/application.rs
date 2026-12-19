//! The application runtime is the default runtime for Lambda applications. It
//! provides a window and a render context which can be used to render
//! both 2D and 3D graphics to the screen.

use std::time::{
  Duration,
  Instant,
};

use lambda_platform::winit::{
  winit_exports::{
    ElementState,
    Event as WinitEvent,
    MouseButton,
    PhysicalKey as WinitPhysicalKey,
    WindowEvent as WinitWindowEvent,
  },
  EventLoopPolicy,
  LoopBuilder,
};
use logging;

use crate::{
  component::Component,
  events::{
    Button,
    EventMask,
    Events,
    Key,
    Mouse,
    RuntimeEvent,
    WindowEvent,
  },
  render::{
    window::WindowBuilder,
    RenderContextBuilder,
  },
  runtime::Runtime,
};

/// Result value used by component callbacks executed under
/// `ApplicationRuntime`.
#[derive(Clone, Debug)]
///
/// Components can return `Success` when work completed as expected or
/// `Failure` to signal a non‑fatal error to the runtime.
pub enum ComponentResult {
  Success,
  Failure,
}

/// Builder for constructing an `ApplicationRuntime` with a window, a
/// configured `RenderContext`, and a stack of components that receive events
/// and render access.
pub struct ApplicationRuntimeBuilder {
  app_name: String,
  render_context_builder: RenderContextBuilder,
  window_builder: WindowBuilder,
  event_loop_policy: EventLoopPolicy,
  components: Vec<Box<dyn Component<ComponentResult, String>>>,
}

impl ApplicationRuntimeBuilder {
  /// Create a new builder seeded with sensible defaults.
  pub fn new(app_name: &str) -> Self {
    return Self {
      app_name: app_name.to_string(),
      render_context_builder: RenderContextBuilder::new(app_name),
      window_builder: WindowBuilder::new(),
      event_loop_policy: EventLoopPolicy::Poll,
      components: Vec::new(),
    };
  }

  /// Update the name of the LambdaKernel.
  pub fn with_app_name(mut self, name: &str) -> Self {
    self.app_name = name.to_string();
    return self;
  }

  /// Configures the `RenderAPIBuilder` before the `RenderContext` is built
  /// using a callback provided by the user. The renderer in it's default
  /// state will be good enough for most applications, but if you need to
  /// customize the renderer you can do so here.
  pub fn with_renderer_configured_as(
    mut self,
    configuration: impl FnOnce(RenderContextBuilder) -> RenderContextBuilder,
  ) -> Self {
    self.render_context_builder = configuration(self.render_context_builder);
    return self;
  }

  /// Configures the WindowBuilder before the Window is built using a callback
  /// provided by the user. If you need to customize the window you can do so
  /// here.
  pub fn with_window_configured_as(
    mut self,
    configuration: impl FnOnce(WindowBuilder) -> WindowBuilder,
  ) -> Self {
    self.window_builder = configuration(self.window_builder);
    return self;
  }

  /// Set the winit event loop control-flow policy.
  ///
  /// - [`EventLoopPolicy::Poll`]: Continuous updates, highest CPU usage, lowest latency
  /// - [`EventLoopPolicy::Wait`]: Sleep until events arrive, minimal CPU usage when idle
  /// - [`EventLoopPolicy::WaitUntil`]: Wake at a fixed cadence (best effort)
  pub fn with_event_loop_policy(mut self, policy: EventLoopPolicy) -> Self {
    self.event_loop_policy = policy;
    return self;
  }

  /// Attach a component to the current runnable.
  pub fn with_component<
    T: Default + Component<ComponentResult, String> + 'static,
  >(
    self,
    configure_component: impl FnOnce(Self, T) -> (Self, T),
  ) -> Self {
    let (mut kernel_builder, component) =
      configure_component(self, T::default());
    kernel_builder.components.push(Box::new(component));
    return kernel_builder;
  }

  /// Builds an `ApplicationRuntime` equipped with windowing, an event loop, and a
  /// component stack that allows components to be dynamically pushed into the
  /// Kernel to receive events & render access.
  pub fn build(self) -> ApplicationRuntime {
    ApplicationRuntime {
      name: self.app_name,
      render_context_builder: self.render_context_builder,
      window_builder: self.window_builder,
      event_loop_policy: self.event_loop_policy,
      component_stack: self.components,
    }
  }
}

/// A windowed and event-driven runtime that can be used to render a
/// scene on the primary GPU across Windows, MacOS, and Linux.
pub struct ApplicationRuntime {
  name: String,
  render_context_builder: RenderContextBuilder,
  window_builder: WindowBuilder,
  event_loop_policy: EventLoopPolicy,
  component_stack: Vec<Box<dyn Component<ComponentResult, String>>>,
}

impl ApplicationRuntime {}

/// Checks input subscriptions before the runtime builds its listener index.
///
/// A missing category would prevent the component's state from receiving
/// matching events. Components without a mapped state are skipped.
///
/// # Arguments
/// - `components`: Component stack to validate in registration order.
///
/// # Returns
/// `Ok(())` when every participating component declares all categories
/// required by its input state.
///
/// # Errors
/// Identifies the first component with an incomplete event mask and lists
/// the missing categories.
#[cfg(feature = "input-mapping")]
fn validate_input_masks(
  components: &mut [Box<dyn Component<ComponentResult, String>>],
) -> Result<(), String> {
  for (index, component) in components.iter_mut().enumerate() {
    let declared = component.event_mask();

    let Some(state) = component.input_state() else {
      continue;
    };

    let required = state.required_event_mask();

    if declared.contains(required) {
      continue;
    }

    let mut missing = Vec::new();

    for (category, name) in [
      (EventMask::KEYBOARD, "EventMask::KEYBOARD"),
      (EventMask::MOUSE, "EventMask::MOUSE"),
    ] {
      if required.contains(category) && !declared.contains(category) {
        missing.push(name);
      }
    }

    return Err(format!(
      "Component {index} is missing {}. Include the required categories in \
       event_mask() or return self.input.required_event_mask().",
      missing.join(" | ")
    ));
  }

  return Ok(());
}

/// Stores the last physical cursor position reported for the window.
///
/// Defaults to the origin and retains its coordinates until another
/// movement event supplies a new sample. Button events copy the last
/// sample because their platform representation carries no coordinates.
#[derive(Default)]
struct CursorPosition {
  /// Horizontal coordinate in physical pixels from the window's left edge.
  x: f64,
  /// Vertical coordinate in physical pixels from the window's top edge.
  y: f64,
}

impl CursorPosition {
  /// Records movement before listener filtering and snapshots the coordinates.
  ///
  /// # Arguments
  /// - `x`: New horizontal cursor coordinate in physical pixels.
  /// - `y`: New vertical cursor coordinate in physical pixels.
  ///
  /// # Returns
  /// A raw [`Mouse::Moved`] event containing the supplied coordinates.
  fn moved(&mut self, x: f64, y: f64) -> Mouse {
    self.x = x;
    self.y = y;

    return Mouse::Moved {
      x,
      y,
      dx: 0.0,
      dy: 0.0,
      device_id: 0,
    };
  }

  /// Translates a mouse button change using the last reported cursor position.
  ///
  /// # Arguments
  /// - `state`: Whether the platform button was pressed or released.
  /// - `button`: Platform button identifier to translate.
  ///
  /// # Returns
  /// A [`Mouse::Pressed`] or [`Mouse::Released`] event with the corresponding
  /// Lambda button identifier and a copy of the cached physical coordinates.
  fn button(&self, state: ElementState, button: MouseButton) -> Mouse {
    let button = match button {
      MouseButton::Left => Button::Left,
      MouseButton::Right => Button::Right,
      MouseButton::Middle => Button::Middle,
      MouseButton::Other(other) => Button::Other(other),
      MouseButton::Back => Button::Other(8),
      MouseButton::Forward => Button::Other(9),
    };

    return match state {
      ElementState::Pressed => Mouse::Pressed {
        button,
        x: self.x,
        y: self.y,
        device_id: 0,
      },
      ElementState::Released => Mouse::Released {
        button,
        x: self.x,
        y: self.y,
        device_id: 0,
      },
    };
  }
}

/// Tracks whether mapped input is suspended by window focus.
///
/// Mapping starts active. Losing focus can hide the physical release of a
/// held key or button, so all participating components reset together.
#[cfg(feature = "input-mapping")]
#[derive(Default)]
struct InputFocus {
  /// Whether new events must bypass mapped state until focus returns.
  suspended: bool,
}

#[cfg(feature = "input-mapping")]
impl InputFocus {
  /// Applies a focus change to every component with mapped input.
  ///
  /// On loss of focus, resets all participating states even if they did not
  /// subscribe to raw window events. Regaining focus resumes mapping.
  ///
  /// # Arguments
  /// - `focused`: Whether the runtime's window has gained or lost focus.
  /// - `components`: Full component stack whose states may need resetting.
  ///
  /// # Returns
  /// Returns unit after updating the focus flag and any affected states.
  fn set_focused(
    &mut self,
    focused: bool,
    components: &mut [Box<dyn Component<ComponentResult, String>>],
  ) {
    self.suspended = !focused;

    if self.suspended {
      for component in components {
        if let Some(state) = component.input_state() {
          state.reset();
        }
      }
    }
  }

  /// Applies the focus filter while preserving any existing repeat filter.
  ///
  /// # Arguments
  /// - `event`: Translated event to mark for raw-only delivery if suspended.
  ///
  /// # Returns
  /// The event with its raw payload intact and updated delivery metadata.
  fn filter(&self, mut event: TranslatedEvent) -> TranslatedEvent {
    event.raw_only |= self.suspended;

    return event;
  }
}

/// Encapsulates a Lambda event and private input delivery metadata.
///
/// Platform focus and repeat rules can suppress mapping without changing
/// the event delivered to the component's raw callbacks.
struct TranslatedEvent {
  /// Public Lambda event delivered to subscribers.
  event: Events,

  /// Whether the event must bypass mapped state due to focus loss or
  /// a platform key repeat.
  #[cfg(feature = "input-mapping")]
  raw_only: bool,
}

impl From<Events> for TranslatedEvent {
  /// Wraps an event with normal mapped and raw delivery.
  ///
  /// # Arguments
  /// - `event`: Public Lambda event to retain.
  ///
  /// # Returns
  /// The event with no raw-only delivery restriction.
  fn from(event: Events) -> Self {
    return Self {
      event,

      #[cfg(feature = "input-mapping")]
      raw_only: false,
    };
  }
}

/// Translates a platform keyboard event with its delivery rules.
///
/// Synthetic events are discarded. Platform repeats remain visible to raw
/// listeners and skip input mapping, including immediately after a reset.
///
/// # Arguments
/// - `physical_key`: Physical platform key identity, which may be unknown.
/// - `state`: Press or release reported by the platform.
/// - `is_synthetic`: Whether the platform generated a synthetic event.
/// - `repeat`: Whether a real key event is a repeat, available when
///   `input-mapping` is enabled.
///
/// # Returns
/// A translated keyboard event, or `None` for synthetic input. Unknown
/// physical keys are retained as raw events with no virtual key.
fn translate_key(
  physical_key: WinitPhysicalKey,
  state: ElementState,
  is_synthetic: bool,
  #[cfg(feature = "input-mapping")] repeat: bool,
) -> Option<TranslatedEvent> {
  if is_synthetic {
    return None;
  }

  let virtual_key = match physical_key {
    WinitPhysicalKey::Code(code) => Some(code),
    _ => None,
  };

  let event = match state {
    ElementState::Pressed => Key::Pressed {
      scan_code: 0,
      virtual_key,
    },
    ElementState::Released => Key::Released {
      scan_code: 0,
      virtual_key,
    },
  };

  return Some(TranslatedEvent {
    event: Events::Keyboard {
      event,
      issued_at: Instant::now(),
    },
    #[cfg(feature = "input-mapping")]
    raw_only: repeat,
  });
}

/// Produces the diagnostic reported when a component event handler fails.
///
/// # Arguments
/// - `error`: Message returned by the raw component callback.
///
/// # Returns
/// A diagnostic string containing the original handler error.
fn format_component_handler_failure(error: &String) -> String {
  return format!(
    "A component has panicked while handling an event. {:?}",
    error
  );
}

/// Delivers a translated event to indexed component listeners in stack order.
///
/// Handler failures are reported independently so later subscribers still
/// receive the event. An invalid event category or listener index stops
/// dispatch after reporting the error.
///
/// # Arguments
/// - `event`: Translated event and its mapping delivery metadata.
/// - `listener_index`: Startup-built array of component indices by category.
/// - `components`: Component stack addressed by those listener indices.
/// - `report_error`: Callback for reporting handler or index failures.
///
/// # Returns
/// Returns unit after dispatch completes or encounters an invalid index.
fn dispatch_event(
  event: &TranslatedEvent,
  listener_index: &[Vec<usize>; EVENT_CATEGORY_COUNT],
  components: &mut [Box<dyn Component<ComponentResult, String>>],
  mut report_error: impl FnMut(String),
) {
  let mask = event.event.mask();
  let bucket = match event_listener_bucket(mask) {
    Ok(bucket) => bucket,
    Err(error) => return report_error(error),
  };

  for &index in &listener_index[bucket] {
    let Some(component) = components.get_mut(index) else {
      return report_error(format!(
        "Listener index {index} is out of bounds for component stack."
      ));
    };

    if let Err(error) =
      dispatch_event_to_component(event, mask, component.as_mut())
    {
      report_error(error);
    }
  }
}

/// Delivers an event to one subscribed component.
///
/// Bound presses and releases update the component's input state before
/// its raw handler runs, unless delivery metadata suppresses mapping.
/// The subscription mask is checked before either operation.
///
/// # Arguments
/// - `translated`: Raw event and its mapping delivery metadata.
/// - `event_mask`: Category of the event being dispatched.
/// - `component`: Component to update and notify.
///
/// # Returns
/// `Ok(())` when the handler succeeds or the component is unsubscribed.
///
/// # Errors
/// Returns a formatted diagnostic if the component's raw handler fails.
/// Mapped state reflects the event even when its handler returns an error.
fn dispatch_event_to_component(
  translated: &TranslatedEvent,
  event_mask: EventMask,
  component: &mut dyn Component<ComponentResult, String>,
) -> Result<(), String> {
  let component_mask = component.event_mask();

  if !component_mask.contains(event_mask) {
    return Ok(());
  }

  let event = &translated.event;

  #[cfg(feature = "input-mapping")]
  if !translated.raw_only
    && matches!(
      event,
      Events::Keyboard { .. }
        | Events::Mouse {
          event: Mouse::Pressed { .. } | Mouse::Released { .. },
          ..
        }
    )
  {
    if let Some(state) = component.input_state() {
      state.process_event(event);
    }
  }

  let result = match event {
    Events::Window { event, .. } => component.on_window_event(event),
    Events::Keyboard { event, .. } => component.on_keyboard_event(event),
    Events::Mouse { event, .. } => component.on_mouse_event(event),
    Events::Runtime { event, .. } => component.on_runtime_event(event),
    Events::Component { event, .. } => component.on_component_event(event),
  };

  match result {
    Ok(()) => {
      return Ok(());
    }
    Err(err) => {
      return Err(format_component_handler_failure(&err));
    }
  }
}

const EVENT_CATEGORY_COUNT: usize = 5;

/// Maps a single event-category bit to the corresponding listener bucket.
///
/// This helper accepts only one of the concrete event category masks produced
/// by [`Events::mask`]. It returns an error for `EventMask::NONE` or any mask
/// outside the supported categories so the runtime can surface the invariant
/// violation without panicking.
fn event_listener_bucket(event_mask: EventMask) -> Result<usize, String> {
  if event_mask == EventMask::WINDOW {
    return Ok(0);
  }
  if event_mask == EventMask::KEYBOARD {
    return Ok(1);
  }
  if event_mask == EventMask::MOUSE {
    return Ok(2);
  }
  if event_mask == EventMask::RUNTIME {
    return Ok(3);
  }
  if event_mask == EventMask::COMPONENT {
    return Ok(4);
  }

  return Err(format!(
    "Unsupported event mask for listener bucket: {:?}",
    event_mask
  ));
}

/// Builds a per-category index of component listeners for event dispatch.
///
/// Each component is inspected once during runtime startup and its position in
/// the component stack is recorded in every bucket named by its [`EventMask`].
/// This front-loads an `O(C)` setup cost so dispatch can visit only matching
/// listeners for an event category instead of scanning all `C` components on
/// every event.
fn build_event_listener_index(
  components: &[Box<dyn Component<ComponentResult, String>>],
) -> [Vec<usize>; EVENT_CATEGORY_COUNT] {
  let mut listeners = std::array::from_fn(|_| Vec::new());

  for (index, component) in components.iter().enumerate() {
    let mask = component.event_mask();
    if mask.contains(EventMask::WINDOW) {
      listeners[0].push(index);
    }
    if mask.contains(EventMask::KEYBOARD) {
      listeners[1].push(index);
    }
    if mask.contains(EventMask::MOUSE) {
      listeners[2].push(index);
    }
    if mask.contains(EventMask::RUNTIME) {
      listeners[3].push(index);
    }
    if mask.contains(EventMask::COMPONENT) {
      listeners[4].push(index);
    }
  }

  return listeners;
}

const MAX_TARGET_FPS: u32 = 1000;

fn div_ceil_u64(numerator: u64, denominator: u64) -> u64 {
  let div = numerator / denominator;
  let rem = numerator % denominator;
  if rem == 0 {
    return div;
  }
  return div + 1;
}

/// Drives one update and render cycle per event loop wakeup.
///
/// The loop policy determines frame time warnings. Input transitions last
/// until all components have completed their frame callbacks.
struct FrameLoop {
  /// Elapsed frame duration above which a slow-frame warning is emitted,
  /// or `None` when the loop policy disables the warning.
  warning_threshold: Option<Duration>,
}

impl FrameLoop {
  /// Computes the policy's frame time warning threshold once at startup.
  ///
  /// Polling warns after 32 milliseconds. Timed waiting allows 25 percent
  /// beyond the expected interval, with the target rate capped at
  /// `MAX_TARGET_FPS`. Indefinite waiting and a zero target rate disable
  /// warnings.
  ///
  /// # Arguments
  /// - `event_loop_policy`: Configured strategy for event loop wakeups.
  ///
  /// # Returns
  /// A frame loop configured with the appropriate warning threshold.
  fn new(event_loop_policy: EventLoopPolicy) -> Self {
    let frame_warn_threshold: Option<Duration> = match event_loop_policy {
      EventLoopPolicy::Poll => Some(Duration::from_millis(32)),
      EventLoopPolicy::Wait => None,
      EventLoopPolicy::WaitUntil { target_fps } if target_fps > 0 => {
        // Compute an expected frame interval (1 / FPS) and warn only if the
        // observed frame time exceeds it by a slack factor (25%) to avoid
        // spamming on small scheduling jitter.
        let clamped_fps = target_fps.min(MAX_TARGET_FPS) as u64;
        let nanos_per_frame = div_ceil_u64(1_000_000_000, clamped_fps);
        let expected_interval = Duration::from_nanos(nanos_per_frame);

        Some(expected_interval.mul_f64(1.25))
      }
      EventLoopPolicy::WaitUntil { .. } => None,
    };

    return Self {
      warning_threshold: frame_warn_threshold,
    };
  }

  /// Updates and renders components in stack order for a single frame.
  ///
  /// A failed update is reported and that component's render is skipped.
  /// Input transitions are cleared only after every component has had a
  /// chance to read them, including when an update fails.
  ///
  /// # Arguments
  /// - `components`: Component stack to update and render.
  /// - `duration`: Time elapsed since the preceding frame.
  /// - `render`: Callback that renders a component after a successful update.
  /// - `report_error`: Callback for reporting failed component updates.
  ///
  /// # Returns
  /// Returns unit after processing the frame and clearing input transitions.
  fn run_frame(
    &self,
    components: &mut [Box<dyn Component<ComponentResult, String>>],
    duration: &Duration,
    mut render: impl FnMut(&mut dyn Component<ComponentResult, String>),
    mut report_error: impl FnMut(String),
  ) {
    for component in components.iter_mut() {
      if let Err(error) = component.on_update(duration) {
        report_error(error);
        continue;
      }

      render(component.as_mut());
    }

    #[cfg(feature = "input-mapping")]
    for component in components {
      if let Some(state) = component.input_state() {
        state.end_frame();
      }
    }

    if let Some(threshold) = self.warning_threshold {
      if *duration > threshold {
        logging::warn!(
          "Frame took too long to render: {:?} ms",
          duration.as_millis()
        );
      }
    }
  }
}

impl Runtime<(), String> for ApplicationRuntime {
  type Component = Box<dyn Component<ComponentResult, String>>;
  /// Runs the application event loop and owns the component stack and renderer.
  ///
  /// Validates input subscriptions before creating a native window when
  /// `input-mapping` is enabled. Translates events, advances mapped input
  /// and drives each frame until the event loop exits.
  ///
  /// # Returns
  /// `Ok(())` after the event loop returns normally.
  ///
  /// # Errors
  /// Returns a diagnostic if input subscription validation or render context
  /// initialization fails.
  ///
  /// # Panics
  /// Native window or event loop creation may panic when the platform
  /// cannot initialize them.
  fn run(self) -> Result<(), String> {
    let name = self.name;
    let event_loop_policy = self.event_loop_policy;
    let frames = FrameLoop::new(event_loop_policy);

    let mut component_stack = self.component_stack;

    #[cfg(feature = "input-mapping")]
    validate_input_masks(&mut component_stack)?;

    let mut event_loop = LoopBuilder::new().build();
    let window = self.window_builder.build(&mut event_loop);

    let listener_index = build_event_listener_index(&component_stack);

    let render_context = match self.render_context_builder.build(&window) {
      Ok(ctx) => ctx,
      Err(err) => {
        let msg = format!("Failed to initialize render context: {}", err);
        logging::error!("{}", msg);
        return Err(msg);
      }
    };
    let mut active_render_context = Some(render_context);

    let publisher = event_loop.create_event_publisher();
    publisher.publish_event(Events::Runtime {
      event: RuntimeEvent::Initialized,
      issued_at: Instant::now(),
    });

    #[cfg(feature = "input-mapping")]
    let mut input_focus = InputFocus::default();

    let mut current_frame = Instant::now();
    let mut cursor = CursorPosition::default();

    let mut runtime_result: Box<Result<(), String>> = Box::new(Ok(()));

    event_loop.run_forever_with_policy(
      event_loop_policy,
      move |event, target| {
        let mapped_event: Option<TranslatedEvent> = match event {
          WinitEvent::WindowEvent { event, .. } => match event {
            WinitWindowEvent::CloseRequested => {
              // Issue a Shutdown event to deallocate resources and clean up.
              target.exit();

              Some(
                Events::Runtime {
                  event: RuntimeEvent::Shutdown,
                  issued_at: Instant::now(),
                }
                .into(),
              )
            }

            WinitWindowEvent::Resized(dims) => {
              active_render_context
                .as_mut()
                .unwrap()
                .resize(dims.width, dims.height);

              Some(
                Events::Window {
                  event: WindowEvent::Resize {
                    width: dims.width,
                    height: dims.height,
                  },
                  issued_at: Instant::now(),
                }
                .into(),
              )
            }

            WinitWindowEvent::ScaleFactorChanged { .. } => None,
            WinitWindowEvent::Moved(_) => None,
            WinitWindowEvent::Destroyed => None,
            WinitWindowEvent::DroppedFile(_) => None,
            WinitWindowEvent::HoveredFile(_) => None,
            WinitWindowEvent::HoveredFileCancelled => None,

            #[cfg(feature = "input-mapping")]
            WinitWindowEvent::Focused(focused) => {
              input_focus.set_focused(focused, &mut component_stack);

              None
            }

            #[cfg(not(feature = "input-mapping"))]
            WinitWindowEvent::Focused(_) => None,

            WinitWindowEvent::KeyboardInput {
              event: key_event,
              is_synthetic,
              ..
            } => translate_key(
              key_event.physical_key,
              key_event.state,
              is_synthetic,
              #[cfg(feature = "input-mapping")]
              key_event.repeat,
            ),
            WinitWindowEvent::ModifiersChanged(_) => None,

            WinitWindowEvent::CursorMoved {
              device_id: _,
              position,
            } => Some(
              Events::Mouse {
                event: cursor.moved(position.x, position.y),
                issued_at: Instant::now(),
              }
              .into(),
            ),

            WinitWindowEvent::CursorEntered { device_id: _ } => Some(
              Events::Mouse {
                event: Mouse::EnteredWindow { device_id: 0 },
                issued_at: Instant::now(),
              }
              .into(),
            ),

            WinitWindowEvent::CursorLeft { device_id: _ } => Some(
              Events::Mouse {
                event: Mouse::LeftWindow { device_id: 0 },
                issued_at: Instant::now(),
              }
              .into(),
            ),

            WinitWindowEvent::MouseWheel {
              device_id: _,
              delta: _,
              phase: _,
            } => Some(
              Events::Mouse {
                event: Mouse::Scrolled { device_id: 0 },
                issued_at: Instant::now(),
              }
              .into(),
            ),

            WinitWindowEvent::MouseInput {
              device_id: _,
              state,
              button,
            } => Some(
              Events::Mouse {
                event: cursor.button(state, button),
                issued_at: Instant::now(),
              }
              .into(),
            ),

            WinitWindowEvent::TouchpadPressure { .. } => None,
            WinitWindowEvent::AxisMotion { .. } => None,
            WinitWindowEvent::Touch(_) => None,
            WinitWindowEvent::ThemeChanged(_) => None,
            _ => None,
          },

          WinitEvent::AboutToWait => {
            let last_frame = current_frame;
            current_frame = Instant::now();
            let duration = &current_frame.duration_since(last_frame);

            let active_render_context = active_render_context
              .as_mut()
              .expect("Couldn't get the active render context. ");

            frames.run_frame(
              &mut component_stack,
              duration,
              |component| {
                let commands = component.on_render(active_render_context);
                active_render_context.render(commands);
              },
              |error| {
                logging::error!("{}", error);
                publisher.publish_event(Events::Runtime {
                  event: RuntimeEvent::ComponentPanic { message: error },
                  issued_at: Instant::now(),
                });
              },
            );

            None
          }

          // Redraw requests are handled implicitly when AboutToWait fires; ignore explicit requests
          WinitEvent::NewEvents(_) => None,
          WinitEvent::DeviceEvent {
            device_id: _,
            event: _,
          } => None,
          WinitEvent::UserEvent(lambda_event) => match lambda_event {
            Events::Runtime {
              event,
              issued_at: _,
            } => match event {
              RuntimeEvent::Initialized => {
                logging::debug!(
                  "Initializing all of the components for the runtime: {}",
                  name
                );
                for component in &mut component_stack {
                  let attach_result = component
                    .on_attach(active_render_context.as_mut().unwrap());
                  if let Err(error) = attach_result {
                    logging::error!("{}", error);
                    publisher.publish_event(Events::Runtime {
                      event: RuntimeEvent::ComponentPanic { message: error },
                      issued_at: Instant::now(),
                    });
                  }
                }
                None
              }
              RuntimeEvent::Shutdown => {
                for component in &mut component_stack {
                  let detach_result = component
                    .on_detach(active_render_context.as_mut().unwrap());
                  if let Err(error) = detach_result {
                    logging::error!("{}", error);
                    publisher.publish_event(Events::Runtime {
                      event: RuntimeEvent::ComponentPanic { message: error },
                      issued_at: Instant::now(),
                    });
                  }
                }
                *runtime_result = Ok(());
                None
              }
              RuntimeEvent::ComponentPanic { message } => {
                *runtime_result = Err(message);
                None
              }
            },
            _ => None,
          },
          WinitEvent::Suspended => None,
          WinitEvent::Resumed => None,
          WinitEvent::MemoryWarning => None,
          // No RedrawEventsCleared in winit 0.29
          WinitEvent::LoopExiting => {
            active_render_context
              .take()
              .expect("[ERROR] The render API has been already taken.")
              .destroy();

            logging::info!("All resources were successfully deleted.");
            None
          }
        };

        if let Some(event) = mapped_event {
          #[cfg(feature = "input-mapping")]
          let event = input_focus.filter(event);

          logging::trace!("Sending event: {:?} to all components", event.event);

          dispatch_event(
            &event,
            &listener_index,
            &mut component_stack,
            |error| {
              logging::error!("{}", error);
              publisher.publish_event(Events::Runtime {
                event: RuntimeEvent::ComponentPanic { message: error },
                issued_at: Instant::now(),
              });
            },
          );
        }
      },
    );

    return Ok(());
  }

  /// When an application runtime starts, it will attach all of the components that
  /// have been added during the construction phase in the users code.
  fn on_start(&mut self) {
    logging::info!("Starting the runtime: {}", self.name);
  }

  fn on_stop(&mut self) {
    logging::info!("Stopping the runtime: {}", self.name);
  }
}

#[cfg(all(test, feature = "input-mapping"))]
mod input_tests;

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    events::{
      ComponentEvent,
      Key,
      RuntimeEvent,
      WindowEvent,
    },
    render::RenderContext,
  };

  /// Translation retains fractional positions even without any listeners.
  #[test]
  fn cursor_sample_keeps_each_move_and_tracks_the_latest_position() {
    let mut cursor = CursorPosition::default();
    assert_eq!((cursor.x, cursor.y), (0.0, 0.0));

    let first = cursor.moved(12.5, -3.25);
    assert_eq!((cursor.x, cursor.y), (12.5, -3.25));

    let second = cursor.moved(40.0, 50.0);
    assert_eq!((cursor.x, cursor.y), (40.0, 50.0));

    assert!(matches!(
      first,
      Mouse::Moved {
        x: 12.5,
        y: -3.25,
        ..
      }
    ));
    assert!(matches!(
      second,
      Mouse::Moved {
        x: 40.0,
        y: 50.0,
        ..
      }
    ));
  }

  /// A drag snapshots both endpoints. Only movement changes the sample,
  /// so a resize, scale change or cursor exit between events preserves it.
  #[test]
  fn cursor_button_snapshots_each_endpoint_and_maps_extra_buttons() {
    let mut cursor = CursorPosition::default();

    let initial = cursor.button(ElementState::Pressed, MouseButton::Left);
    assert!(matches!(
      initial,
      Mouse::Pressed {
        button: Button::Left,
        x: 0.0,
        y: 0.0,
        device_id: 0
      }
    ));

    cursor.moved(12.5, -3.25);
    let pressed = cursor.button(ElementState::Pressed, MouseButton::Back);

    cursor.moved(40.0, 50.0);
    let released = cursor.button(ElementState::Released, MouseButton::Back);

    cursor.moved(0.0, 0.0);
    let origin = cursor.button(ElementState::Pressed, MouseButton::Forward);

    assert!(matches!(
      pressed,
      Mouse::Pressed {
        button: Button::Other(8),
        x: 12.5,
        y: -3.25,
        device_id: 0
      }
    ));
    assert!(matches!(
      released,
      Mouse::Released {
        button: Button::Other(8),
        x: 40.0,
        y: 50.0,
        device_id: 0
      }
    ));
    assert!(matches!(
      origin,
      Mouse::Pressed {
        button: Button::Other(9),
        x: 0.0,
        y: 0.0,
        device_id: 0
      }
    ));
  }

  /// Legacy component that counts raw events for dispatch assertions.
  #[derive(Default)]
  pub(super) struct RecordingComponent {
    /// Event categories the fixture subscribes to.
    mask: EventMask,
    /// Number of raw window callbacks invoked.
    window_event_count: u32,
    /// Number of raw keyboard callbacks invoked.
    keyboard_event_count: u32,
    /// Number of raw mouse callbacks invoked.
    mouse_event_count: u32,
    /// Number of raw runtime callbacks invoked.
    runtime_event_count: u32,
    /// Number of raw component callbacks invoked.
    component_event_count: u32,
    /// Whether the window callback should return a test error.
    fail_window: bool,
  }

  impl Component<ComponentResult, String> for RecordingComponent {
    fn on_attach(
      &mut self,
      _render_context: &mut RenderContext,
    ) -> Result<ComponentResult, String> {
      return Ok(ComponentResult::Success);
    }

    fn on_detach(
      &mut self,
      _render_context: &mut RenderContext,
    ) -> Result<ComponentResult, String> {
      return Ok(ComponentResult::Success);
    }

    fn event_mask(&self) -> EventMask {
      return self.mask;
    }

    fn on_window_event(&mut self, _event: &WindowEvent) -> Result<(), String> {
      self.window_event_count += 1;
      if self.fail_window {
        return Err("window failure".to_string());
      }
      return Ok(());
    }

    fn on_keyboard_event(&mut self, _event: &Key) -> Result<(), String> {
      self.keyboard_event_count += 1;
      return Ok(());
    }

    fn on_mouse_event(
      &mut self,
      _event: &crate::events::Mouse,
    ) -> Result<(), String> {
      self.mouse_event_count += 1;
      return Ok(());
    }

    fn on_runtime_event(
      &mut self,
      _event: &RuntimeEvent,
    ) -> Result<(), String> {
      self.runtime_event_count += 1;
      return Ok(());
    }

    fn on_component_event(
      &mut self,
      _event: &ComponentEvent,
    ) -> Result<(), String> {
      self.component_event_count += 1;
      return Ok(());
    }

    fn on_update(
      &mut self,
      _last_frame: &std::time::Duration,
    ) -> Result<ComponentResult, String> {
      return Ok(ComponentResult::Success);
    }

    fn on_render(
      &mut self,
      _render_context: &mut RenderContext,
    ) -> Vec<crate::render::command::RenderCommand> {
      return Vec::new();
    }
  }

  #[test]
  fn dispatch_skips_component_when_mask_is_none() {
    let mut component = RecordingComponent {
      mask: EventMask::NONE,
      ..Default::default()
    };

    let event = Events::Window {
      event: WindowEvent::Close,
      issued_at: Instant::now(),
    };
    let event_mask = event.mask();

    dispatch_event_to_component(&event.into(), event_mask, &mut component)
      .unwrap();

    assert_eq!(component.window_event_count, 0);
  }

  #[test]
  fn dispatch_skips_component_when_mask_does_not_contain_event() {
    let mut component = RecordingComponent {
      mask: EventMask::KEYBOARD,
      ..Default::default()
    };

    let event = Events::Window {
      event: WindowEvent::Close,
      issued_at: Instant::now(),
    };
    let event_mask = event.mask();

    dispatch_event_to_component(&event.into(), event_mask, &mut component)
      .unwrap();

    assert_eq!(component.window_event_count, 0);
    assert_eq!(component.keyboard_event_count, 0);
  }

  #[test]
  fn dispatch_calls_exact_handler_when_mask_contains_event() {
    let mut component = RecordingComponent {
      mask: EventMask::WINDOW | EventMask::KEYBOARD,
      ..Default::default()
    };

    let window_event = Events::Window {
      event: WindowEvent::Resize {
        width: 1,
        height: 2,
      },
      issued_at: Instant::now(),
    };
    let window_event_mask = window_event.mask();

    dispatch_event_to_component(
      &window_event.into(),
      window_event_mask,
      &mut component,
    )
    .unwrap();

    assert_eq!(component.window_event_count, 1);
    assert_eq!(component.keyboard_event_count, 0);

    let keyboard_event = Events::Keyboard {
      event: Key::Pressed {
        scan_code: 0,
        virtual_key: None,
      },
      issued_at: Instant::now(),
    };
    let keyboard_event_mask = keyboard_event.mask();

    dispatch_event_to_component(
      &keyboard_event.into(),
      keyboard_event_mask,
      &mut component,
    )
    .unwrap();

    assert_eq!(component.window_event_count, 1);
    assert_eq!(component.keyboard_event_count, 1);
  }

  #[test]
  fn dispatch_returns_fatal_error_message_on_handler_failure() {
    let mut component = RecordingComponent {
      mask: EventMask::WINDOW,
      fail_window: true,
      ..Default::default()
    };

    let event = Events::Window {
      event: WindowEvent::Close,
      issued_at: Instant::now(),
    };
    let event_mask = event.mask();

    let error =
      dispatch_event_to_component(&event.into(), event_mask, &mut component)
        .unwrap_err();

    assert!(error.contains("A component has panicked while handling an event."));
    assert!(error.contains("window failure"));
  }

  #[test]
  fn event_listener_bucket_maps_each_category() {
    assert_eq!(event_listener_bucket(EventMask::WINDOW), Ok(0));
    assert_eq!(event_listener_bucket(EventMask::KEYBOARD), Ok(1));
    assert_eq!(event_listener_bucket(EventMask::MOUSE), Ok(2));
    assert_eq!(event_listener_bucket(EventMask::RUNTIME), Ok(3));
    assert_eq!(event_listener_bucket(EventMask::COMPONENT), Ok(4));
  }

  #[test]
  fn event_listener_bucket_rejects_empty_mask() {
    let error = event_listener_bucket(EventMask::NONE).unwrap_err();
    assert!(error.contains("Unsupported event mask"));
  }

  #[test]
  fn event_listener_bucket_rejects_multi_bit_masks() {
    let error = event_listener_bucket(EventMask::WINDOW | EventMask::KEYBOARD)
      .unwrap_err();
    assert!(error.contains("Unsupported event mask"));
  }

  #[test]
  fn build_event_listener_index_registers_only_matching_components() {
    let components: Vec<Box<dyn Component<ComponentResult, String>>> = vec![
      Box::new(RecordingComponent {
        mask: EventMask::WINDOW | EventMask::KEYBOARD,
        ..Default::default()
      }),
      Box::new(RecordingComponent {
        mask: EventMask::RUNTIME,
        ..Default::default()
      }),
      Box::new(RecordingComponent {
        mask: EventMask::NONE,
        ..Default::default()
      }),
      Box::new(RecordingComponent {
        mask: EventMask::MOUSE | EventMask::COMPONENT,
        ..Default::default()
      }),
    ];

    let listeners = build_event_listener_index(&components);
    assert_eq!(listeners[0], vec![0]);
    assert_eq!(listeners[1], vec![0]);
    assert_eq!(listeners[2], vec![3]);
    assert_eq!(listeners[3], vec![1]);
    assert_eq!(listeners[4], vec![3]);
  }
}
