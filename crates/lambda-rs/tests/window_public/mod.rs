//! Application configuration must work before a native event loop starts.

use lambda::{
  render::PresentMode,
  runtimes::{
    ApplicationRuntimeBuilder,
    EventLoopPolicy,
  },
};

/// Verify that configuration runs eagerly without a display or GPU.
///
/// # Panics
/// Fails if either configuration callback is skipped, reordered, or invoked
/// more than once.
#[test]
fn configure_before_entering_the_event_loop() {
  let mut callbacks = Vec::new();
  let _runtime = ApplicationRuntimeBuilder::new("configuration")
    .with_event_loop_policy(EventLoopPolicy::Wait)
    .with_window_configured_as(|window| {
      callbacks.push("window");
      return window.with_dimensions(800, 600).with_vsync(false);
    })
    .with_renderer_configured_as(|renderer| {
      callbacks.push("renderer");
      return renderer.with_present_mode(PresentMode::Mailbox);
    })
    .build();

  assert_eq!(callbacks, ["window", "renderer"]);
}
