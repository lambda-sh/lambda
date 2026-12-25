//! Verify text observations against known work and independent readback.

use lambda_platform::{
  text::{
    bitmap::RasterGlyph,
    font::FontFace,
  },
  winit::EventLoopPolicy,
};

use super::{
  submission::tests::{
    context,
    label,
    list,
    pixels,
  },
  TextBatch,
  TextDraw,
  TextTechnique,
};
use crate::{
  profiling::{
    ProfileStream,
    ProfilerBuilder,
    RuntimeFrame,
    SessionReader,
    SnapshotWindow,
  },
  render::command::RenderCommand,
};

/// Computes the exact transfer budget without consulting atlas metadata.
///
/// # Returns
/// One padded bitmap and one padded field for the pinned capital A.
///
/// # Panics
/// Fails if the fixture lacks the expected outline.
fn glyph_bytes() -> u32 {
  let face =
    FontFace::from_bytes(font_fixture!("latin-variable.ttf").to_vec()).unwrap();
  let source = RasterGlyph::Face {
    face: &face,
    index: face.glyph_index('A').unwrap(),
  };
  let bitmap = source.bounds(21).unwrap().unwrap();
  let field = source.distance_bounds().unwrap().unwrap();
  return [bitmap, field]
    .iter()
    .map(|image| (image.size[0] + 2) * (image.size[1] + 2))
    .sum();
}

/// Checks actual work, submitted totals, named GPU passes and failed lists.
///
/// # Panics
/// Fails if the recorder changes output, publishes rejected work, loses
/// events or reports an unexpected count, scope or pass result.
#[test]
fn measures_layout_uploads_draws_and_failures_in_their_own_frames() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let _reservation = crate::profiling::render::TEST_SESSION.lock().unwrap();
  let root = std::env::temp_dir()
    .join(format!("lambda-text-observations-{}", std::process::id()));
  std::fs::create_dir(&root).unwrap();
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Render, ProfileStream::Gpu])
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();

  // Build one layout before the first list. The two mask instances share
  // one key. The third instance requires a distance field and a second run.
  let layout = label("A", 21.0);
  let mut batch = TextBatch::new();
  batch.push(TextDraw::screen(&layout, [4.0, 4.0]));
  batch.push(TextDraw::screen(&layout, [32.0, 4.0]));
  batch.push(
    TextDraw::screen(&layout, [60.0, 4.0]).with_technique(TextTechnique::Sdf),
  );
  let mut commands = list(0, TextDraw::screen(&layout, [0.0; 2]));
  commands[1] = RenderCommand::DrawText { batch };
  for _ in 0..2 {
    let _frame = RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
    assert!(!renderer.try_render(commands.clone()).unwrap());
  }
  {
    let _frame = RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
    let mut invalid = commands.clone();
    invalid.insert(
      2,
      RenderCommand::SetPipeline {
        pipeline: usize::MAX,
      },
    );
    assert!(renderer.try_render(invalid).is_err());
    assert!(renderer.try_render(vec![commands[1].clone()]).is_err());
  }
  let start = std::time::Instant::now();
  while recording.pending_gpu_passes() > 0 {
    assert!(start.elapsed() < std::time::Duration::from_secs(15));
    std::thread::sleep(std::time::Duration::from_millis(1));
  }
  let directory = recording.stop().unwrap().wait().unwrap();
  let recorded = pixels(&renderer, 0);
  assert!(recorded.contains(&255));
  assert!(!renderer.try_render(commands).unwrap());
  assert!(recorded == pixels(&renderer, 0));

  let reader = SessionReader::open(&directory).unwrap();
  let snapshot = reader.snapshot();
  let window = SnapshotWindow::Cumulative;
  for stream in [ProfileStream::Gpu, ProfileStream::Render] {
    assert_eq!(snapshot.dropped(stream), 0);
  }
  for (key, expected) in [
    ("render.text.layouts", 1),
    ("render.text.misses", 2),
    ("render.text.rasterizations", 2),
    ("render.text.fields", 1),
    ("render.text.evictions", 0),
    ("render.text.glyph_bytes", glyph_bytes()),
    ("render.text.instance_bytes", 3 * 3 * 60),
    ("render.text.atlas_bytes", 1024 * 1024),
    ("render.attempts", 6),
    ("render.encoded_draws", 6),
    ("render.encoded_instances", 9),
    ("render.draws", 4),
    ("render.instances", 6),
    ("render.skipped", 0),
    ("render.rejected", 0),
    ("render.failed_lists", 2),
  ] {
    let value = snapshot
      .counter(key, window)
      .unwrap_or_else(|| panic!("missing {key}"));
    assert_eq!(value.value, f64::from(expected), "{key}");
  }
  for (key, expected) in [
    ("text.layout", 1),
    ("render.text.prepare", 4),
    ("render.text.place", 3),
    ("render.text.rasterize", 2),
    ("render.text.distance", 1),
    ("render.text.resources", 3),
    ("render.text.transfer", 5),
  ] {
    let scope = snapshot
      .scope(key, window)
      .unwrap_or_else(|| panic!("missing {key}"));
    assert_eq!(scope.count, expected, "{key}");
  }
  let timing = snapshot.gpu_pass("text-test", window).unwrap();
  assert_eq!(timing.measured + timing.missing, 2);
  if timing.measured == 0 {
    assert_eq!(timing.total_ns, 0);
  }
  for number in 1..=3 {
    let frame = reader.frame(snapshot.session_id(), number).unwrap();
    assert_eq!(frame.passes.len(), usize::from(number < 3));
  }
  std::fs::remove_dir_all(root).unwrap();
}

/// Checks that eviction counts follow committed removals and storage peaks.
///
/// # Panics
/// Fails on false eviction counts or summed page storage.
#[test]
fn reports_peak_page_bytes_and_only_committed_evictions() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let _reservation = crate::profiling::render::TEST_SESSION.lock().unwrap();
  let root = std::env::temp_dir()
    .join(format!("lambda-text-pressure-{}", std::process::id()));
  std::fs::create_dir(&root).unwrap();
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Render])
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  for _ in 0..3 {
    let layout = label("A", 1100.0);
    let origin = [-200.0, 480.0 - layout.lines()[0].baseline];
    assert!(!renderer
      .try_render(list(0, TextDraw::screen(&layout, origin)))
      .unwrap());
  }
  recording.stop().unwrap().wait().unwrap();
  let view = profiler.snapshot().unwrap();
  let window = SnapshotWindow::Cumulative;
  for (name, expected) in [
    ("render.text.evictions", 1),
    ("render.text.atlas_bytes", 2 * 1024 * 1024),
    ("render.text.layouts", 3),
    ("render.text.misses", 3),
  ] {
    assert_eq!(
      view.counter(name, window).unwrap().value,
      f64::from(expected)
    );
  }
  std::fs::remove_dir_all(root).unwrap();
}

/// An oversized first list reports its peak even without a successful retry.
///
/// # Panics
/// Fails on missing preparation storage, phantom uploads or leaked pages.
#[test]
fn records_rejected_planning_storage_before_rollback() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let _reservation = crate::profiling::render::TEST_SESSION.lock().unwrap();
  let root = std::env::temp_dir()
    .join(format!("lambda-text-rollback-{}", std::process::id()));
  std::fs::create_dir(&root).unwrap();
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Render])
    .build()
    .unwrap();
  let mut batch = TextBatch::new();
  for _ in 0..3 {
    let layout = label("A", 1100.0);
    batch.push(TextDraw::screen(
      &layout,
      [-200.0, 480.0 - layout.lines()[0].baseline],
    ));
  }
  let mut commands = list(0, TextDraw::screen(&label("A", 16.0), [0.0; 2]));
  commands[1] = RenderCommand::DrawText { batch };
  let recording = profiler.start().unwrap();
  assert!(matches!(renderer.try_render(commands),
    Err(crate::render::RenderError::Configuration(reason)) if reason.contains("no fit")
  ));
  recording.stop().unwrap().wait().unwrap();

  let storage = renderer.text.storage.as_ref().unwrap();
  assert!(storage.atlas.last_scratch_bytes > storage.atlas.scratch_bytes());
  assert_eq!(storage.list_length, 0);
  let view = profiler.snapshot().unwrap();
  let counter =
    |key| view.counter(key, SnapshotWindow::Cumulative).unwrap().value;
  assert!(
    counter("render.text.scratch_bytes")
      >= storage.atlas.last_scratch_bytes as f64
  );
  assert_eq!(counter("render.text.atlas_bytes"), 0.0);
  assert_eq!(counter("render.text.glyph_bytes"), 0.0);
  assert_eq!(counter("render.text.evictions"), 0.0);
  assert_eq!(counter("render.failed_lists"), 1.0);
  std::fs::remove_dir_all(root).unwrap();
}
