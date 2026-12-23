#![allow(clippy::needless_return)]
//! Create a window on first resume and exit after the first redraw.

use lambda::render::window::{
  run_window_loop,
  WindowBuilder,
  WindowLoopEvent,
};

/// Exercise direct window creation without a platform dependency.
///
/// # Returns
/// Success once a redraw or a close request ends the event loop.
///
/// # Errors
/// Reports startup failures and lost configuration values.
fn main() -> Result<(), String> {
  return run_window_loop(
    |context| {
      return WindowBuilder::new()
        .with_name("Direct window")
        .with_dimensions(640, 480)
        .with_vsync(false)
        .build(context);
    },
    |window, context, event| {
      match event {
        WindowLoopEvent::Resumed => {
          if window.dimensions() != (640, 480) || window.vsync_requested() {
            return Err("Window configuration changed during startup".into());
          }
          window.redraw();
        }
        WindowLoopEvent::RedrawRequested | WindowLoopEvent::CloseRequested => {
          context.exit();
        }
        _ => {}
      }
      return Ok(());
    },
  );
}
