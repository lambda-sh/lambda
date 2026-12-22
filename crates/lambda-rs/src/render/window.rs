//! Window construction and handle wrapper for rendering applications.
//!
//! Configure a [`WindowBuilder`] before entering the event loop. Create
//! the window on first resume and then build a
//! [`RenderContext`](super::RenderContext) if the window needs a renderer.
//!
//! ```rust,no_run
//! use lambda::render::window::{
//!   run_window_loop, WindowBuilder, WindowLoopEvent,
//! };
//!
//! fn main() -> Result<(), String> {
//!   return run_window_loop(
//!     |context| WindowBuilder::new().build(context),
//!     |window, context, event| {
//!       match event {
//!         WindowLoopEvent::Resumed => window.redraw(),
//!         WindowLoopEvent::CloseRequested => context.exit(),
//!         _ => {}
//!       }
//!       return Ok(());
//!     },
//!   );
//! }
//! ```

use lambda_platform::winit::{
  winit_exports::{
    ActiveEventLoop,
    Event,
    WindowEvent,
  },
  EventLoopPolicy,
  LoopBuilder,
  WindowHandle,
  WindowHandleBuilder,
  WindowProperties,
};

/// Access to a running event loop for the duration of one callback.
pub struct WindowContext<'callback> {
  /// Borrowed native target, never retained by a window.
  pub(crate) target: &'callback ActiveEventLoop,
}

impl WindowContext<'_> {
  /// Request shutdown when the current callback finishes.
  pub fn exit(&self) {
    self.target.exit();
  }
}

/// Notifications for a directly managed window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowLoopEvent {
  /// The display is active, including the first successful startup.
  Resumed,
  /// The application should pause surface rendering.
  Suspended,
  /// The drawable area changed size, possibly to zero while hidden.
  Resized {
    /// Drawable width in physical pixels.
    width: u32,
    /// Drawable height in physical pixels.
    height: u32,
  },
  /// The window system requested a new frame.
  RedrawRequested,
  /// The user requested closure. Call [`WindowContext::exit`] to accept.
  CloseRequested,
}

/// Manage a window directly on the main thread.
///
/// Use [`crate::runtimes::ApplicationRuntimeBuilder`] for component dispatch,
/// frame scheduling and automatic rendering.
///
/// # Arguments
/// - `initialize` - Creates the window and any dependent state on first resume.
/// - `handle` - Receives the retained state and window notifications. The
///   event loop waits between notifications. Request redraws as needed.
///
/// # Returns
/// Success after the loop exits and releases the application state.
///
/// # Errors
/// Reports native initialization, callback and event loop failures.
///
/// # Panics
/// Some platforms require the main thread for event loop creation.
pub fn run_window_loop<State>(
  initialize: impl FnOnce(&WindowContext<'_>) -> Result<State, String>,
  mut handle: impl FnMut(
    &mut State,
    &WindowContext<'_>,
    WindowLoopEvent,
  ) -> Result<(), String>,
) -> Result<(), String> {
  let event_loop = LoopBuilder::new().build::<()>()?;
  return event_loop.run_active(
    EventLoopPolicy::Wait,
    |target| initialize(&WindowContext { target }),
    |state, event, target| {
      let notification = match event {
        Event::Resumed => WindowLoopEvent::Resumed,
        Event::Suspended => WindowLoopEvent::Suspended,
        Event::WindowEvent { event, .. } => match event {
          WindowEvent::CloseRequested => WindowLoopEvent::CloseRequested,
          WindowEvent::RedrawRequested => WindowLoopEvent::RedrawRequested,
          WindowEvent::Resized(size) => WindowLoopEvent::Resized {
            width: size.width,
            height: size.height,
          },
          _ => return Ok(()),
        },
        _ => return Ok(()),
      };
      return handle(state, &WindowContext { target }, notification);
    },
  );
}

/// Configuration applied when the active loop creates a window.
pub struct WindowBuilder {
  /// Title shown by the window manager.
  name: String,
  /// Requested width and height in logical pixels.
  dimensions: (u32, u32),
  /// Preferred vertical synchronization when no present mode is specified.
  vsync: bool,
}

impl Default for WindowBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl WindowBuilder {
  /// Begin configuring a window before entering the event loop.
  ///
  /// # Returns
  /// A 480 by 360 logical pixel window named "Window" with vertical sync.
  pub fn new() -> Self {
    return Self {
      name: String::from("Window"),
      dimensions: (480, 360),
      vsync: true,
    };
  }

  /// The name to be displayed in the title bar of the window.
  pub fn with_name(mut self, name: &str) -> Self {
    self.name = name.to_string();
    return self;
  }

  /// Specify the dimensions for the window (Defaults to 480 x 360).
  pub fn with_dimensions(mut self, width: u32, height: u32) -> Self {
    self.dimensions = (width, height);
    return self;
  }

  /// Request vertical sync behavior for the swapchain.
  ///
  /// This value is consumed when building a `RenderContext` if no explicit
  /// present mode is provided to `RenderContextBuilder`.
  ///
  /// Disabling vsync is best‑effort; the final present mode depends on the
  /// platform and adapter surface capabilities.
  pub fn with_vsync(mut self, vsync: bool) -> Self {
    self.vsync = vsync;
    return self;
  }

  /// Create a native window during an active loop callback.
  ///
  /// # Arguments
  /// - `context` - Callback context supplied by [`run_window_loop`].
  ///
  /// # Returns
  /// The owned window with the requested size and presentation preferences.
  ///
  /// # Errors
  /// Reports a window system error with the requested title.
  pub fn build(self, context: &WindowContext<'_>) -> Result<Window, String> {
    let properties = WindowProperties {
      name: self.name,
      dimensions: self.dimensions,
    };
    logging::debug!("Creating window: {}", properties.name);
    let window_handle =
      WindowHandleBuilder::new(properties).build(context.target)?;
    return Ok(Window {
      window_handle,
      vsync: self.vsync,
    });
  }
}

/// Window implementation for rendering applications.
pub struct Window {
  /// Shared native handle and initial display metadata.
  window_handle: WindowHandle,
  /// Vertical sync preference requested at creation.
  vsync: bool,
}

impl Window {
  /// Redraws the window.
  pub fn redraw(&self) {
    self.window_handle.window_handle.request_redraw();
  }

  /// Returns the window handle.
  pub fn window_handle(&self) -> &WindowHandle {
    return &self.window_handle;
  }

  /// Returns the logical dimensions requested at window creation.
  ///
  /// # Returns
  /// The original width and height in logical units. For the current
  /// render size in physical pixels, use [`super::RenderContext::surface_size`].
  pub fn dimensions(&self) -> (u32, u32) {
    return (
      self.window_handle.size.width,
      self.window_handle.size.height,
    );
  }

  /// Reads the drawable client area before the first resize event.
  ///
  /// # Returns
  /// The current width and height in physical pixels, including any
  /// adjustments the window system made to the requested logical size.
  pub(super) fn physical_dimensions(&self) -> (u32, u32) {
    let size = self.window_handle.window_handle.inner_size();
    return (size.width, size.height);
  }

  /// Returns the requested vertical sync preference for presentation.
  pub fn vsync_requested(&self) -> bool {
    return self.vsync;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Ensures `WindowBuilder` initializes with stable, sensible defaults.
  #[test]
  fn window_builder_defaults_are_sensible() {
    let builder = WindowBuilder::new();
    assert_eq!(builder.name, "Window");
    assert_eq!(builder.dimensions, (480, 360));
    assert!(builder.vsync);
  }

  /// Ensures the fluent builder setters update the stored window properties.
  #[test]
  fn window_builder_allows_overriding_properties() {
    let builder = WindowBuilder::new()
      .with_name("Hello")
      .with_dimensions(800, 600)
      .with_vsync(false);

    assert_eq!(builder.name, "Hello");
    assert_eq!(builder.dimensions, (800, 600));
    assert!(!builder.vsync);
  }
}
