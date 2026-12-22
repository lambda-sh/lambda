//! Reproduce an 80 ms stall with a named GPU pass and application probes.
//!
//! Set `LAMBDA_PROFILE=automatic` and run the example.
//!
//! ```sh
//! cargo run -p lambda-rs --release --example profile_hitch \
//!   --features profiling
//! ```
//!
//! Repeat with `LAMBDA_PROFILE=continuous`
//! to retain all frames. With no launch setting the same game runs without
//! recording, even when built without profiler support.

#![allow(clippy::needless_return)]

use std::{
  error::Error,
  num::NonZeroU64,
  time::Duration,
};

use lambda::{
  component::Component,
  profiling::{
    self,
    ProfilerBuilder,
    SessionContext,
  },
  render::{
    command::RenderCommand,
    render_pass::RenderPassBuilder,
    viewport::ViewportBuilder,
    RenderContext,
    ResourceId,
  },
  runtime::Runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
    EventLoopPolicy,
  },
};

/// Leave room for five seconds of history and a two-second tail even
/// when the event loop wakes 120 times per second. Check the saved bounds
/// because the requested cadence is best effort.
const HITCH_UPDATE: u64 = 721;
/// Total number of updates before the runtime shuts down.
const UPDATES: u64 = 1_080;

/// Draw a background and simulate loading an asset once per run.
#[derive(Default)]
struct Game {
  /// Update counter used to schedule the scripted hitch.
  update: u64,
  /// Render pass registered with the context during attachment.
  pass: Option<ResourceId>,
}

impl Component<ComponentResult, String> for Game {
  fn on_attach(
    &mut self,
    renderer: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    let pass = RenderPassBuilder::new()
      .with_label("game.background")
      .with_clear_color([0.03, 0.18, 0.32, 1.0])
      .build(
        renderer.gpu(),
        renderer.surface_format(),
        renderer.depth_format(),
      );
    self.pass = Some(renderer.attach_render_pass(pass));
    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    self.pass = None;
    return Ok(ComponentResult::Success);
  }

  /// Model a blocking asset load inside an otherwise short update.
  fn on_update(&mut self, _: &Duration) -> Result<ComponentResult, String> {
    let _update = profiling::scope!("game.update");
    self.update += 1;
    profiling::counter!("game.progress", self.update);
    if self.update == HITCH_UPDATE {
      let _load = profiling::scope!("game.load");
      profiling::marker!("game.hitch");
      std::thread::sleep(Duration::from_millis(80));
    }
    return Ok(ComponentResult::Success);
  }

  /// Submit one clear pass so the CPU stall and device work can be compared.
  fn on_render(&mut self, _: &mut RenderContext) -> Vec<RenderCommand> {
    let Some(render_pass) = self.pass else {
      return Vec::new();
    };
    return vec![
      RenderCommand::BeginRenderPass {
        render_pass,
        viewport: ViewportBuilder::new().build(640, 360),
      },
      RenderCommand::EndRenderPass,
    ];
  }
}

/// Attach the profiler before device creation. The runtime owns the session.
///
/// # Returns
/// Success after the application runtime finishes.
///
/// # Errors
/// Reports invalid profiler configuration or failure of the demo runtime.
fn main() -> Result<(), Box<dyn Error>> {
  let mut builder = ApplicationRuntimeBuilder::new("Profiling a hitch")
    .with_event_loop_policy(EventLoopPolicy::WaitUntil { target_fps: 60 })
    .with_frame_limit(NonZeroU64::new(UPDATES).ok_or("empty workload")?)
    .with_window_configured_as(|window| window.with_dimensions(640, 360))
    .with_component(|builder, game: Game| (builder, game));

  if std::env::var_os("LAMBDA_PROFILE").is_some() {
    let profiler = ProfilerBuilder::from_env()
      .with_session_context(SessionContext {
        workload: Some("game.load".into()),
        ..SessionContext::default()
      })
      .build()?;
    builder = builder.with_profiler(profiler);
  }
  builder.build().run()?;
  return Ok(());
}

/// Reproduce the hitch without opening a window. Verify that the caller
/// records the delay once and that saved statistics match the live result.
#[cfg(feature = "profiling-core")]
#[test]
fn recording_contains_one_load_across_three_updates() {
  use profiling::{
    ProfileStream,
    SessionReader,
    SnapshotWindow,
  };

  let root = std::env::temp_dir()
    .join(format!("lambda-hitch-example-{}", std::process::id()));
  std::fs::create_dir(&root).unwrap();
  let profiler = ProfilerBuilder::new()
    .with_streams(&[ProfileStream::Application])
    .with_output_directory(&root)
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  let mut game = Game {
    update: HITCH_UPDATE - 2,
    ..Game::default()
  };
  for _ in 0..3 {
    game.on_update(&Duration::ZERO).unwrap();
  }
  let directory = recording.stop().unwrap().wait().unwrap();
  let live = profiler.snapshot().unwrap();
  let saved = SessionReader::open(directory).unwrap().snapshot();
  let window = SnapshotWindow::Cumulative;
  assert_eq!(live.session_id(), saved.session_id());
  assert_eq!(live.interval_ns(window), saved.interval_ns(window));
  assert_eq!(
    live.scope("game.load", window),
    saved.scope("game.load", window)
  );
  let load = saved.scope("game.load", window).unwrap();
  assert_eq!(load.count, 1);
  assert!(load.inclusive_ns >= 80_000_000);
  let updates = saved.scope("game.update", window).unwrap();
  assert_eq!(updates.count, 3);
  assert_eq!(
    updates.self_ns,
    Some(updates.inclusive_ns - load.inclusive_ns)
  );
  assert_eq!(saved.counter("game.progress", window).unwrap().samples, 3);
  assert_eq!(saved.dropped(ProfileStream::Application), 0);
  std::fs::remove_dir_all(root).unwrap();
}
