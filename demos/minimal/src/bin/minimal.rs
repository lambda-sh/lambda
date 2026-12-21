#![allow(clippy::needless_return)]
//! Minimal application which configures a window & render context before
//! starting the runtime. You can use this as a starting point for your own
//! applications or to verify that your system is configured to run lambda
//! applications correctly.
//!
//! Add `-- --smoke` for the component scenario without capture. Run with
//! `--features lambda-rs/profiling-runtime -- --capture` for a recording.
//! Add `--fail-first-update` to check recovery. Use `--frames 6` to close
//! after six updates or close the window manually to finalize the capture.
//! Add `--runtime-detail` with `lambda-rs/profiling-runtime-detail` to time
//! individual events. Use `--two-components` to compare component identities.

use std::{
  error::Error,
  ffi::OsString,
  num::NonZeroU64,
  time::Duration,
};

use lambda::{
  component::Component,
  events::{
    EventMask,
    RuntimeEvent,
  },
  profiling::{
    self,
    ProfileStream,
    ProfilerBuilder,
  },
  render::{
    command::RenderCommand,
    PresentMode,
    RenderContext,
  },
  runtime::{
    start_runtime,
    Runtime,
  },
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
    EventLoopPolicy,
  },
};

/// A small, deterministic update with no surface submission.
#[derive(Default)]
struct Simulation {
  /// Whether to inject a failure on the first update.
  fail_first: bool,
  /// Wrapping simulation state advanced once per step.
  position: u64,
  /// Whether to register this component as an event listener.
  listener: bool,
}

impl Component<ComponentResult, String> for Simulation {
  fn on_attach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Opt in to the shutdown notification in the two-component scenario.
  fn event_mask(&self) -> EventMask {
    if self.listener {
      return EventMask::RUNTIME;
    }
    return EventMask::NONE;
  }

  fn on_runtime_event(&mut self, event: &RuntimeEvent) -> Result<(), String> {
    if matches!(event, RuntimeEvent::Shutdown) {
      profiling::marker!("minimal.first_listener");
    }
    return Ok(());
  }

  fn on_update(&mut self, _: &Duration) -> Result<ComponentResult, String> {
    if std::mem::take(&mut self.fail_first) {
      profiling::marker!("minimal.update_failed");
      return Err("intentional first update failure".into());
    }
    let _simulation = profiling::scope!("minimal.simulation");
    let steps = 4_u32;
    for _ in 0..steps {
      self.position = std::hint::black_box(self.position.wrapping_add(1));
    }
    profiling::counter!("minimal.steps", steps);
    profiling::marker!("minimal.catch_up");
    return Ok(ComponentResult::Success);
  }

  fn on_render(&mut self, _: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// A second component that listens for shutdown and draws nothing.
#[derive(Default)]
struct Observer;

impl Component<ComponentResult, String> for Observer {
  fn on_attach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn event_mask(&self) -> EventMask {
    return EventMask::RUNTIME;
  }

  fn on_runtime_event(&mut self, event: &RuntimeEvent) -> Result<(), String> {
    if matches!(event, RuntimeEvent::Shutdown) {
      profiling::marker!("minimal.second_listener");
    }
    return Ok(());
  }

  fn on_update(&mut self, _: &Duration) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn on_render(&mut self, _: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// Optional controls for repeatable runs of the minimal application.
#[derive(Default)]
struct Options {
  /// Whether to start a manual recording for this run.
  capture: bool,
  /// Whether to exercise the simulation without requiring a recording.
  smoke: bool,
  /// Whether to request detailed runtime measurements.
  detail: bool,
  /// Whether to install the observer alongside the simulation.
  two_components: bool,
  /// Whether to exercise shutdown after an update failure.
  fail_first: bool,
  /// Optional positive update budget for repeatable runs.
  frames: Option<NonZeroU64>,
}

impl Options {
  /// Validate the update limit before opening a window or starting a session.
  ///
  /// # Arguments
  /// - `arguments` - Demo options following the executable name.
  ///
  /// # Returns
  /// The requested capture settings, simulation options and optional frame
  /// limit.
  ///
  /// # Errors
  /// Rejects a repeated frame limit or a missing, invalid or zero count.
  fn parse(
    mut arguments: impl Iterator<Item = OsString>,
  ) -> Result<Self, &'static str> {
    let mut options = Self::default();
    while let Some(argument) = arguments.next() {
      match argument.to_str() {
        Some("--capture") => options.capture = true,
        Some("--runtime-detail") => {
          options.capture = true;
          options.detail = true;
        }
        Some("--two-components") => options.two_components = true,
        Some("--smoke") => options.smoke = true,
        Some("--fail-first-update") => options.fail_first = true,
        Some("--frames") => {
          if options.frames.is_some() {
            return Err("specify --frames only once");
          }
          let frames = arguments
            .next()
            .and_then(|value| value.to_str()?.parse().ok())
            .ok_or("--frames requires a positive integer")?;
          options.frames = Some(frames);
        }
        _ => {}
      }
    }
    return Ok(options);
  }
}

/// Run the minimal demo with optional capture and a bounded update count.
///
/// # Returns
/// Success after the runtime and any requested recording finish.
///
/// # Errors
/// Reports invalid launch settings, runtime failures or recording errors.
fn main() -> Result<(), Box<dyn Error>> {
  let options = Options::parse(std::env::args_os().skip(1))?;
  let mut builder = ApplicationRuntimeBuilder::new("Minimal Demo application")
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(800, 600)
        .with_name("Minimal window");
    })
    .with_renderer_configured_as(|render_context_builder| {
      return render_context_builder.with_present_mode(PresentMode::Mailbox);
    });

  if let Some(frames) = options.frames {
    builder = builder.with_frame_limit(frames);
  }
  if !options.capture
    && !options.smoke
    && !options.fail_first
    && !options.two_components
  {
    start_runtime(builder.build());
    return Ok(());
  }
  builder = builder
    .with_event_loop_policy(EventLoopPolicy::WaitUntil { target_fps: 60 })
    .with_component(|builder, mut simulation: Simulation| {
      simulation.fail_first = options.fail_first;
      simulation.listener = options.two_components;
      return (builder, simulation);
    });
  if options.two_components {
    builder =
      builder.with_component(|runtime, observer: Observer| (runtime, observer));
  }
  let recording = if options.capture {
    let mut settings = ProfilerBuilder::new();
    if options.detail {
      settings = settings.with_detail(&[ProfileStream::Runtime]);
    }
    let profiler = settings.build()?;
    builder = builder.with_profiler(profiler.clone());
    Some(profiler.start()?)
  } else {
    None
  };
  let result = builder.build().run();
  if let Some(recording) = recording {
    let directory = recording.stop()?.wait()?;
    println!("Saved session {}", directory.display());
  }
  result?;
  return Ok(());
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A finite run does not implicitly opt into the profiling scenario.
  #[test]
  fn frame_limit_is_independent_of_capture() {
    let defaults = Options::parse(std::iter::empty()).unwrap();
    assert!(defaults.frames.is_none());
    let limited =
      Options::parse(["--frames", "1"].into_iter().map(OsString::from))
        .unwrap();
    assert_eq!(limited.frames, NonZeroU64::new(1));
    assert!(!limited.capture && !limited.smoke && !limited.fail_first);
    let capture = Options::parse(
      ["--capture", "--frames", "6", "--fail-first-update"]
        .into_iter()
        .map(OsString::from),
    )
    .unwrap();
    assert_eq!(capture.frames, NonZeroU64::new(6));
    assert!(capture.capture && capture.fail_first);
  }

  /// Selecting detail requests a capture. A second listener alone does not.
  #[test]
  fn runtime_detail_is_explicit() {
    let detail =
      Options::parse(["--runtime-detail"].into_iter().map(OsString::from))
        .unwrap();
    assert!(detail.capture && detail.detail);
    let second =
      Options::parse(["--two-components"].into_iter().map(OsString::from))
        .unwrap();
    assert!(second.two_components && !second.capture && !second.detail);
  }

  /// Invalid frame limits must never silently start an unlimited run.
  #[test]
  fn reject_invalid_frame_limits() {
    for arguments in [
      "--frames",
      "--frames 0",
      "--frames -1",
      "--frames 1.5",
      "--frames --capture",
      "--frames 18446744073709551616",
      "--frames 1 --frames 2",
    ] {
      assert!(
        Options::parse(arguments.split_whitespace().map(OsString::from))
          .is_err(),
        "{arguments}"
      );
    }
  }
}
