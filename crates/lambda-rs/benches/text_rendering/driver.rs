//! Native presentation and the independent measurement clock.

use std::{
  cell::RefCell,
  error::Error,
  num::NonZeroU64,
  process::Command,
  rc::Rc,
  time::{
    Duration,
    Instant,
  },
};

use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  logging::{
    LogLevel,
    Logger,
  },
  profiling::{
    CaptureMode,
    ProfileStream,
    Profiler,
    ProfilerBuilder,
    Recording,
    RecordingLimits,
    SessionContext,
  },
  render::{
    command::RenderCommand,
    render_pass::RenderPassBuilder,
    text::TextBatch,
    viewport::ViewportBuilder,
    RenderContext,
    RenderError,
    ResourceId,
  },
  runtime::Runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use serde_json::json;

use super::{
  report,
  workload::{
    Fixture,
    Timings,
    Workload,
    CASES,
    EXTENT,
  },
};

/// Complete presentation intervals required for a steady baseline.
pub(super) const BASELINE_INTERVALS: usize = 10_000;
/// Presentations discarded before recording a steady baseline.
pub(super) const BASELINE_WARMUP: usize = 256;
/// Cover one complete camera trajectory in a local run.
const LOCAL_INTERVALS: usize = 256;
/// Exercise all counter digits and one pressure cycle before recording.
const LOCAL_WARMUP: usize = 32;
/// Measure both expensive chat widths sixteen times each.
const RESIZE_INTERVALS: usize = 32;
/// Exercise both chat widths five times before local measurement.
const RESIZE_WARMUP: usize = 10;
/// Named GPU pass containing only the selected text workload.
pub(super) const PASS: &str = "text-benchmark";

/// Observed physical display settings for comparison with the calibration run.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Display {
  /// Width and height in physical pixels.
  size: [u32; 2],
  /// Platform-selected surface policy.
  mode: String,
}

impl Display {
  /// Reads the settings used for actual presentations.
  ///
  /// # Arguments
  /// - `context`: Renderer attached to the native window.
  ///
  /// # Returns
  /// Surface extent and resolved presentation mode.
  fn current(context: &RenderContext) -> Self {
    return Self {
      size: context.surface_size().into(),
      mode: format!("{:?}", context.surface_present_mode()),
    };
  }
}

/// Inputs fixed before any measured work.
#[derive(Default)]
struct Settings {
  /// Unique suite case or no case during display calibration.
  workload: Option<Workload>,
  /// Stable name used in recordings.
  name: String,
  /// True when the caller requested a full reference run.
  baseline: bool,
  /// Presentations before recording begins.
  warmup: usize,
  /// Number of completed start-to-start intervals.
  frames: usize,
  /// Combined glyph image budget in MiB.
  pages: u64,
  /// Expected display settings from the calibration process.
  display: Option<Display>,
  /// Hardware profile supplied by the benchmark operator.
  hardware: Option<String>,
  /// Driver version supplied with the hardware profile.
  driver: Option<String>,
  /// Graphics backend supplied with the hardware profile.
  backend: Option<String>,
}

impl Settings {
  /// Parses Cargo's trailing flag and the portable suite options.
  ///
  /// # Arguments
  /// - `arguments`: Command-line arguments after the executable path.
  ///
  /// # Returns
  /// The requested suite or a single isolated workload.
  ///
  /// # Errors
  /// Rejects unknown options, absent arguments, unsupported limits and
  /// attempts to override the fixed baseline measurement boundaries.
  fn parse(arguments: &[String]) -> Result<Self, Box<dyn Error>> {
    let mut options = Self {
      pages: 16,
      ..Self::default()
    };
    let mut frames = None;
    let mut warmup = None;
    let mut check_allocations = false;
    let mut arguments = arguments.iter().map(String::as_str);
    while let Some(key) = arguments.next() {
      if key == "--baseline" {
        options.baseline = true;
        continue;
      }
      if key == "--check-allocations" {
        check_allocations = true;
        continue;
      }
      if key == "--bench" {
        continue;
      }
      let value = arguments
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("missing value for {key}"))?;
      match key {
        "--workload" => {
          options.workload = Some(
            CASES
              .iter()
              .find(|(name, _)| *name == value)
              .ok_or_else(|| format!("unknown workload {value}"))?
              .1,
          );
          options.name = value.into();
        }
        "--frames" => frames = Some(value.parse()?),
        "--warmup" => warmup = Some(value.parse()?),
        "--pages" => options.pages = value.parse()?,
        "--hardware" => options.hardware = Some(value.into()),
        "--driver" => options.driver = Some(value.into()),
        "--backend" => options.backend = Some(value.into()),
        "--display" => {
          let width = value.parse()?;
          let height =
            arguments.next().ok_or("missing display height")?.parse()?;
          let mode = arguments.next().ok_or("missing display mode")?;
          options.display = Some(Display {
            size: [width, height],
            mode: mode.into(),
          });
        }
        _ => return Err(format!("unknown argument {key}").into()),
      }
    }

    if options.baseline && (frames.is_some() || warmup.is_some()) {
      return Err("use --baseline without --frames or --warmup".into());
    }
    let (discarded, measured) = if options.baseline {
      (BASELINE_WARMUP, BASELINE_INTERVALS)
    } else if options.workload == Some(Workload::Resize) {
      (RESIZE_WARMUP, RESIZE_INTERVALS)
    } else {
      (LOCAL_WARMUP, LOCAL_INTERVALS)
    };
    options.frames = frames.unwrap_or(measured);
    options.warmup = warmup.unwrap_or(discarded);

    if !(1..=BASELINE_INTERVALS).contains(&options.frames)
      || !(10..=BASELINE_WARMUP).contains(&options.warmup)
      || !matches!(options.pages, 8 | 16 | 32)
    {
      return Err(
        "use 1..10000 intervals, 10..256 warmup frames and 8, 16 or 32 pages"
          .into(),
      );
    }
    if check_allocations {
      if !cfg!(all(
        feature = "profiling-render",
        feature = "profiling-allocation-scopes"
      )) || options
        .workload
        .is_some_and(|case| case != Workload::Redraw)
      {
        return Err(
          "use redraw with profiling-render,profiling-allocation-scopes".into(),
        );
      }
      options.workload = Some(Workload::Redraw);
      options.name = "redraw".into();
    }
    if options.workload == Some(Workload::Subtitle) {
      options.frames = 1;
      options.warmup = 0;
    }
    if options.workload == Some(Workload::Pressure) {
      options.pages = 2;
    }
    return Ok(options);
  }
}

/// State shared with the driver so callback errors survive runtime shutdown.
#[derive(Default)]
struct Results {
  /// First failure, retained across restoration and later frames.
  failure: Option<String>,
  /// Number of successful presentation calls.
  presented: usize,
  /// Time from one measured update to the next in nanoseconds.
  intervals: Vec<u128>,
  /// Independent work measurements in corresponding frame order.
  timings: Vec<Timings>,
  /// Display observed by the setup process.
  display: Option<Display>,
  /// Manual recorder retained until the runtime releases the device.
  recording: Option<Recording>,
}

impl Results {
  /// Validates coverage including the presentation at the closing boundary.
  ///
  /// # Arguments
  /// - `settings`: Fixed frame counts for this case.
  ///
  /// # Returns
  /// Success for continuous, visible presentation with complete samples.
  ///
  /// # Errors
  /// Returns the first failure or a diagnostic for interrupted runs.
  fn validate(&self, settings: &Settings) -> Result<(), String> {
    if let Some(error) = &self.failure {
      return Err(error.clone());
    }
    if self.presented != settings.frames + settings.warmup + 1
      || self.intervals.len() != settings.frames
      || self.timings.len() != settings.frames
    {
      return Err(format!(
        "incomplete run after {} presentations",
        self.presented
      ));
    }
    return Ok(());
  }
}

/// Native driver. The control and timing builds use the same component.
#[derive(Default)]
struct Scene {
  /// Chosen workload or a one-frame calibration.
  settings: Rc<Settings>,
  /// Results retained after detachment.
  results: Rc<RefCell<Results>>,
  /// Manual session owner for instrumented builds.
  profiler: Option<Profiler>,
  /// Attached text-only pass.
  pass: ResourceId,
  /// Steady fixture created outside recording or cold input on first use.
  fixture: Option<Fixture>,
  /// Last batch replayed at the closing boundary.
  last: Option<TextBatch>,
  /// Independent start time for the current update.
  start: Option<Instant>,
  /// Time between updates, including queue and presentation waits.
  interval: Duration,
  /// Resolved surface mode cached outside the measured loop.
  presentation: lambda::render::targets::surface::PresentMode,
}

impl Scene {
  /// Records the first invalid condition even if the window later recovers.
  ///
  /// # Arguments
  /// - `reason`: Display or submission diagnostic.
  fn reject(&self, reason: impl Into<String>) {
    self
      .results
      .borrow_mut()
      .failure
      .get_or_insert_with(|| reason.into());
  }

  /// Begins a manual recording just before the first measured update.
  ///
  /// # Returns
  /// Success after starting the session or skipping a control recording.
  ///
  /// # Errors
  /// Reports recorder configuration and initialization failures.
  fn record(&self) -> Result<(), String> {
    if let Some(profiler) = &self.profiler {
      let recording = profiler.start().map_err(|error| error.to_string())?;
      self.results.borrow_mut().recording = Some(recording);
    }
    return Ok(());
  }

  /// Submits one real surface list and observes its presentation result.
  ///
  /// # Arguments
  /// - `context`: Renderer used for every frame of this case.
  ///
  /// # Returns
  /// Success after one complete presentation and any warmup transition.
  ///
  /// # Errors
  /// Rejects interruptions, invalid text, wrong rejection causes and
  /// missing presentations.
  fn present(&mut self, context: &mut RenderContext) -> Result<(), String> {
    let start = self.start.take().ok_or("missing update")?;
    let Some(workload) = self.settings.workload else {
      self.results.borrow_mut().display = Some(Display::current(context));
      return Ok(());
    };
    if Some(context.surface_size().into())
      != self.settings.display.as_ref().map(|view| view.size)
      || self.presentation != context.surface_present_mode()
    {
      return Err("surface extent or mode changed during run".into());
    }
    let count = self.results.borrow().presented;
    let warmup = count < self.settings.warmup;
    let frame = if warmup {
      count
    } else {
      count - self.settings.warmup
    };
    let closing = !warmup && frame == self.settings.frames;
    let mut timing = Timings::default();
    if self.fixture.is_none() {
      self.fixture = Some(Fixture::new(workload, &mut timing)?);
    }
    let fixture = self.fixture.as_mut().ok_or("missing workload")?;
    let pass = self.pass;
    let commands = |batch| {
      vec![
        RenderCommand::BeginRenderPass {
          render_pass: pass,
          viewport: ViewportBuilder::new().build(EXTENT[0], EXTENT[1]),
        },
        RenderCommand::DrawText { batch },
        RenderCommand::EndRenderPass,
      ]
    };
    let batch = if closing {
      self.last.take().ok_or("missing last measured batch")?
    } else {
      if let Some(oversized) = fixture.oversized(frame) {
        let before = Instant::now();
        let result = context.try_render(commands(oversized));
        timing.rejection = Some(before.elapsed().as_nanos());
        if !matches!(
          &result,
          Err(RenderError::Configuration(cause))
            if cause.contains("no fit across 2 available text pages")
        ) {
          return Err(format!(
            "expected two-page capacity failure, got {result:?}"
          ));
        }
      }
      let batch = fixture.batch(frame, warmup, &mut timing)?;
      self.last = Some(batch.clone());
      batch
    };
    let retry = timing.rejection.map(|_| Instant::now());
    let result = context.try_render(commands(batch));
    timing.retry = retry.map(|before| before.elapsed().as_nanos());
    timing.active = start.elapsed().as_nanos();
    if !matches!(result, Ok(true)) {
      return Err(format!("frame {count} did not present: {result:?}"));
    }
    {
      let mut results = self.results.borrow_mut();
      results.presented += 1;
      if !warmup && frame > 0 {
        results.intervals.push(self.interval.as_nanos());
      }
      if !warmup && !closing {
        results.timings.push(timing);
      }
    }
    if warmup && count + 1 == self.settings.warmup {
      self.record()?;
    }
    return Ok(());
  }
}

impl Component<ComponentResult, String> for Scene {
  /// Initializes the named pass and prepares any steady fixture.
  ///
  /// # Arguments
  /// - `context`: Native surface renderer.
  ///
  /// # Returns
  /// Success when the renderer and input are ready.
  ///
  /// # Errors
  /// Reports an incompatible display, invalid fixture or recorder failure.
  fn on_attach(
    &mut self,
    context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    if let Some(workload) = self.settings.workload {
      let display = Display::current(context);
      if self.settings.display.as_ref() != Some(&display)
        || display.size[0] < EXTENT[0]
        || display.size[1] < EXTENT[1]
      {
        return Err(format!("incompatible display {display:?}"));
      }
      self.presentation = context.surface_present_mode();
      let pass = RenderPassBuilder::new()
        .with_label(PASS)
        .with_clear_color([0.0, 0.0, 0.0, 1.0])
        .build(
          context.gpu(),
          context.surface_format(),
          context.depth_format(),
        );
      self.pass = context.attach_render_pass(pass);
      if self.settings.warmup == 0 {
        self.record()?;
      } else {
        self.fixture = Some(Fixture::new(workload, &mut Timings::default())?);
      }
    }
    return Ok(ComponentResult::Success);
  }

  /// Leaves session finalization to the caller after runtime shutdown.
  ///
  /// # Arguments
  /// - `_context`: Renderer releasing its attached pass.
  ///
  /// # Returns
  /// Successful detachment.
  ///
  /// # Errors
  /// The component has no fallible teardown.
  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Enables visibility and resize checks in every configuration.
  ///
  /// # Returns
  /// The window notification mask.
  fn event_mask(&self) -> EventMask {
    return EventMask::WINDOW;
  }

  /// Invalidates the entire run on a hidden window.
  ///
  /// # Arguments
  /// - `occluded`: True while the window system reports occlusion.
  ///
  /// # Returns
  /// Success after retaining the first reason for rejection.
  ///
  /// # Errors
  /// This listener cannot fail.
  fn on_window_occlusion_changed(
    &mut self,
    occluded: bool,
  ) -> Result<(), String> {
    if occluded {
      self.reject("window occluded");
    }
    return Ok(());
  }

  /// Rejects changed dimensions even if restored before the next update.
  ///
  /// # Arguments
  /// - `event`: Native window notification.
  ///
  /// # Returns
  /// Success after recording any interruption.
  ///
  /// # Errors
  /// This listener cannot fail.
  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    if let (Some(display), WindowEvent::Resize { width, height }) =
      (&self.settings.display, event)
    {
      if display.size != [*width, *height] {
        self.reject("window resized");
      }
    }
    return Ok(());
  }

  /// Takes an independent clock reading at each update.
  ///
  /// # Arguments
  /// - `elapsed`: Runtime interval since the preceding update.
  ///
  /// # Returns
  /// Success when a matching render can follow this update.
  ///
  /// # Errors
  /// Rejects an update that skipped rendering or follows invalid input.
  fn on_update(
    &mut self,
    elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    if self.start.replace(Instant::now()).is_some() {
      self.reject("update without rendering");
    }
    self.interval = *elapsed;
    if let Some(error) = &self.results.borrow().failure {
      return Err(error.clone());
    }
    return Ok(ComponentResult::Success);
  }

  /// Submits once here to observe success even without profiler counters.
  ///
  /// # Arguments
  /// - `context`: Surface used for this run.
  ///
  /// # Returns
  /// An empty list so the runtime does not submit the scene twice.
  fn on_render(&mut self, context: &mut RenderContext) -> Vec<RenderCommand> {
    if self.results.borrow().failure.is_none() {
      if let Err(error) = self.present(context) {
        self.reject(error);
      }
    }
    return Vec::new();
  }
}

/// Reads a local tool version before starting any measured work.
///
/// # Arguments
/// - `program`: Diagnostic tool name.
/// - `arguments`: Fixed arguments for that command.
///
/// # Returns
/// Trimmed standard output or `None` if the tool failed.
fn identify(program: &str, arguments: &[&str]) -> Option<String> {
  let output = Command::new(program).args(arguments).output().ok()?;
  return output
    .status
    .success()
    .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned());
}

/// Runs a calibration or one fresh workload process.
///
/// # Arguments
/// - `arguments`: Arguments following the executable name.
///
/// # Returns
/// Success after all requested reports are printed.
///
/// # Errors
/// Reports invalid settings, unavailable displays, recording failures
/// or workload validation errors.
///
/// # Panics
/// Native event loop creation requires the application's main thread.
pub(super) fn run(mut arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
  arguments.retain(|value| value != "--bench");
  if let [key, path] = arguments.as_slice() {
    if key == "--compare" {
      return super::comparison::check(std::path::Path::new(path));
    }
  }
  let mut options = Settings::parse(&arguments)?;
  Logger::global().set_level(LogLevel::ERROR);
  let calibration = options.display.is_none();
  let selected = options.workload;
  if calibration {
    options.workload = None;
  }
  let revision = identify("git", &["rev-parse", "HEAD"]);
  let compiler = identify("rustc", &["-Vv"]);
  #[cfg(feature = "profiling-allocation-scopes")]
  let control = if calibration {
    None
  } else {
    Some(super::allocation::control()?)
  };
  let mut session = None;
  if let Some(display) = &options.display {
    if cfg!(feature = "profiling-render") {
      let mut streams = vec![ProfileStream::Render];
      if cfg!(feature = "profiling-allocation-scopes") {
        streams.push(ProfileStream::AllocationScopes);
      }
      if cfg!(feature = "profiling-runtime") {
        streams.push(ProfileStream::Runtime);
      }
      if cfg!(feature = "profiling-gpu") {
        streams.push(ProfileStream::Gpu);
      }
      let profiler = ProfilerBuilder::new()
        .with_mode(CaptureMode::Manual)
        .with_streams(&streams)
        .with_limits(RecordingLimits {
          threads: 16,
          capacity: 4096,
          max_events: 128 * (options.frames + 1) + 2048,
        })
        .with_session_context(SessionContext {
          build: revision.clone(),
          workload: Some(format!("text-{}-{}MiB", options.name, options.pages)),
          hardware: options.hardware.clone(),
          resolution: Some(display.size),
          presentation: Some(display.mode.clone()),
        })
        .build()?;
      session = Some(profiler);
    } else if cfg!(feature = "profiling-core") {
      return Err("use profiling-render or compile out profiling".into());
    }
  }
  let updates = if calibration {
    1
  } else {
    options.warmup + options.frames + 1
  };
  let settings = Rc::new(options);
  let results = Rc::new(RefCell::new(Results {
    timings: Vec::with_capacity(settings.frames),
    intervals: Vec::with_capacity(settings.frames),
    ..Results::default()
  }));
  let mut builder = ApplicationRuntimeBuilder::new("Lambda text benchmark")
    .with_frame_limit(NonZeroU64::new(updates as u64).ok_or("empty benchmark")?)
    .with_window_configured_as(|window| {
      window
        .with_dimensions(EXTENT[0], EXTENT[1])
        .with_name("Lambda text benchmark")
    })
    .with_renderer_configured_as(|renderer| {
      renderer
        .with_vsync(false)
        .with_text_limits(settings.pages * 1024 * 1024, 65_536)
    });
  if let Some(profiler) = &session {
    builder = builder.with_profiler(profiler.clone());
  }
  let result = builder
    .with_component(|runtime, mut scene: Scene| {
      scene.profiler = session;
      scene.results = results.clone();
      scene.settings = settings.clone();
      return (runtime, scene);
    })
    .build()
    .run();
  let mut results = results.borrow_mut();
  let directory = results
    .recording
    .take()
    .map(|recording| recording.stop().and_then(|completion| completion.wait()))
    .transpose()?;
  result?;
  if calibration {
    let display = results.display.as_ref().ok_or("no display observed")?;
    for (name, workload) in CASES {
      if selected.is_some_and(|requested| requested != workload) {
        continue;
      }
      let status = Command::new(std::env::current_exe()?)
        .args(&arguments)
        .args([
          "--display",
          &display.size[0].to_string(),
          &display.size[1].to_string(),
          &display.mode,
          "--workload",
          name,
        ])
        .status()?;
      if !status.success() {
        return Err(format!("{name} failed").into());
      }
    }
    return Ok(());
  }
  results.validate(&settings)?;
  let workload = settings.workload.ok_or("missing workload")?;
  let mut output = report::samples(
    workload,
    &results.timings,
    &results.intervals,
    directory.as_deref(),
    settings.pages,
    settings.warmup,
  )?;
  output["distributions_ns"] = super::comparison::distributions(
    output["samples"]
      .as_array()
      .ok_or("missing measured frames")?,
  );
  use lambda_platform::text::analysis::{
    DIRECTION_VERSION,
    GRAPHEME_VERSION,
    SEGMENTATION_DATA_VERSION,
  };
  let display = settings.display.as_ref().ok_or("no resolution")?;
  output["purpose"] = json!(if settings.baseline {
    "baseline"
  } else {
    "local"
  });
  #[cfg(feature = "profiling-allocation-scopes")]
  {
    output["allocations"] = super::allocation::measure(
      directory.as_deref().ok_or("allocation session missing")?,
      control.as_deref().ok_or("allocation control missing")?,
      workload,
      &results.timings,
    )?;
  }
  output["metadata"] = json!({
    "workload": settings.name,
    "revision": revision,
    "compiler": compiler,
    "hardware": settings.hardware,
    "driver": settings.driver,
    "backend": settings.backend,
    "os": std::env::consts::OS,
    "architecture": std::env::consts::ARCH,
    "warmup": settings.warmup,
    "frames": settings.frames,
    "pages": settings.pages,
    "viewport": EXTENT,
    "resolution": display.size,
    "presentation": display.mode,
    "visible": workload.visible(),
    "technique": match workload {
      Workload::Bitmap | Workload::Prewarmed => "bitmap",
      _ => "auto",
    },
    "scale": match workload {
      Workload::Bitmap | Workload::Prewarmed => "1,1,2,1",
      Workload::Camera => "0.5..4 over 256 frames",
      _ => "1",
    },
    "max_instances": 65_536,
    "inputs": "lambda-text-v1",
    "font_hashes": include_str!(font_fixture_path!("SHA256SUMS")),
    "graphemes": GRAPHEME_VERSION,
    "direction": DIRECTION_VERSION,
    "segmentation": SEGMENTATION_DATA_VERSION,
    "probes": {
      "runtime": cfg!(feature = "profiling-runtime"),
      "render": cfg!(feature = "profiling-render"),
      "gpu": cfg!(feature = "profiling-gpu"),
      "allocations": cfg!(feature = "profiling-allocation-scopes"),
    },
    "session": directory.map(|path| path.canonicalize()).transpose()?,
  });
  println!("{output}");
  return Ok(());
}

/// A successful presentation after occlusion cannot repair the missing sample.
///
/// # Panics
/// Panics on a lost subscription or accepted hidden or resized window.
#[test]
fn window_notifications_invalidate_both_capture_modes() {
  for hidden in [true, false] {
    let mut scene = Scene {
      settings: Rc::new(Settings {
        display: Some(Display {
          size: EXTENT,
          mode: "Fifo".into(),
        }),
        ..Default::default()
      }),
      ..Default::default()
    };
    assert!(scene.event_mask().contains(EventMask::WINDOW));
    if hidden {
      scene.on_window_occlusion_changed(true).unwrap();
      scene.on_window_occlusion_changed(false).unwrap();
    } else {
      for width in [1, EXTENT[0]] {
        scene
          .on_window_event(&WindowEvent::Resize {
            width,
            height: EXTENT[1],
          })
          .unwrap();
      }
    }
    let reason = scene.on_update(&Duration::ZERO).unwrap_err();
    assert!(reason.contains(if hidden { "occluded" } else { "resized" }));
  }
}

/// A closing presentation is mandatory even with a complete work array.
///
/// # Panics
/// Panics when the driver accepts a missing boundary or drops a valid run.
#[test]
fn missing_presentations_and_intervals_cannot_shorten_a_run() {
  let settings = Settings {
    warmup: 10,
    frames: 1,
    ..Default::default()
  };
  let mut results = Results {
    presented: 11,
    timings: vec![Timings::default()],
    ..Default::default()
  };
  assert!(results.validate(&settings).is_err());
  results.presented += 1;
  assert!(results.validate(&settings).is_err());
  results.intervals.push(65);
  assert!(results.validate(&settings).is_ok());
  results.failure = Some("surface lost".into());
  assert!(results.validate(&settings).is_err());
}

/// Checks the local cycle lengths, cold setup and invalid limits.
///
/// # Panics
/// Panics when setup accepts invalid options or changes measured boundaries.
#[test]
fn cold_and_steady_inputs_have_distinct_measurement_boundaries() {
  let steady = Settings::parse(&["--bench".into()]).unwrap();
  assert_eq!((steady.warmup, steady.frames, steady.pages), (32, 256, 16));
  assert!(!steady.baseline);
  let resize =
    Settings::parse(&["--workload".into(), "resize".into()]).unwrap();
  assert_eq!((resize.warmup, resize.frames), (10, 32));
  let cold =
    Settings::parse(&["--workload".into(), "subtitle".into()]).unwrap();
  assert_eq!((cold.warmup, cold.frames), (0, 1));
  let pressure =
    Settings::parse(&["--workload".into(), "pressure".into()]).unwrap();
  assert_eq!(pressure.pages, 2);
  for (key, value) in [
    ("--frames", "0"),
    ("--warmup", "1"),
    ("--pages", "0"),
    ("--workload", "absent"),
  ] {
    assert!(Settings::parse(&[key.into(), value.into()]).is_err());
  }
}

/// Keeps references reproducible for both single and multi-case launches.
///
/// # Panics
/// Fails if a local override changes a reference or a child loses its mode.
#[test]
fn reference_lengths_are_fixed_regardless_of_option_order() {
  for (name, _) in CASES {
    let settings = Settings::parse(&[
      "--baseline".into(),
      "--display".into(),
      "2160".into(),
      "1520".into(),
      "Immediate".into(),
      "--workload".into(),
      name.into(),
    ])
    .unwrap();
    assert!(settings.baseline);
    let expected = if name == "subtitle" {
      (0, 1)
    } else {
      (256, 10_000)
    };
    assert_eq!((settings.warmup, settings.frames), expected, "{name}");
  }

  for flag in ["--frames", "--warmup"] {
    let options = [flag.into(), "32".into(), "--baseline".into()];
    assert!(Settings::parse(&options).is_err());
  }

  let local = Settings::parse(&[
    "--frames".into(),
    "4".into(),
    "--workload".into(),
    "resize".into(),
    "--warmup".into(),
    "12".into(),
  ])
  .unwrap();
  assert_eq!((local.warmup, local.frames), (12, 4));
}
