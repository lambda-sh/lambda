//! Inject failures on the current test thread at production handoff points.

use std::cell::Cell;

use super::{
  prepare::State,
  submission::tests::{
    assert_warm,
    context,
    label,
    list,
    pixels,
  },
  TextBatch,
  TextDraw,
};
use crate::render::{
  command::RenderCommand,
  render_pass::RenderPassBuilder,
  targets::surface::SurfaceError,
  viewport::ViewportBuilder,
  RenderContext,
  RenderError,
};

/// One failure consumed by the matching operation on the current thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::render) enum Fault {
  /// Time out before any text work starts.
  Acquisition,
  /// Refuse shader creation before touching a page.
  Pipeline,
  /// Refuse to generate the next missing image.
  Raster,
  /// Report failure after queuing this one-based padded region.
  Upload(usize),
  /// Drop the finished command buffer instead of submitting it.
  Submission,
}

thread_local! {
  /// The fixture never affects another render thread or test process.
  static PENDING: Cell<Option<Fault>> = const { Cell::new(None) };
}

/// Consumes a matching failure at most once.
///
/// # Arguments
/// - `point` - Operation about to complete on the rendering thread.
///
/// # Returns
/// True if this operation must fail. Other operations leave the fault armed.
pub(in crate::render) fn take(point: Fault) -> bool {
  if PENDING.get() != Some(point) {
    return false;
  }
  PENDING.set(None);
  return true;
}

/// Creates an image too large to share its page with another such glyph.
///
/// # Arguments
/// - `source` - One large Latin capital loaded under a new font identity.
///
/// # Returns
/// A pass containing a visible slice of that glyph.
///
/// # Panics
/// Fails if the fixture font or baseline is unavailable.
fn large(source: &str) -> Vec<RenderCommand> {
  let layout = label(source, 1100.0);
  let origin = [-200.0, 480.0 - layout.lines()[0].baseline];
  return list(0, TextDraw::screen(&layout, origin));
}

/// Checks the reported failure stage and the renderer's cleanup boundary.
///
/// # Arguments
/// - `renderer` - Device owning all command handles.
/// - `commands` - List expected to fail.
/// - `expected` - Required diagnostic fragments in the returned cause.
///
/// # Panics
/// Fails on a wrong error, missed injection, leaked pin or pending write.
fn rejected(
  renderer: &mut RenderContext,
  commands: Vec<RenderCommand>,
  expected: &[&str],
) {
  let error = renderer.try_render(commands).unwrap_err();
  let RenderError::Configuration(message) = error else {
    panic!("expected configuration error, got {error:?}");
  };
  for part in expected {
    assert!(message.contains(part), "{message:?} must include {part:?}");
  }
  assert_eq!(PENDING.get(), None);
  assert!(!renderer.gpu.platform().try_flush_pending_uploads().unwrap());
  if let Some(storage) = &renderer.text.storage {
    assert_eq!(storage.list_length, 0);
    assert!(storage.atlas.matches_idle(&storage.atlas));
    assert!(storage.instances.is_empty());
    assert!(storage.runs.is_empty());
  }
}

/// Compares the rejected list's atlas with an untouched control.
///
/// # Arguments
/// - `renderer` - Device exercised by fault cases.
/// - `control` - Device that only receives successful lists.
///
/// # Panics
/// Fails on a changed mapping, recency, free rectangle, pin or pixel.
fn same(renderer: &RenderContext, control: &RenderContext) {
  let actual = &renderer.text.storage.as_ref().unwrap().atlas;
  let expected = &control.text.storage.as_ref().unwrap().atlas;
  assert!(actual.matches_idle(expected));
  assert!(pixels(renderer, 0) == pixels(control, 0));
}

/// Checks validation order, unchanged allocator state and the next eviction.
///
/// # Panics
/// Fails on a missing device, incorrect error or difference from the control.
#[test]
fn preflight_preserves_every_mapping_and_the_next_eviction() {
  let (Some(mut renderer), Some(mut control)) = (context(1), context(1)) else {
    return;
  };
  let first = large("A");
  let second = large("B");
  let third = large("D");
  for device in [&mut renderer, &mut control] {
    assert!(!device.try_render(first.clone()).unwrap());
    assert!(!device.try_render(second.clone()).unwrap());
  }

  let draw = TextDraw::screen(&label("A", 24.0), [0.0; 2]);
  let mut invalid = list(0, draw.clone().with_scale(f32::NAN));
  invalid.extend(list(0, draw.clone().with_tint([2.0; 4])));
  rejected(&mut renderer, invalid, &["command 1", "draw 0", "scale"]);
  rejected(
    &mut renderer,
    list(0, draw.clone().with_tint([2.0; 4])),
    &["command 1", "draw 0", "tint"],
  );
  rejected(
    &mut renderer,
    vec![first[1].clone()],
    &["command 0", "outside"],
  );
  let mut invalid = first.clone();
  invalid.insert(
    1,
    RenderCommand::SetViewport {
      viewport: ViewportBuilder::new().build(512, 512),
    },
  );
  rejected(&mut renderer, invalid, &["command 1", "SetViewport", "512"]);
  let mut invalid = first.clone();
  if let RenderCommand::BeginRenderPassTo { viewport, .. } = &mut invalid[0] {
    viewport.width = 257;
  }
  rejected(
    &mut renderer,
    invalid,
    &["command 0", "BeginRenderPassTo", "257"],
  );

  let pass = RenderPassBuilder::new().without_color().build(
    renderer.gpu(),
    renderer.surface_format(),
    renderer.depth_format(),
  );
  let handle = renderer.attach_render_pass(pass);
  let mut invalid = first.clone();
  if let RenderCommand::BeginRenderPassTo { render_pass, .. } = &mut invalid[0]
  {
    *render_pass = handle;
  }
  rejected(&mut renderer, invalid, &["command 1", "color"]);
  let mut crowded = TextBatch::new();
  for _ in 0..65 {
    crowded.push(draw.clone());
  }
  let mut excess = first.clone();
  excess[1] = RenderCommand::DrawText { batch: crowded };
  rejected(&mut renderer, excess, &["65", "64", "instances"]);
  rejected(
    &mut renderer,
    [third.clone(), first.clone(), second.clone()].concat(),
    &["padded", "2 available text pages"],
  );
  let huge = label("A", 2500.0);
  rejected(
    &mut renderer,
    list(0, TextDraw::screen(&huge, [-700.0, -1200.0])),
    &["padded", "1024"],
  );
  for (fault, stage) in
    [(Fault::Pipeline, "pipeline"), (Fault::Raster, "raster")]
  {
    PENDING.set(Some(fault));
    rejected(
      &mut renderer,
      third.clone(),
      &["command 1", stage, "injected"],
    );
    same(&renderer, &control);
  }
  assert_warm(&mut renderer, &first);
  assert_warm(&mut renderer, &second);
  same(&renderer, &control);
  for device in [&mut renderer, &mut control] {
    assert!(!device.try_render(third.clone()).unwrap());
    assert_warm(device, &second);
  }
  same(&renderer, &control);
}

/// Reproduces three planned evictions interrupted after the second write.
///
/// # Panics
/// Fails on an unnecessary third miss, stale image or partial presentation.
#[test]
fn partial_upload_preserves_unwritten_third_page() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  renderer.text = State::new(3 * 1024 * 1024, 64);
  let originals = [large("A"), large("A"), large("A")];
  for original in &originals {
    assert!(!renderer.try_render(original.clone()).unwrap());
  }
  let before = pixels(&renderer, 0);
  assert!(before.contains(&255));
  assert_warm(&mut renderer, &originals[2]);
  PENDING.set(Some(Fault::Upload(2)));
  rejected(
    &mut renderer,
    [large("B"), large("B"), large("B")].concat(),
    &["command 4", "upload", "injected"],
  );
  assert!(pixels(&renderer, 0) == before);
  assert_warm(&mut renderer, &originals[2]);

  // Both earlier rectangles were queued, even though the list never drew.
  for original in &originals[..2] {
    PENDING.set(Some(Fault::Raster));
    rejected(&mut renderer, original.clone(), &["raster"]);
    assert!(!renderer.try_render(original.clone()).unwrap());
    assert!(pixels(&renderer, 0) == before);
  }
  assert_warm(&mut renderer, &originals.concat());
}

/// Checks queue rejection, transfer-only flush and replay on one device.
///
/// # Panics
/// Fails on an accepted failed list, stale binding or missing recovery.
#[test]
fn discards_rejected_submissions_and_retries_on_the_same_device() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  renderer.text = State::new(1024 * 1024, 64);
  let original = large("A");
  let replacement = large("B");
  assert!(!renderer.try_render(original.clone()).unwrap());
  let before = pixels(&renderer, 0);
  PENDING.set(Some(Fault::Submission));
  rejected(&mut renderer, replacement.clone(), &["queue rejected"]);
  assert!(pixels(&renderer, 0) == before);
  assert!(!renderer.try_render(original.clone()).unwrap());
  assert!(pixels(&renderer, 0) == before);

  let mut invalid = replacement.clone();
  invalid.insert(
    2,
    RenderCommand::SetPipeline {
      pipeline: usize::MAX,
    },
  );
  rejected(&mut renderer, invalid, &["Unknown pipeline"]);
  assert!(!renderer.try_render(original).unwrap());
  assert!(pixels(&renderer, 0) == before);
  assert!(!renderer.try_render(replacement.clone()).unwrap());
  assert!(pixels(&renderer, 0) != before);
  assert_warm(&mut renderer, &replacement);
}

/// Ensures surface failures take precedence over even invalid text limits.
///
/// # Panics
/// Fails on lost surface context, premature allocation or incorrect limits.
#[test]
fn preserves_surface_errors_and_checks_device_limits_lazily() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  renderer.text = State::new(1, 0);
  let mut surface = large("A");
  surface[0] = RenderCommand::BeginRenderPass {
    render_pass: 0,
    viewport: ViewportBuilder::new().build(256, 256),
  };
  PENDING.set(Some(Fault::Acquisition));
  assert!(matches!(
    renderer.try_render(surface),
    Err(RenderError::Surface(SurfaceError::Timeout))
  ));
  assert_eq!(PENDING.get(), None);
  assert!(renderer.text.storage.is_none());
  rejected(&mut renderer, large("A"), &["1 bytes", "1024", "limit"]);
  renderer.text = State::new(1024 * 1024, 0);
  rejected(&mut renderer, large("A"), &["0 instances", "limit"]);
  renderer.text = State::default();
  assert!(!renderer.try_render(large("A")).unwrap());
}

/// Confirms a rejected buffer publishes no GPU timestamp or pending sample.
///
/// # Panics
/// Fails if the session contains a submitted pass for a discarded list.
#[cfg(all(
  feature = "profiling-render",
  feature = "profiling-gpu",
  feature = "profiling-runtime"
))]
#[test]
fn rejected_submission_drops_gpu_measurements() {
  use lambda_platform::winit::EventLoopPolicy;

  use crate::profiling::{
    ProfileStream,
    ProfilerBuilder,
    RuntimeFrame,
    SessionReader,
  };

  let Some(mut renderer) = context(1) else {
    return;
  };
  let _reservation = crate::profiling::render::TEST_SESSION.lock().unwrap();
  let root = std::env::temp_dir()
    .join(format!("lambda-text-recovery-{}", std::process::id()));
  std::fs::create_dir(&root).unwrap();
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Gpu, ProfileStream::Render])
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  {
    let _frame = RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
    PENDING.set(Some(Fault::Submission));
    rejected(&mut renderer, large("A"), &["queue rejected"]);
    assert_eq!(recording.pending_gpu_passes(), 0);
  }
  {
    let _frame = RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
    assert!(!renderer.try_render(large("A")).unwrap());
  }
  // Only verification waits for the accepted control, outside its frame.
  let start = std::time::Instant::now();
  while recording.pending_gpu_passes() > 0 {
    assert!(start.elapsed() < std::time::Duration::from_secs(15));
    std::thread::sleep(std::time::Duration::from_millis(1));
  }
  let directory = recording.stop().unwrap().wait().unwrap();
  let reader = SessionReader::open(&directory).unwrap();
  let frame = reader
    .frame(profiler.snapshot().unwrap().session_id(), 1)
    .unwrap();
  assert!(frame.passes.is_empty());
  assert!(frame.draws.is_empty());
  let control = reader
    .frame(profiler.snapshot().unwrap().session_id(), 2)
    .unwrap();
  assert_eq!(control.passes.len(), 1);
  std::fs::remove_dir_all(root).unwrap();
}
