//! Exercise component profiling in a windowed application.
//!
//! Use `--smoke --frames 6` for six updates without recording. Build with
//! `--features lambda-rs/profiling-runtime` and run with `--capture` to
//! save a session for the independent `verify_component_trace` example.

#![allow(clippy::needless_return)]

#[path = "profiler/components.rs"]
mod components;
#[path = "profiler/options.rs"]
mod options;

use std::error::Error;

use components::{
  Observer,
  Simulation,
};
use lambda::{
  profiling::{
    ProfileStream,
    ProfilerBuilder,
  },
  render::PresentMode,
  runtime::Runtime,
  runtimes::{
    ApplicationRuntimeBuilder,
    EventLoopPolicy,
  },
};
use options::Options;

/// Run the profiler demo with optional capture and a bounded update count.
///
/// # Returns
/// Success after the runtime and any requested recording finish.
///
/// # Errors
/// Reports invalid launch settings, runtime failures or recording errors.
fn main() -> Result<(), Box<dyn Error>> {
  let options = Options::parse(std::env::args_os().skip(1))?;
  let mut builder = ApplicationRuntimeBuilder::new("Lambda Profiler Demo")
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(800, 600)
        .with_name("Profiler verification");
    })
    .with_renderer_configured_as(|render_context_builder| {
      return render_context_builder.with_present_mode(PresentMode::Mailbox);
    });

  if let Some(frames) = options.frames {
    builder = builder.with_frame_limit(frames);
  }

  if !options.capture
    && !options.smoke
    && !options.fail_attach
    && !options.fail_first
    && !options.two_components
  {
    builder.build().run()?;
    return Ok(());
  }

  builder = builder
    .with_event_loop_policy(EventLoopPolicy::WaitUntil { target_fps: 60 })
    .with_component(|builder, mut simulation: Simulation| {
      simulation.fail_attach = options.fail_attach;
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
