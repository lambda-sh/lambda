//! End-to-end command lists on a real device with readable destinations.

use super::*;
use crate::{
  render::{
    camera::Camera2DBuilder,
    gpu::create_test_gpu_with_instance,
    instance::InstanceBuilder,
    render_pass::RenderPassBuilder,
    targets::{
      offscreen::OffscreenTargetBuilder,
      surface::{
        PresentMode,
        SurfaceConfig,
      },
    },
    text::{
      TextBatch,
      TextDraw,
      TextTechnique,
    },
    texture::TextureUsages,
    viewport::ViewportBuilder,
    RenderError,
  },
  text::{
    Font,
    FontFamily,
    TextLayout,
    TextLayoutBuilder,
  },
};

/// Linear reference target with byte-addressable colors.
const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;

/// Creates a device with two independent offscreen color destinations.
///
/// # Arguments
/// - `samples` - Requested sample count for the pass and both destinations.
///
/// # Returns
/// A display-independent context, or `None` if an optional adapter is absent.
///
/// # Panics
/// Fails if a required adapter, sample count or target is unavailable.
pub(in crate::render::text) fn context(samples: u32) -> Option<RenderContext> {
  let instance = InstanceBuilder::new().build();
  #[cfg(not(feature = "profiling-gpu"))]
  let graphics = create_test_gpu_with_instance(&instance, "text-list")?;
  #[cfg(feature = "profiling-gpu")]
  let graphics = crate::render::gpu::GpuBuilder::new()
    .with_pass_timestamps(true)
    .build(&instance, None)
    .ok()
    .or_else(|| create_test_gpu_with_instance(&instance, "text-list"))?;
  let pass = RenderPassBuilder::new()
    .with_label("text-test")
    .with_clear_color([0.0; 4])
    .with_multi_sample(samples)
    .build(&graphics, COLOR, DepthFormat::Depth32Float);
  assert_eq!(pass.sample_count(), samples);
  let targets = (0..2)
    .map(|_| {
      OffscreenTargetBuilder::new()
        .with_color(COLOR, 256, 256)
        .with_multi_sample(samples)
        .build(&graphics)
        .unwrap()
    })
    .collect();
  let config = SurfaceConfig {
    width: 256,
    height: 256,
    format: COLOR,
    present_mode: PresentMode::Fifo,
    usage: TextureUsages::RENDER_ATTACHMENT,
  };
  return Some(RenderContext {
    label: "text-list".into(),
    text: State::new(2 * 1024 * 1024, 64),
    instance,
    surface: None,
    gpu: graphics,
    texture_usage: config.usage,
    config,
    size: (256, 256),
    depth_texture: None,
    depth_format: DepthFormat::Depth32Float,
    depth_sample_count: 1,
    msaa_color: None,
    msaa_sample_count: 1,
    offscreen_targets: targets,
    render_passes: vec![pass],
    render_pipelines: Vec::new(),
    bind_group_layouts: Vec::new(),
    bind_groups: Vec::new(),
    buffers: Vec::new(),
    seen_error_messages: Default::default(),
  });
}

/// Shapes a label using the fixed Latin font.
///
/// # Arguments
/// - `source` - Visible text for the snapshot.
/// - `size` - Pixels per em in layout space.
///
/// # Returns
/// A layout retaining the face across contexts.
///
/// # Panics
/// Fails if the fixture cannot load or shape.
pub(in crate::render::text) fn label(source: &str, size: f32) -> TextLayout {
  let font = Font::from_bytes(font_fixture!("latin-variable.ttf")).unwrap();
  return TextLayoutBuilder::new(&FontFamily::new(&font), size)
    .build(source)
    .unwrap();
}

/// Captures a batch and clears the original before submission.
///
/// # Arguments
/// - `target` - Index of an attached color destination.
/// - `draw` - Positioned snapshot.
///
/// # Returns
/// A complete replayable pass.
pub(in crate::render::text) fn list(
  target: usize,
  draw: TextDraw,
) -> Vec<RenderCommand> {
  let mut batch = TextBatch::new();
  batch.push(draw);
  let stored = batch.clone();
  batch.clear();
  return vec![
    RenderCommand::BeginRenderPassTo {
      render_pass: 0,
      viewport: ViewportBuilder::new().build(256, 256),
      destination: RenderDestination::Offscreen(target),
    },
    RenderCommand::DrawText { batch: stored },
    RenderCommand::EndRenderPass,
  ];
}

/// Reads the final linear color bytes of a submitted target.
///
/// # Arguments
/// - `renderer` - Context owning the completed submission.
/// - `target` - Attached offscreen handle.
///
/// # Returns
/// The tightly packed reference pixels.
///
/// # Panics
/// Fails on an invalid target or a rejected copy.
pub(in crate::render::text) fn pixels(
  renderer: &RenderContext,
  target: usize,
) -> Vec<u8> {
  return renderer.offscreen_targets[target]
    .color_texture()
    .platform_texture()
    .read_rgba8(renderer.gpu.platform())
    .unwrap();
}

/// Confirms a repeated list needs only its instance upload.
///
/// # Arguments
/// - `renderer` - Device retaining the accepted atlas.
/// - `commands` - The same visible glyphs and generation parameters.
///
/// # Panics
/// Fails if replay misses a glyph or the list has no visible ink.
pub(in crate::render::text) fn assert_warm(
  renderer: &mut RenderContext,
  commands: &[RenderCommand],
) {
  renderer.prepare_text(commands).unwrap();
  let storage = renderer.text.storage.as_ref().unwrap();
  assert!(!storage.runs.is_empty());
  assert!(storage.atlas.misses().is_empty());
  assert_eq!(storage.attempted_writes, 0);
  renderer.text.submitted(false);
  renderer.flush_uploads().unwrap();
}

/// Reads back the panel, text intersection and restored caller clip.
///
/// # Panics
/// Fails on a stale mapping, leaked clip, missing ink or rejected list.
#[test]
fn viewport_panel_pixels_and_text() {
  use RenderCommand::*;

  use super::super::batch::tests::conventional;

  let Some(mut renderer) = context(1) else {
    return;
  };
  let target = OffscreenTargetBuilder::new()
    .with_color(COLOR, 800, 600)
    .build(renderer.gpu())
    .unwrap();
  renderer.replace_offscreen_target(0, target).unwrap();
  let pipeline = renderer
    .attach_pipeline(conventional(renderer.gpu(), renderer.get_render_pass(0)));
  let bounds = |x, y, width, height| {
    return ViewportBuilder::new()
      .with_coordinates(x, y)
      .build(width, height);
  };
  let right = bounds(400, 0, 400, 600);
  let rect = (&bounds(500, 100, 200, 400)).into();
  let mut commands = vec![
    BeginRenderPassTo {
      render_pass: 0,
      viewport: ViewportBuilder::new().build(800, 600),
      destination: RenderDestination::Offscreen(0),
    },
    SetScissor { rect },
    SetViewport {
      viewport: right.clone(),
    },
  ];
  let draw = |renderer: &mut RenderContext, mut list: Vec<RenderCommand>| {
    list.extend([
      SetPipeline { pipeline },
      Immediates {
        pipeline,
        offset: 0,
        bytes: vec![255; 4],
      },
      Draw {
        vertices: 0..3,
        instances: 0..1,
      },
      EndRenderPass,
    ]);
    assert!(!renderer.try_render(list).unwrap());
    return pixels(renderer, 0);
  };
  let sample = |image: &[u8], x: usize| image[4 * (300 * 800 + x)];
  let image = draw(&mut renderer, commands.clone());
  assert_eq!((sample(&image, 450), sample(&image, 600)), (0, 255));

  let mut reset = commands.clone();
  reset[2] = SetViewportAndScissor { viewport: right };
  let image = draw(&mut renderer, reset);
  assert_eq!((sample(&image, 450), sample(&image, 600)), (255, 255));
  let mut disjoint = commands.clone();
  disjoint[1] = SetScissor {
    rect: (&ViewportBuilder::new().build(400, 600)).into(),
  };
  assert!(draw(&mut renderer, disjoint).iter().all(|byte| *byte == 0));

  let local = bounds(490, 100, 24, 200);
  let glyph =
    TextDraw::screen(&label("A", 96.0), [478.0, 120.0]).with_clip(&local);
  commands.extend(list(0, glyph).into_iter().skip(1));
  renderer.prepare_text(&commands).unwrap();
  let clip = renderer.text.storage.as_ref().unwrap().runs[0].clip;
  assert_eq!((clip.start, clip.end), ([500, 100], [514, 300]));
  renderer.text.submitted(false);
  renderer.flush_uploads().unwrap();
  renderer.try_render(commands.clone()).unwrap();
  let image = pixels(&renderer, 0);
  let samples = image.as_chunks::<4>().0;
  assert!(samples.iter().any(|pixel| pixel[3] > 0));
  for (index, pixel) in samples.iter().enumerate() {
    if pixel[3] > 0 {
      assert!((500..514).contains(&(index % 800)));
      assert!((100..300).contains(&(index / 800)));
    }
  }

  commands.pop();
  let image = draw(&mut renderer, commands);
  assert_eq!(
    [499, 500, 699, 700].map(|x| sample(&image, x)),
    [0, 255, 255, 0]
  );
}

/// Compares all placements and overrides at the same projected coordinates.
///
/// # Panics
/// Fails if geometry, automatic selection, tint or clip differs between
/// equivalent placements, or offscreen success claims a presentation.
#[test]
fn all_placements_and_overrides_match_their_reference_images() {
  let layout = label("Aé", 48.0);
  let viewport = ViewportBuilder::new()
    .with_coordinates(8, 8)
    .build(240, 240);
  let camera = Camera2DBuilder::new()
    .with_zoom(1.0)
    .build(&viewport)
    .unwrap();
  let scissor = ViewportBuilder::new()
    .with_coordinates(132, 128)
    .build(42, 72);
  let clip = ViewportBuilder::new()
    .with_coordinates(120, 128)
    .build(48, 64);
  for samples in [1, 4] {
    let Some(mut renderer) = context(samples) else {
      return;
    };
    let mut references: [Option<Vec<u8>>; 2] = [None, None];
    for (draw, automatic_field) in [
      (TextDraw::screen(&layout, [128.0; 2]), false),
      (TextDraw::anchored(&layout, &camera, [0.0; 2]), false),
      (TextDraw::world(&layout, &camera, [0.0; 2]), true),
    ] {
      for technique in [
        TextTechnique::Bitmap,
        TextTechnique::Sdf,
        TextTechnique::Auto,
      ] {
        let mut commands = list(
          0,
          draw
            .clone()
            .with_tint([0.0, 1.0, 0.0, 0.5])
            .with_clip(&clip)
            .with_technique(technique),
        );
        commands.insert(
          1,
          RenderCommand::SetViewportAndScissor {
            viewport: viewport.clone(),
          },
        );
        commands.insert(
          2,
          RenderCommand::SetScissor {
            rect: (&scissor).into(),
          },
        );
        assert!(!renderer.try_render(commands.clone()).unwrap());
        let output = pixels(&renderer, 0);
        let mut ink = 0;
        for (index, &pixel) in output.as_chunks::<4>().0.iter().enumerate() {
          if pixel == [0; 4] {
            continue;
          }
          assert!((132..168).contains(&(index % 256)));
          assert!((128..192).contains(&(index / 256)));
          assert_eq!(pixel, [0, pixel[3], 0, pixel[3]]);
          assert!(pixel[3] <= 128);
          ink += 1;
        }
        assert!(ink > 100);
        let field = technique == TextTechnique::Sdf
          || (technique == TextTechnique::Auto && automatic_field);
        let reference =
          references[usize::from(field)].get_or_insert_with(|| output.clone());
        assert!(
          reference == &output,
          "placement changed {technique:?} pixels"
        );
        assert_warm(&mut renderer, &commands);
      }
    }
    assert!(references[0] != references[1]);
  }
}

/// Forces eviction while a later pass still needs the oldest glyph.
///
/// # Panics
/// Fails on stale coordinates, accidental eviction or cross-device sharing.
#[test]
fn pins_late_hits_and_replays_after_eviction_and_context_replacement() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let large = |source, target| {
    let layout = label(source, 1100.0);
    let origin = [-200.0, 480.0 - layout.lines()[0].baseline];
    return list(target, TextDraw::screen(&layout, origin));
  };
  let oldest = large("A", 1);
  let newer = large("B", 0);
  let replacement = large("D", 0);

  assert!(!renderer.try_render(oldest.clone()).unwrap());
  let expected = pixels(&renderer, 1);
  assert!(expected.contains(&255));
  assert!(!renderer.try_render(newer.clone()).unwrap());
  let previous = pixels(&renderer, 0);

  let mut combined = replacement.clone();
  combined.extend_from_slice(&oldest);
  assert!(!renderer.try_render(combined.clone()).unwrap());
  assert!(pixels(&renderer, 1) == expected);
  assert!(pixels(&renderer, 0) != previous);
  assert_warm(&mut renderer, &combined);
  assert!(!renderer.try_render(newer).unwrap());
  assert!(pixels(&renderer, 0) == previous);

  let Some(mut other) = context(1) else { return };
  assert!(other.text.storage.is_none());
  assert!(!other.try_render(oldest).unwrap());
  assert!(pixels(&other, 1) == expected);
}

/// Checks that empty, suspended and unacquired frames skip all text work.
///
/// # Panics
/// Fails if an early exit allocates text resources, a later valid draw
/// fails or retained state disappears while the device is suspended.
#[test]
fn skips_unavailable_frames_and_retains_the_device_atlas() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let commands = list(0, TextDraw::screen(&label("Hello", 24.0), [8.0; 2]));
  assert!(!renderer.try_render(Vec::new()).unwrap());
  renderer.size = (0, 0);
  assert!(!renderer.try_render(commands.clone()).unwrap());
  renderer.size = (256, 256);
  let mut surface = commands.clone();
  surface[0] = RenderCommand::BeginRenderPass {
    render_pass: 0,
    viewport: ViewportBuilder::new().build(256, 256),
  };
  assert!(matches!(
    renderer.try_render(surface),
    Err(RenderError::Configuration(_))
  ));
  assert!(renderer.text.storage.is_none());

  assert!(!renderer.try_render(commands.clone()).unwrap());
  let first = pixels(&renderer, 0);
  renderer.size = (0, 0);
  assert!(!renderer.try_render(commands.clone()).unwrap());
  renderer.resize(256, 256);
  assert_warm(&mut renderer, &commands);
  assert!(!renderer.try_render(commands).unwrap());
  assert!(pixels(&renderer, 0) == first);
}

/// Keeps saturated exterior samples clear below four pixels per em.
///
/// # Panics
/// Fails if the center of a tiny hollow fallback box receives coverage
/// or its border disappears. The box center lies on a pixel center.
#[test]
fn minified_fields_leave_empty_samples_transparent() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let font = Font::from_bytes(font_fixture!("latin-cff.otf")).unwrap();
  let layout = TextLayoutBuilder::new(&FontFamily::new(&font), 2.0)
    .build("漢")
    .unwrap();
  assert_eq!(layout.missing_ranges().len(), 1);
  let draw =
    TextDraw::screen(&layout, [9.5, 9.5]).with_technique(TextTechnique::Sdf);
  assert!(!renderer.try_render(list(0, draw)).unwrap());
  let image = pixels(&renderer, 0);
  let alpha = |column: usize| image[4 * (10 * 256 + column) + 3];
  assert!(alpha(9) > 0);
  assert_eq!(alpha(10), 0);
}
