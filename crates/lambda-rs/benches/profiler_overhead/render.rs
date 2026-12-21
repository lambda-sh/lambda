//! Fixed surface workloads. The runtime's independent start-to-start clock
//! includes submission, presentation and any queue back pressure.

use std::{
  cell::RefCell,
  error::Error,
  num::NonZeroU64,
  rc::Rc,
  time::{
    Duration,
    Instant,
  },
};

use lambda::{
  component::Component,
  logging::{
    LogLevel,
    Logger,
  },
  profiling::{
    CaptureMode,
    ProfileStream,
    ProfilerBuilder,
  },
  render::{
    command::{
      RenderCommand,
      RenderDestination,
    },
    pipeline::{
      CullingMode,
      RenderPipelineBuilder,
    },
    render_pass::RenderPassBuilder,
    shader::{
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    targets::{
      offscreen::OffscreenTargetBuilder,
      surface::PresentMode,
    },
    viewport::ViewportBuilder,
    RenderContext,
    RenderError,
  },
  runtime::Runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use serde_json::{
  json,
  Value,
};

use super::WARMUP_FRAMES;

/// A grid of triangles drawn without vertex uploads. The two-pass scene
/// instead draws one triangle per destination with the same shader.
const VERTEX: &str = r#"
#version 450
vec2 positions[3];
void main() {
  positions[0] = vec2(0.0, -0.08);
  positions[1] = vec2(-0.08, 0.08);
  positions[2] = vec2(0.08, 0.08);
  vec2 cell = vec2(float(gl_InstanceIndex % 10), float(gl_InstanceIndex / 10));
  gl_Position = vec4(
    positions[gl_VertexIndex] + cell * 0.2 - vec2(0.9), 0.0, 1.0
  );
}
"#;

/// Render a fixed command list while collecting independent frame samples.
#[derive(Default)]
struct Scene {
  /// Whether a texture pass precedes the surface pass.
  offscreen: bool,
  /// Command template built once for the selected scene.
  commands: Vec<RenderCommand>,
  /// Most recent interval between update starts.
  last_interval: Duration,
  /// Clock reading at update entry, consumed when measuring frame work.
  start: Option<Instant>,
  /// Shared results retained by the benchmark after the runtime exits.
  samples: Rc<RefCell<Samples>>,
}

/// Require a full, uninterrupted warmup and one presentation per update.
/// The same guard runs in the compiled-out control and every recording.
#[derive(Default)]
struct Samples {
  /// Successful presentations, including warmup and the closing frame.
  presented: usize,
  /// Measured start-to-start durations in nanoseconds, excluding warmup.
  intervals: Vec<u128>,
  /// Work durations matched to the same intervals as the pacing samples.
  work: Vec<Duration>,
  /// Work awaiting the next update so its full interval can be measured.
  previous_work: Duration,
  /// Physical width and height used to build the command template.
  viewport: (u32, u32),
  /// First presented size and mode, used to detect display changes.
  display: Option<((u32, u32), PresentMode)>,
  /// First failure that invalidates this run's timing distribution.
  failure: Option<String>,
}

impl Samples {
  /// Window creation may deliver the physical size between attachment and
  /// the first presentation. Keep both the viewport and the displayed size.
  ///
  /// # Arguments
  /// - `size` - Physical dimensions of the surface in pixels.
  /// - `mode` - Presentation mode observed on the active surface.
  fn observe_display(&mut self, size: (u32, u32), mode: PresentMode) {
    let first = self.display.get_or_insert((size, mode));
    if *first != (size, mode) {
      self.failure = Some(format!(
        "display changed from {first:?} to {size:?} {mode:?}"
      ));
    }
  }

  /// Never replace a missed presentation with a later, faster sample.
  ///
  /// # Arguments
  /// - `outcome` - Render outcome indicating presentation, a skipped surface or
  ///   an error.
  /// - `interval` - Elapsed time between consecutive update starts.
  /// - `work` - Active work during the update being presented.
  fn observe(
    &mut self,
    outcome: Result<bool, RenderError>,
    interval: Duration,
    work: Duration,
  ) {
    if self.failure.is_some() {
      return;
    }
    let reason = match outcome {
      Ok(true) => {
        // The interval at the first measured start still covers warmup.
        if self.presented > WARMUP_FRAMES {
          self.intervals.push(interval.as_nanos());
          // The interval closes the preceding update. Pair its work with
          // that same start and exclude the final unclosed sample.
          self.work.push(self.previous_work);
        }
        self.previous_work = work;
        self.presented += 1;
        return;
      }
      Ok(false) => "no surface presentation".to_string(),
      Err(error) => format!("Render error: {error:?}"),
    };
    self.failure = Some(format!(
      "update {} failed after {} visible presentations: {reason}",
      self.presented + 1,
      self.presented
    ));
  }

  /// A shortened run or any surface error invalidates the whole report.
  ///
  /// # Arguments
  /// - `frames` - Expected number of complete post-warmup intervals.
  ///
  /// # Returns
  /// Measured intervals in nanoseconds in presentation order.
  ///
  /// # Errors
  /// Reports the first presentation failure or a mismatch in the number of
  /// measured updates.
  fn complete(&self, frames: usize) -> Result<&[u128], String> {
    if let Some(reason) = &self.failure {
      return Err(reason.clone());
    }
    let expected = WARMUP_FRAMES + frames + 1;
    if self.presented != expected || self.intervals.len() != frames {
      return Err(format!(
        "expected {expected} surface presentations, got {}",
        self.presented
      ));
    }
    return Ok(&self.intervals);
  }
}

/// Accept a high-density initial surface, then reject a change to either
/// its physical dimensions or the presentation policy during warmup.
#[test]
fn first_presentation_establishes_physical_dimensions() {
  for (size, mode) in [
    ((800, 600), PresentMode::Immediate),
    ((1600, 1200), PresentMode::Fifo),
  ] {
    let mut samples = Samples {
      viewport: (800, 600),
      ..Samples::default()
    };
    samples.observe_display((1600, 1200), PresentMode::Immediate);
    assert!(samples.failure.is_none());
    samples.observe_display(size, mode);
    assert!(samples.complete(1).unwrap_err().contains("display changed"));
  }
}

/// Reject occlusion at startup, the warmup boundary, and the final frame.
/// The uninstrumented control must also reject a skipped presentation.
#[test]
fn visibility_is_required_before_and_during_measurement() {
  use lambda::render::targets::surface::SurfaceError;
  let updates = WARMUP_FRAMES + 3;
  for missed in [0, WARMUP_FRAMES - 1, WARMUP_FRAMES, updates - 1, updates] {
    let mut samples = Samples::default();
    for index in 0..updates {
      let outcome = if index == missed {
        Err(RenderError::Surface(SurfaceError::Occluded))
      } else {
        Ok(true)
      };
      samples.observe(
        outcome,
        Duration::from_nanos(index as u64),
        Duration::from_nanos((index as u64).saturating_sub(10)),
      );
    }
    let result = samples.complete(2);
    if missed < updates {
      assert!(result.unwrap_err().contains("Occluded"));
      assert_eq!(samples.presented, missed);
    } else {
      assert_eq!(result.unwrap(), &[257, 258]);
      assert_eq!(
        samples.work,
        [Duration::from_nanos(246), Duration::from_nanos(247)]
      );
    }
  }
  let mut skipped = Samples::default();
  skipped.observe(Ok(false), Duration::ZERO, Duration::ZERO);
  assert!(skipped.complete(1).unwrap_err().contains("no surface"));
}

impl Component<ComponentResult, String> for Scene {
  /// Build fixed resources and command templates before collecting samples.
  fn on_attach(
    &mut self,
    context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    let (width, height) = context.surface_size();
    self.samples.borrow_mut().viewport = (width, height);
    let mut shaders = ShaderBuilder::new();
    let mut compile = |source: &str, kind| {
      shaders.build(VirtualShader::Source {
        source: source.into(),
        name: "benchmark".into(),
        kind,
        entry_point: "main".into(),
      })
    };
    let vertex = compile(VERTEX, ShaderKind::Vertex);
    let fragment = compile(
      include_str!("../../assets/shaders/triangle.frag"),
      ShaderKind::Fragment,
    );
    let mut destinations = Vec::new();
    if self.offscreen {
      let target = OffscreenTargetBuilder::new()
        .with_color(context.surface_format(), width, height)
        .build(context.gpu())
        .map_err(|error| format!("{error:?}"))?;
      let target = context.attach_offscreen_target(target);
      destinations.push(("offscreen", RenderDestination::Offscreen(target)));
    }
    destinations.push(("surface", RenderDestination::Surface));
    for (name, destination) in destinations {
      let pass = RenderPassBuilder::new().with_label(name).build(
        context.gpu(),
        context.surface_format(),
        context.depth_format(),
      );
      let pipeline = RenderPipelineBuilder::new()
        .with_label(name)
        .with_culling(CullingMode::None)
        .build(
          context.gpu(),
          context.surface_format(),
          context.depth_format(),
          &pass,
          &vertex,
          Some(&fragment),
        );
      self.commands.extend([
        RenderCommand::BeginRenderPassTo {
          render_pass: context.attach_render_pass(pass),
          viewport: ViewportBuilder::new().build(width, height),
          destination,
        },
        RenderCommand::SetPipeline {
          pipeline: context.attach_pipeline(pipeline),
        },
        RenderCommand::Draw {
          vertices: 0..3,
          instances: 0..if self.offscreen { 1 } else { 100 },
        },
        RenderCommand::EndRenderPass,
      ]);
    }
    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn on_update(
    &mut self,
    last_frame: &Duration,
  ) -> Result<ComponentResult, String> {
    self.start = Some(Instant::now());
    self.last_interval = *last_frame;
    return Ok(ComponentResult::Success);
  }

  fn on_render(&mut self, context: &mut RenderContext) -> Vec<RenderCommand> {
    // Submit once here so even an unprofiled run observes the result.
    // Return an empty list to prevent a second submission by the runtime.
    let mut samples = self.samples.borrow_mut();
    if samples.failure.is_none() {
      let Some(start) = self.start.take() else {
        samples.failure = Some("render without a matching update".into());
        return Vec::new();
      };
      let outcome = context.try_render(self.commands.clone());
      let work = start.elapsed();
      samples.observe(outcome, self.last_interval, work);
      if samples.failure.is_none() {
        samples.observe_display(
          context.surface_size(),
          context.surface_present_mode(),
        );
      }
    }
    return Vec::new();
  }
}

/// Require the full workload to reach the queue. An occluded window or a
/// failed command list must never appear as a faster instrumented run.
///
/// # Arguments
/// - `summary` - Finalized session summary to inspect.
/// - `updates` - Expected updates including warmup and the closing frame.
/// - `offscreen` - Whether each update renders through an intermediate target.
/// - `errors` - Whether backend error tracking was requested.
///
/// # Returns
/// Success when the counters confirm complete execution of the workload.
///
/// # Errors
/// Reports lost observations, missing counters or unexpected draw, instance or
/// backend counts.
fn validate(
  summary: &Value,
  updates: usize,
  offscreen: bool,
  errors: bool,
) -> Result<(), Box<dyn Error>> {
  if summary["gaps"] != json!([]) {
    return Err("render capture has missing observations".into());
  }
  let metrics = summary["metrics"].as_array().ok_or("missing metrics")?;
  let counters = summary["counters"].as_array().ok_or("missing counters")?;
  let check = |name: &str, expected: usize| -> Result<(), String> {
    let actual = metrics
      .iter()
      .find(|metric| metric["key"] == name)
      .and_then(|metric| {
        counters
          .iter()
          .find(|counter| counter["metric"] == metric["id"])
      })
      .and_then(|counter| counter["value"].as_f64());
    if actual != Some(expected as f64) {
      return Err(format!("{name} expected {expected}, got {actual:?}"));
    }
    return Ok(());
  };
  check("render.draws", updates * if offscreen { 2 } else { 1 })?;
  check(
    "render.instances",
    updates * if offscreen { 2 } else { 100 },
  )?;
  check("render.failed_lists", 0)?;
  if errors {
    check("render.backend_checks", 2 * updates)?;
    check("render.backend_errors", 0)?;
  }
  return Ok(());
}

/// Verify both the number of timed draws and the absence of detail
/// overhead in standard runs, including builds with the probes available.
///
/// # Arguments
/// - `summary` - Session summary containing the metric dictionary and scope
///   totals.
/// - `updates` - Total updates including warmup and the final boundary.
/// - `offscreen` - Whether the workload uses two rendering passes.
/// - `detail` - Whether command-level timing was requested.
///
/// # Returns
/// Success if detailed timings match the selected scene and mode.
///
/// # Errors
/// Reports missing metadata or an unexpected operation count or detail scope.
fn validate_detail(
  summary: &Value,
  updates: usize,
  offscreen: bool,
  detail: bool,
) -> Result<(), Box<dyn Error>> {
  let metrics = summary["metrics"].as_array().ok_or("missing metrics")?;
  let scopes = summary["scopes"].as_array().ok_or("missing scopes")?;
  let passes = if offscreen { updates * 2 } else { updates };
  for (key, count) in [
    ("render.pass/surface", updates),
    ("render.pass/offscreen", if offscreen { updates } else { 0 }),
    ("render.command.set_pipeline", passes),
    ("render.command.set_viewport", passes),
    ("render.command.draw", passes),
  ] {
    let metric = metrics.iter().find(|metric| metric["key"] == key);
    if !detail || count == 0 {
      if metric.is_some() {
        return Err(format!("unexpected render detail for {key}").into());
      }
      continue;
    }
    let actual = metric
      .and_then(|metric| {
        scopes.iter().find(|scope| scope["metric"] == metric["id"])
      })
      .and_then(|scope| scope["count"].as_u64());
    if actual != Some(count as u64) {
      return Err(
        format!("{key} expected {count} scopes, got {actual:?}").into(),
      );
    }
  }
  return Ok(());
}

/// An early return from surface acquisition must fail the run even if
/// every observation that did arrive was recorded correctly.
#[test]
fn incomplete_render_workload_is_never_a_baseline() {
  let mut summary = json!({
    "gaps": [],
    "metrics": [
      {"id": 1, "key": "render.draws"},
      {"id": 2, "key": "render.instances"},
      {"id": 3, "key": "render.failed_lists"},
    ],
    "counters": [
      {"metric": 1, "value": 3.0},
      {"metric": 2, "value": 300.0},
      {"metric": 3, "value": 0.0},
    ]
  });
  assert!(validate(&summary, 3, false, false).is_ok());
  assert!(validate(&summary, 4, false, false).is_err());
  assert!(validate(&summary, 3, false, true).is_err());
  assert!(validate(&summary, 3, true, false).is_err());
  summary["gaps"] = json!([{"stream": "render"}]);
  assert!(validate(&summary, 3, false, false).is_err());
}

/// Use one extra update to close the last measured interval. Recording
/// spans setup and warmup, so totals include all updates.
///
/// # Arguments
/// - `scene` - Rendering workload selected by the benchmark.
/// - `mode` - Recording policy and diagnostics for this run.
/// - `frames` - Number of complete measured intervals after warmup.
///
/// # Returns
/// A JSON report with work, pacing, display and optional capture data.
///
/// # Errors
/// Reports launch, rendering, recording or validation failures and
/// unrepresentable samples.
pub(super) fn measure(
  scene: &str,
  mode: &str,
  frames: usize,
) -> Result<Value, Box<dyn Error>> {
  Logger::global().set_level(LogLevel::ERROR);
  let updates = WARMUP_FRAMES + frames + 1;
  let samples = Rc::new(RefCell::new(Samples {
    intervals: Vec::with_capacity(frames),
    work: Vec::with_capacity(frames),
    ..Samples::default()
  }));
  let offscreen = scene == "offscreen";
  let errors = mode == "errors";

  let mut runtime = ApplicationRuntimeBuilder::new("Profiler render benchmark")
    .with_frame_limit(NonZeroU64::new(updates as u64).ok_or("empty run")?)
    .with_window_configured_as(|window| {
      window
        .with_dimensions(800, 600)
        .with_name("Profiler render benchmark")
    })
    .with_renderer_configured_as(|renderer| renderer.with_vsync(false))
    .with_component(|runtime, mut component: Scene| {
      component.offscreen = offscreen;
      component.samples = samples.clone();
      return (runtime, component);
    });

  let mut recording = None;
  if mode != "off" {
    let policy = match mode {
      "automatic" => CaptureMode::Automatic,
      "inactive" => CaptureMode::Manual,
      _ => CaptureMode::Rolling,
    };
    let profiler = ProfilerBuilder::new()
      .with_mode(policy)
      .with_detail(if mode == "detail" {
        &[ProfileStream::Render]
      } else {
        &[]
      })
      .with_render_error_tracking(errors)
      .build()?;
    if mode != "inactive" {
      recording = Some(profiler.start()?);
    }
    runtime = runtime.with_profiler(profiler);
  }

  let result = runtime.build().run();
  let directory = recording
    .map(|recording| recording.stop().and_then(|completion| completion.wait()))
    .transpose()?;
  result?;

  let samples = samples.borrow();
  let intervals = samples.complete(frames)?;
  let capture = if let Some(directory) = directory {
    let summary: Value = serde_json::from_reader(std::fs::File::open(
      directory.join("summary.json"),
    )?)?;
    validate(&summary, updates, offscreen, errors)?;
    validate_detail(&summary, updates, offscreen, mode == "detail")?;
    Some(json!({"directory": directory, "gaps": summary["gaps"]}))
  } else {
    None
  };

  let (size, presentation) = samples.display.ok_or("no display settings")?;
  let mut result = report(scene, mode, intervals, capture)?;
  result["viewport"] = json!(samples.viewport);
  result["resolution"] = json!(size);
  result["presentation"] = json!(format!("{presentation:?}"));

  // Includes time waiting in surface acquisition or submission, but
  // excludes time spent between callbacks in the window event loop.
  let work = samples
    .work
    .iter()
    .map(|elapsed| u64::try_from(elapsed.as_nanos()))
    .collect::<Result<Vec<_>, _>>()?;
  result["active_ns"] = json!(work);
  return Ok(result);
}

/// Build the JSON report after timing to exclude sorting and conversion
/// costs. Only complete, post-warmup intervals enter the distribution.
///
/// # Arguments
/// - `scene` - Workload name included in the report.
/// - `mode` - Profiler mode used during measurement.
/// - `intervals` - Complete frame intervals in nanoseconds in original order.
/// - `capture` - Optional recording location and loss information.
///
/// # Returns
/// The serialized measurements, percentile values and first slowest frame.
///
/// # Errors
/// Reports an empty sample or an interval outside the supported integer range.
fn report(
  scene: &str,
  mode: &str,
  intervals: &[u128],
  capture: Option<Value>,
) -> Result<Value, Box<dyn Error>> {
  let frames = intervals.len();
  if frames == 0 {
    return Err("expected at least one measured frame".into());
  }

  let updates = WARMUP_FRAMES + frames + 1;
  let intervals = intervals
    .iter()
    .map(|&interval| {
      u64::try_from(interval)
        .map_err(|_| "frame interval exceeds the nanosecond range")
    })
    .collect::<Result<Vec<_>, _>>()?;

  let mut ordered = intervals.clone();
  ordered.sort_unstable();
  let percentile = |rank: usize| ordered[(rank * frames).div_ceil(100) - 1];
  let worst = percentile(100);
  let slowest_frame = intervals
    .iter()
    .position(|&value| value == worst)
    .map(|index| index + 1);

  return Ok(json!({
    "scene": scene, "mode": mode, "capture": capture, "frames": frames,
    "warmup_frames": WARMUP_FRAMES, "updates": updates,
    "presentations": updates, "intervals_ns": intervals,
    "median_ns": percentile(50), "p99_ns": percentile(99), "worst_ns": worst,
    "slowest_frame": slowest_frame,
  }));
}

/// The workspace serializer rejects u128 even for a small positive sample.
/// Exercise the actual JSON path, including the largest lossless sample.
#[test]
fn render_report_preserves_nanoseconds_and_rejects_overflow() {
  let maximum = u128::from(u64::MAX);
  let result = report("instanced", "off", &[7, maximum, 8], None).unwrap();
  let encoded = serde_json::to_string(&result).unwrap();
  let saved: Value = serde_json::from_str(&encoded).unwrap();
  assert_eq!(saved["intervals_ns"], json!([7, u64::MAX, 8]));
  assert_eq!(saved["median_ns"], 8);
  assert_eq!(saved["p99_ns"], u64::MAX);
  assert_eq!(saved["worst_ns"], u64::MAX);
  assert_eq!(saved["slowest_frame"], 2);
  let error = report("offscreen", "off", &[maximum + 1], None).unwrap_err();
  assert!(error.to_string().contains("nanosecond range"));
}
