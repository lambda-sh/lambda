//! The application runtime is the default runtime for Lambda applications. It
//! provides a window and a render context which can be used to render
//! both 2D and 3D graphics to the screen.

use std::{
  num::NonZeroU64,
  time::{
    Duration,
    Instant,
  },
};

use lambda_platform::winit::{
  winit_exports::{
    ControlFlow,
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
    targets::surface::SurfaceError,
    window::WindowBuilder,
    RenderContextBuilder,
    RenderError,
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
  frame_limit: Option<NonZeroU64>,
  #[cfg(feature = "profiling-core")]
  profiler: Option<crate::profiling::Profiler>,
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
      frame_limit: None,
      #[cfg(feature = "profiling-core")]
      profiler: None,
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
  /// - [`EventLoopPolicy::Poll`]: Continuous updates. While the window is
  ///   hidden, the loop waits up to one 60 Hz interval between updates.
  ///   Incoming events can wake it earlier.
  /// - [`EventLoopPolicy::Wait`]: Sleep until events arrive, minimal CPU usage when idle
  /// - [`EventLoopPolicy::WaitUntil`]: Wake at a fixed cadence (best effort)
  pub fn with_event_loop_policy(mut self, policy: EventLoopPolicy) -> Self {
    self.event_loop_policy = policy;
    return self;
  }

  /// Request normal shutdown after a fixed number of update cycles.
  ///
  /// Each cycle counts once, even if a component fails or submits no draws.
  /// The default is unlimited. A window close can still end the run early.
  ///
  /// # Arguments
  /// - `frames` - Maximum number of update cycles for this run.
  ///
  /// # Returns
  /// The builder with the requested limit and unchanged event loop policy.
  pub fn with_frame_limit(mut self, frames: NonZeroU64) -> Self {
    self.frame_limit = Some(frames);
    return self;
  }

  /// Attach a profiler before the runtime creates rendering resources.
  ///
  /// Enable `profiling-runtime` for automatic component measurements.
  /// With `profiling-gpu`, attachment also prepares supported pass queries.
  /// Attachment alone does not start a manual session.
  ///
  /// # Arguments
  /// - `profiler` - A clone of the handle controlling the recording.
  ///
  /// # Returns
  /// The configured builder. Without recording support the builder is unchanged.
  pub fn with_profiler(self, profiler: crate::profiling::Profiler) -> Self {
    #[cfg(feature = "profiling-core")]
    return Self {
      profiler: Some(profiler),
      ..self
    };
    #[cfg(not(feature = "profiling-core"))]
    {
      let _ = profiler;
      return self;
    }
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
      frame_limit: self.frame_limit,
      #[cfg(feature = "profiling-core")]
      profiler: self.profiler,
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
  frame_limit: Option<NonZeroU64>,
  #[cfg(feature = "profiling-core")]
  profiler: Option<crate::profiling::Profiler>,
  name: String,
  render_context_builder: RenderContextBuilder,
  window_builder: WindowBuilder,
  event_loop_policy: EventLoopPolicy,
  component_stack: Vec<Box<dyn Component<ComponentResult, String>>>,
}

const HIDDEN_UPDATE_RATE: u32 = 60;

/// Window notifications and surface acquisition can arrive in either
/// order. Only a window notification can establish persistent occlusion.
#[derive(Default)]
struct Presentation {
  occluded: bool,
  zero_sized: bool,
  retry_at: Option<Instant>,
}

impl Presentation {
  /// A visibility change supersedes a temporary acquisition failure.
  fn set_occluded(&mut self, occluded: bool) {
    self.occluded = occluded;
    self.retry_at = None;
  }

  /// Allow independent offscreen components and a first render to
  /// discover whether a component actually needs the window.
  fn should_render(&self, uses_surface: bool, now: Instant) -> bool {
    return !uses_surface || !self.unavailable(now);
  }

  fn unavailable(&self, now: Instant) -> bool {
    return self.occluded
      || self.zero_sized
      || self.retry_at.is_some_and(|deadline| now < deadline);
  }

  /// Back off if the backend detects occlusion before the window system.
  /// Retry even on platforms that never report a visibility change.
  fn acquisition_blocked(&mut self, now: Instant) {
    self.retry_at = Some(now + Duration::from_millis(100));
  }

  /// Replace the missing presentation wait only for continuous polling.
  fn policy(
    &self,
    requested: EventLoopPolicy,
    now: Instant,
  ) -> EventLoopPolicy {
    if requested == EventLoopPolicy::Poll && self.unavailable(now) {
      return EventLoopPolicy::WaitUntil {
        target_fps: HIDDEN_UPDATE_RATE,
      };
    }
    return requested;
  }
}

/// Count one completed cycle and signal shutdown exactly at the limit.
fn finish_frame(remaining: &mut Option<NonZeroU64>) -> bool {
  let Some(count) = *remaining else {
    return false;
  };
  *remaining = NonZeroU64::new(count.get() - 1);
  return remaining.is_none();
}

fn format_component_handler_failure(error: &String) -> String {
  return format!(
    "A component has panicked while handling an event. {:?}",
    error
  );
}

fn dispatch_event_to_component(
  event: &Events,
  event_mask: EventMask,
  component: &mut dyn Component<ComponentResult, String>,
) -> Result<(), String> {
  let component_mask = component.event_mask();

  if !component_mask.contains(event_mask) {
    return Ok(());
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

impl ApplicationRuntime {
  /// Keep device setup and all early exits inside the recording lifetime.
  fn run_loop(self) -> Result<(), String> {
    let mut remaining_frames = self.frame_limit;
    #[cfg(any(
      feature = "profiling-runtime",
      feature = "profiling-render",
      feature = "profiling-gpu",
      all(feature = "physics-2d", feature = "profiling-physics")
    ))]
    let profiler = self.profiler;
    #[cfg(feature = "profiling-runtime")]
    let startup = crate::profiling::RuntimeFrame::startup(profiler.as_ref());
    let name = self.name;
    let event_loop_policy = self.event_loop_policy;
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
    let mut event_loop = LoopBuilder::new().build();
    let window = self.window_builder.build(&mut event_loop);
    let mut component_stack = self.component_stack;
    let listener_index = build_event_listener_index(&component_stack);
    let mut surface_components = vec![false; component_stack.len()];
    let mut presentation = Presentation::default();
    let mut previous_policy = event_loop_policy;
    let renderer = self.render_context_builder;
    #[cfg(feature = "profiling-gpu")]
    let renderer = renderer.with_pass_timestamps(
      profiler
        .as_ref()
        .is_some_and(|handle| handle.request_timestamps),
    );
    #[cfg(feature = "profiling-gpu-detail")]
    let renderer = renderer.with_draw_timestamps(
      profiler
        .as_ref()
        .is_some_and(|handle| handle.gpu_detail && handle.request_timestamps),
    );
    let render_context = match renderer.build(&window) {
      Ok(ctx) => ctx,
      Err(err) => {
        let msg = format!("Failed to initialize render context: {}", err);
        logging::error!("{}", msg);
        return Err(msg);
      }
    };
    let mut active_render_context = Some(render_context);
    // Only successfully attached components own a live runtime lifecycle.
    let mut attached = Vec::with_capacity(component_stack.len());

    let publisher = event_loop.create_event_publisher();
    publisher.publish_event(Events::Runtime {
      event: RuntimeEvent::Initialized,
      issued_at: Instant::now(),
    });

    let mut current_frame = Instant::now();
    let mut runtime_result: Box<Result<(), String>> = Box::new(Ok(()));

    #[cfg(feature = "profiling-runtime")]
    drop(startup);
    event_loop.run_forever_with_policy(
      event_loop_policy,
      move |event, target| {
        let shutdown = || {
          if target.exiting() {
            return None;
          }
          target.exit();
          return Some(Events::Runtime {
            event: RuntimeEvent::Shutdown,
            issued_at: Instant::now(),
          });
        };
        let mapped_event: Option<Events> = match event {
          WinitEvent::WindowEvent { event, .. } => match event {
            WinitWindowEvent::CloseRequested => shutdown(),
            WinitWindowEvent::Occluded(hidden) => {
              presentation.set_occluded(hidden);
              None
            }
            WinitWindowEvent::Resized(dims) => {
              presentation.zero_sized = dims.width == 0 || dims.height == 0;
              active_render_context
                .as_mut()
                .unwrap()
                .resize(dims.width, dims.height);

              Some(Events::Window {
                event: WindowEvent::Resize {
                  width: dims.width,
                  height: dims.height,
                },
                issued_at: Instant::now(),
              })
            }
            WinitWindowEvent::ScaleFactorChanged { .. } => None,
            WinitWindowEvent::Moved(_) => None,
            WinitWindowEvent::Destroyed => None,
            WinitWindowEvent::DroppedFile(_) => None,
            WinitWindowEvent::HoveredFile(_) => None,
            WinitWindowEvent::HoveredFileCancelled => None,
            // Character input is delivered via IME; ignore here for now
            WinitWindowEvent::Focused(_) => None,
            WinitWindowEvent::KeyboardInput {
              event: key_event,
              is_synthetic,
              ..
            } => match (key_event.state, is_synthetic) {
              (ElementState::Pressed, false) => {
                let (scan_code, virtual_key) = match key_event.physical_key {
                  WinitPhysicalKey::Code(code) => (0, Some(code)),
                  _ => (0, None),
                };
                Some(Events::Keyboard {
                  event: Key::Pressed {
                    scan_code,
                    virtual_key,
                  },
                  issued_at: Instant::now(),
                })
              }
              (ElementState::Released, false) => {
                let (scan_code, virtual_key) = match key_event.physical_key {
                  WinitPhysicalKey::Code(code) => (0, Some(code)),
                  _ => (0, None),
                };
                Some(Events::Keyboard {
                  event: Key::Released {
                    scan_code,
                    virtual_key,
                  },
                  issued_at: Instant::now(),
                })
              }
              _ => None,
            },
            WinitWindowEvent::ModifiersChanged(_) => None,
            WinitWindowEvent::CursorMoved {
              device_id: _,
              position,
            } => Some(Events::Mouse {
              event: Mouse::Moved {
                x: position.x,
                y: position.y,
                dx: 0.0,
                dy: 0.0,
                device_id: 0,
              },
              issued_at: Instant::now(),
            }),
            WinitWindowEvent::CursorEntered { device_id: _ } => {
              Some(Events::Mouse {
                event: Mouse::EnteredWindow { device_id: 0 },
                issued_at: Instant::now(),
              })
            }
            WinitWindowEvent::CursorLeft { device_id: _ } => {
              Some(Events::Mouse {
                event: Mouse::LeftWindow { device_id: 0 },
                issued_at: Instant::now(),
              })
            }
            WinitWindowEvent::MouseWheel {
              device_id: _,
              delta: _,
              phase: _,
            } => Some(Events::Mouse {
              event: Mouse::Scrolled { device_id: 0 },
              issued_at: Instant::now(),
            }),
            WinitWindowEvent::MouseInput {
              device_id: _,
              state,
              button,
            } => {
              // Map winit button to our button type
              let button = match button {
                MouseButton::Left => Button::Left,
                MouseButton::Right => Button::Right,
                MouseButton::Middle => Button::Middle,
                MouseButton::Other(other) => Button::Other(other),
                MouseButton::Back => Button::Other(8),
                MouseButton::Forward => Button::Other(9),
              };

              let event = match state {
                ElementState::Pressed => Mouse::Pressed {
                  button,
                  x: 0.0,
                  y: 0.0,
                  device_id: 0,
                },
                ElementState::Released => Mouse::Released {
                  button,
                  x: 0.0,
                  y: 0.0,
                  device_id: 0,
                },
              };

              Some(Events::Mouse {
                event,
                issued_at: Instant::now(),
              })
            }
            WinitWindowEvent::TouchpadPressure { .. } => None,
            WinitWindowEvent::AxisMotion { .. } => None,
            WinitWindowEvent::Touch(_) => None,
            WinitWindowEvent::ThemeChanged(_) => None,
            _ => None,
          },
          WinitEvent::AboutToWait if target.exiting() => None,
          WinitEvent::AboutToWait => {
            let last_frame = current_frame;
            current_frame = Instant::now();
            let duration = &current_frame.duration_since(last_frame);
            #[cfg(any(
              feature = "profiling-runtime",
              feature = "profiling-render",
              feature = "profiling-gpu",
              all(feature = "physics-2d", feature = "profiling-physics")
            ))]
            let frame = crate::profiling::RuntimeFrame::begin(
              profiler.as_ref(),
              previous_policy,
            );
            #[cfg(all(
              any(
                feature = "profiling-gpu",
                feature = "profiling-render",
                all(feature = "physics-2d", feature = "profiling-physics")
              ),
              not(feature = "profiling-runtime")
            ))]
            let _frame = frame;

            let active_render_context = active_render_context
              .as_mut()
              .expect("Couldn't get the active render context. ");
            let components =
              component_stack.iter_mut().zip(&mut surface_components);
            #[cfg(any(
              feature = "profiling-runtime",
              feature = "profiling-render-detail"
            ))]
            let components = components.enumerate();
            for component in components {
              #[cfg(any(
                feature = "profiling-runtime",
                feature = "profiling-render-detail"
              ))]
              let (index, component) = component;
              let (component, uses_surface) = component;
              #[cfg(feature = "profiling-render-detail")]
              let _render_component =
                crate::profiling::render::component(profiler.as_ref(), index);
              let update_result = {
                #[cfg(feature = "profiling-runtime")]
                let _update = frame.phase(index, "runtime.component.update");
                component.on_update(duration)
              };
              if let Err(error) = update_result {
                logging::error!("{}", error);
                publisher.publish_event(Events::Runtime {
                  event: RuntimeEvent::ComponentPanic { message: error },
                  issued_at: Instant::now(),
                });
                continue;
              }
              if !presentation.should_render(*uses_surface, current_frame) {
                continue;
              }
              let commands = {
                #[cfg(feature = "profiling-runtime")]
                let _render = frame.phase(index, "runtime.component.render");
                component.on_render(active_render_context)
              };
              match active_render_context.try_render(commands) {
                Ok(presented) => *uses_surface = presented,
                Err(RenderError::Surface(SurfaceError::Occluded)) => {
                  *uses_surface = true;
                  presentation.acquisition_blocked(current_frame);
                }
                Err(error) => active_render_context.report_error(error),
              }
            }

            // An update or attachment may itself have queued transfers.
            // Without a render callback these would otherwise accumulate.
            if presentation.unavailable(current_frame) {
              active_render_context
                .gpu()
                .platform()
                .flush_pending_uploads();
            }

            // Warn if the time between frames significantly exceeds the expected
            // interval for the selected event loop policy.
            //
            // - Poll: uses a fixed 32 ms threshold (~30 fps).
            // - WaitUntil: uses a threshold derived from the target FPS.
            // - Wait: disabled (duration includes idle sleep time).
            if let Some(threshold) = frame_warn_threshold
              .filter(|_| previous_policy == event_loop_policy)
            {
              if *duration > threshold {
                logging::warn!(
                  "Frame took too long to render: {:?} ms",
                  duration.as_millis()
                );
              }
            }

            // The next interval belongs to the policy that put the
            // loop to sleep, even if the wake event restores visibility.
            previous_policy =
              presentation.policy(event_loop_policy, current_frame);
            if previous_policy != event_loop_policy {
              target.set_control_flow(ControlFlow::WaitUntil(
                current_frame + Duration::from_secs(1) / HIDDEN_UPDATE_RATE,
              ));
            }
            if finish_frame(&mut remaining_frames) {
              shutdown()
            } else {
              None
            }
          }
          WinitEvent::NewEvents(cause) => {
            #[cfg(feature = "profiling-runtime")]
            crate::profiling::RuntimeFrame::wake(profiler.as_ref(), cause);
            #[cfg(not(feature = "profiling-runtime"))]
            let _ = cause;
            None
          }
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
                for (index, component) in component_stack.iter_mut().enumerate()
                {
                  #[cfg(feature = "profiling-render-detail")]
                  let _render_component = crate::profiling::render::component(
                    profiler.as_ref(),
                    index,
                  );
                  #[cfg(feature = "profiling-runtime-detail")]
                  let _attach = crate::profiling::RuntimeFrame::operation(
                    profiler.as_ref(),
                    "runtime.component.attach",
                    Some(index),
                  );
                  let attach_result = component
                    .on_attach(active_render_context.as_mut().unwrap());
                  if let Err(error) = attach_result {
                    logging::error!("{}", error);
                    publisher.publish_event(Events::Runtime {
                      event: RuntimeEvent::ComponentPanic { message: error },
                      issued_at: Instant::now(),
                    });
                  } else {
                    attached.push(index);
                  }
                }
                None
              }
              RuntimeEvent::Shutdown => shutdown(),
              RuntimeEvent::ComponentPanic { message } => {
                *runtime_result = Err(message);
                None
              }
            },
            _ => None,
          },
          WinitEvent::Suspended => {
            #[cfg(feature = "profiling-runtime")]
            crate::profiling::RuntimeFrame::suspend(profiler.as_ref(), true);
            None
          }
          WinitEvent::Resumed => {
            #[cfg(feature = "profiling-runtime")]
            crate::profiling::RuntimeFrame::suspend(profiler.as_ref(), false);
            None
          }
          WinitEvent::MemoryWarning => None,
          // No RedrawEventsCleared in winit 0.29
          WinitEvent::LoopExiting => {
            // Frame limits and window close requests dispatch shutdown
            // directly. All exit paths converge here after the listeners
            // have run and before the context releases its resources.
            if let Some(mut context) = active_render_context.take() {
              for index in attached.drain(..) {
                #[cfg(feature = "profiling-render-detail")]
                let _render_component =
                  crate::profiling::render::component(profiler.as_ref(), index);
                #[cfg(feature = "profiling-runtime-detail")]
                let _detach = crate::profiling::RuntimeFrame::operation(
                  profiler.as_ref(),
                  "runtime.component.detach",
                  Some(index),
                );
                if let Err(error) =
                  component_stack[index].on_detach(&mut context)
                {
                  // The loop cannot deliver another event. Continue cleanup.
                  logging::error!(
                    "Failed to detach component {}: {}",
                    index,
                    error
                  );
                }
              }
              context.destroy();
              logging::info!("All resources were successfully deleted.");
            }
            None
          }
        };

        if let Some(event) = mapped_event {
          #[cfg(feature = "profiling-runtime")]
          let _dispatch =
            crate::profiling::RuntimeFrame::dispatch(profiler.as_ref(), &event);
          logging::trace!("Sending event: {:?} to all components", event);

          let event_mask = event.mask();
          let bucket = match event_listener_bucket(event_mask) {
            Ok(bucket) => bucket,
            Err(error) => {
              logging::error!("{}", error);
              publisher.publish_event(Events::Runtime {
                event: RuntimeEvent::ComponentPanic { message: error },
                issued_at: Instant::now(),
              });
              return;
            }
          };
          let listeners = &listener_index[bucket];
          for component_index in listeners {
            let component = match component_stack.get_mut(*component_index) {
              Some(component) => component,
              None => {
                let error = format!(
                  "Listener index {} is out of bounds for component stack.",
                  component_index
                );
                logging::error!("{}", error);
                publisher.publish_event(Events::Runtime {
                  event: RuntimeEvent::ComponentPanic { message: error },
                  issued_at: Instant::now(),
                });
                return;
              }
            };
            let event_result = {
              #[cfg(feature = "profiling-render-detail")]
              let _render_component = crate::profiling::render::component(
                profiler.as_ref(),
                *component_index,
              );
              #[cfg(feature = "profiling-runtime-detail")]
              let _listener = crate::profiling::RuntimeFrame::operation(
                profiler.as_ref(),
                "runtime.component.event",
                Some(*component_index),
              );
              dispatch_event_to_component(
                &event,
                event_mask,
                component.as_mut(),
              )
            };

            if let Err(error) = event_result {
              logging::error!("{}", error);
              publisher.publish_event(Events::Runtime {
                event: RuntimeEvent::ComponentPanic { message: error },
                issued_at: Instant::now(),
              });
            }
          }
        }
      },
    );
    return Ok(());
  }
}
impl Runtime<(), String> for ApplicationRuntime {
  type Component = Box<dyn Component<ComponentResult, String>>;

  /// Run an attached launch recording across setup, callbacks and teardown.
  ///
  /// # Returns
  /// Success after the event loop and any runtime-owned capture complete.
  ///
  /// # Errors
  /// Reports a launch, runtime or recording publication failure.
  fn run(self) -> Result<(), String> {
    #[cfg(feature = "profiling-core")]
    let recording = self
      .profiler
      .as_ref()
      .map(|profiler| profiler.launch())
      .transpose()
      .map_err(|error| error.to_string())?
      .flatten();
    let result = self.run_loop();
    #[cfg(feature = "profiling-core")]
    if let Some(recording) = recording {
      let saved = recording.stop().and_then(|completion| completion.wait());
      if let Err(error) = saved {
        if result.is_ok() {
          return Err(error.to_string());
        }
        logging::error!("Profiler finalization failed: {}", error);
      }
    }
    return result;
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

  /// Hiding a window pauses only previously identified surface work.
  /// Window visibility and drawable size recover independently.
  #[test]
  fn hidden_surface_keeps_updates_and_offscreen_work() {
    let now = Instant::now();
    let mut presentation = Presentation::default();
    let mut remaining = NonZeroU64::new(3);
    for (index, hidden) in [false, true, false].into_iter().enumerate() {
      presentation.set_occluded(hidden);
      assert_eq!(presentation.should_render(true, now), !hidden);
      assert!(presentation.should_render(false, now));
      assert_eq!(finish_frame(&mut remaining), index == 2);
    }
    presentation.zero_sized = true;
    presentation.set_occluded(false);
    assert!(!presentation.should_render(true, now));
    presentation.zero_sized = false;
    assert!(presentation.should_render(true, now));
  }

  /// Backend-only occlusion needs a retry. An explicit visibility
  /// notification can restore drawing earlier or keep it paused longer.
  #[test]
  fn occlusion_retries_and_preserves_explicit_waits() {
    let now = Instant::now();
    let later = now + Duration::from_millis(100);
    let mut presentation = Presentation::default();
    presentation.acquisition_blocked(now);
    assert!(!presentation.should_render(true, now));
    assert!(presentation.should_render(true, later));
    assert_eq!(
      presentation.policy(EventLoopPolicy::Poll, now),
      EventLoopPolicy::WaitUntil { target_fps: 60 }
    );
    for policy in [
      EventLoopPolicy::Wait,
      EventLoopPolicy::WaitUntil { target_fps: 24 },
    ] {
      assert_eq!(presentation.policy(policy, now), policy);
    }
    presentation.set_occluded(true);
    assert!(!presentation.should_render(true, later));
    presentation.set_occluded(false);
    assert!(presentation.should_render(true, now));
    assert_eq!(
      presentation.policy(EventLoopPolicy::Poll, now),
      EventLoopPolicy::Poll
    );
  }

  /// The default never requests shutdown, and a limit fires only once.
  #[test]
  fn shutdown_after_the_last_update_cycle() {
    let mut unlimited = None;
    assert!(!finish_frame(&mut unlimited));
    let mut remaining = NonZeroU64::new(2);
    assert!(!finish_frame(&mut remaining));
    assert!(finish_frame(&mut remaining));
    assert!(!finish_frame(&mut remaining));
  }

  #[derive(Default)]
  struct RecordingComponent {
    mask: EventMask,
    window_event_count: u32,
    keyboard_event_count: u32,
    mouse_event_count: u32,
    runtime_event_count: u32,
    component_event_count: u32,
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

    dispatch_event_to_component(&event, event_mask, &mut component).unwrap();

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

    dispatch_event_to_component(&event, event_mask, &mut component).unwrap();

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
      &window_event,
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
      &keyboard_event,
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

    let error = dispatch_event_to_component(&event, event_mask, &mut component)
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
