//! Exercise live queue transfers and pass state before public dispatch.

use lambda_platform::wgpu::command::CommandEncoder;

use super::*;
use crate::{
  render::{
    color_attachments::RenderColorAttachments,
    encoder::{
      new_render_pass_encoder_for_tests,
      RenderPassDestinationInfo,
    },
    gpu::create_test_gpu,
    pipeline::{
      CullingMode,
      RenderPipeline,
      RenderPipelineBuilder,
    },
    render_pass::RenderPassBuilder,
    shader::{
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    text::{
      prepare::BatchInput,
      State,
      TextBatch,
      TextDraw,
      TextTechnique,
    },
    texture::{
      DepthFormat,
      TextureBuilder,
      TextureFormat,
    },
    viewport::{
      Viewport,
      ViewportBuilder,
    },
  },
  text::{
    Font,
    FontFamily,
    TextLayout,
    TextLayoutBuilder,
  },
};

/// Reference comparisons use linear channels without transfer conversion.
const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;

/// Builds a label whose ink can be positioned by its baseline.
///
/// # Arguments
/// - `source` - Visible characters in the pinned Latin face.
/// - `size` - Logical pixels per em.
///
/// # Returns
/// An immutable shaped fixture.
///
/// # Panics
/// Fails if the pinned font or shaping is unavailable.
fn label(source: &str, size: f32) -> TextLayout {
  let font = Font::from_bytes(font_fixture!("latin-variable.ttf")).unwrap();
  return TextLayoutBuilder::new(&FontFamily::new(&font), size)
    .build(source)
    .unwrap();
}

/// Plans one batch with a target-relative viewport and matching scissor.
///
/// # Arguments
/// - `command` - Command index within the list.
/// - `viewport` - Rectangle used both for the view and its initial scissor.
/// - `batch` - Snapshot to prepare.
///
/// # Returns
/// An input for the shared square target.
fn input<'list>(
  command: usize,
  viewport: &'list Viewport,
  batch: &'list TextBatch,
) -> BatchInput<'list> {
  return BatchInput {
    command,
    target: [256, 256],
    viewport,
    scissor: viewport.into(),
    batch,
  };
}

/// Uploads a list and reads back the result of the supplied encoding steps.
///
/// # Arguments
/// - `graphics` - Owning device and queue.
/// - `storage` - Validated list with pinned glyphs.
/// - `encode` - Test commands to issue inside the color pass.
///
/// # Returns
/// Tightly packed linear color values in top-down order.
///
/// # Panics
/// Fails on rejected commands, transfers, submission or mapping.
fn render(
  graphics: &Gpu,
  storage: &mut Preparation,
  encode: impl FnOnce(&Preparation, &RenderPass, &mut RenderPassEncoder<'_>),
) -> Vec<u8> {
  let pass = RenderPassBuilder::new().with_clear_color([0.0; 4]).build(
    graphics,
    COLOR,
    DepthFormat::Depth32Float,
  );
  let target = Target::new(&pass, COLOR, None).unwrap();
  storage.upload(graphics, |_| Ok((&pass, target))).unwrap();
  let resolve = TextureBuilder::new_2d(COLOR)
    .with_size(256, 256)
    .for_render_target()
    .build(graphics)
    .unwrap();
  let mut encoder =
    CommandEncoder::new(graphics.platform(), Some("text-batch"));
  let mut attachments = RenderColorAttachments::for_offscreen_pass(
    true,
    1,
    None,
    resolve.view_ref(),
  );
  {
    let mut active = new_render_pass_encoder_for_tests(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [256, 256],
        color_format: Some(COLOR),
        depth_format: None,
      },
      &mut attachments,
      None,
    );
    encode(storage, &pass, &mut active);
  }
  let accepted = graphics.platform().submit([encoder.finish()]);
  storage.complete(accepted);
  assert!(accepted);
  return resolve
    .platform_texture()
    .read_rgba8(graphics.platform())
    .unwrap();
}

/// Checks adjacent batching, source-over order and distinct view ranges.
///
/// # Panics
/// Fails on incorrect draw counts, dirty warm pages, mismatched tints,
/// a missing view or stale data after replacing the instance stream.
#[test]
fn combines_only_adjacent_compatible_draws_and_reuses_warm_storage() {
  let Some(graphics) = create_test_gpu("text-runs") else {
    return;
  };
  let mut state = State::default();
  let storage = state.prepare(graphics.platform().text_limits()).unwrap();
  let left = ViewportBuilder::new().build(128, 128);
  let right = ViewportBuilder::new()
    .with_coordinates(128, 0)
    .build(128, 128);
  let layout = label("A", 80.0);
  let mut first = TextBatch::new();
  let red =
    TextDraw::screen(&layout, [8.0, 0.0]).with_tint([1.0, 0.0, 0.0, 0.5]);
  first.push(red.clone());
  storage.plan([input(1, &left, &first)]).unwrap();
  let reference = render(&graphics, storage, |storage, _, encoder| {
    encoder.set_viewport_and_scissor(&left).unwrap();
    assert_eq!(storage.encode(encoder, 1, &(&left).into()).unwrap(), 1);
  });
  assert!(reference
    .as_chunks::<4>()
    .0
    .iter()
    .any(|pixel| pixel[0] >= 127));

  first.push(red.clone().with_tint([0.0, 0.0, 1.0, 0.5]));
  let mut second = TextBatch::new();
  second.push(
    TextDraw::screen(&layout, [136.0, 0.0]).with_tint([0.0, 1.0, 0.0, 1.0]),
  );
  for _ in 0..2 {
    storage
      .plan([input(1, &left, &first), input(3, &right, &second)])
      .unwrap();
    assert!(storage.atlas.misses().is_empty());
    let pixels = render(&graphics, storage, |storage, _, encoder| {
      assert_eq!(storage.attempted_writes, 0);
      assert_eq!(storage.runs[0].instances, 0..2);
      assert_eq!(storage.runs[1].instances, 2..3);
      encoder.set_viewport_and_scissor(&left).unwrap();
      assert_eq!(storage.encode(encoder, 1, &(&left).into()).unwrap(), 1);
      encoder.set_viewport_and_scissor(&right).unwrap();
      assert_eq!(storage.encode(encoder, 3, &(&right).into()).unwrap(), 1);
    });
    // Interior half-opacity red then blue yields (1/4, 0, 1/2, 3/4).
    // Allow one byte for each of the two blend quantizations.
    for (index, sample) in reference.as_chunks::<4>().0.iter().enumerate() {
      if sample[0] < 127 {
        continue;
      }
      let colors = pixels.as_chunks::<4>().0;
      for (actual, expected) in colors[index].into_iter().zip([64, 0, 128, 191])
      {
        assert!(actual.abs_diff(expected) <= 2);
      }
      assert!(colors[index + 128][1] >= 252);
      assert_eq!(colors[index + 128][0], 0);
    }
  }

  let cropped = ViewportBuilder::new().build(34, 128);
  first.push(red.clone().with_technique(TextTechnique::Sdf));
  first.push(red.clone().with_clip(&cropped));
  first.push(red);
  storage.plan([input(1, &left, &first)]).unwrap();
  assert_eq!(storage.atlas.misses().len(), 1);
  let pixels = render(&graphics, storage, |storage, _, encoder| {
    encoder.set_viewport_and_scissor(&left).unwrap();
    assert_eq!(storage.encode(encoder, 1, &(&left).into()).unwrap(), 4);
    let resources = storage.resources.as_ref().unwrap();
    assert_eq!(resources.pages.len(), 1);
    let slot = storage.atlas.slot(storage.atlas.misses()[0].key).unwrap();
    let [width, height] = slot.size();
    let rows = resources.staging.chunks_exact(width as usize);
    assert_eq!(rows.len(), height as usize);
    for (index, row) in rows.enumerate() {
      assert_eq!(row[0], 0);
      assert_eq!(row[row.len() - 1], 0);
      if index == 0 || index + 1 == height as usize {
        assert!(row.iter().all(|value| *value == 0));
      }
    }
  });
  assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 240));
}

/// Verifies that two large glyphs force a page switch and a return.
///
/// # Panics
/// Fails if the original order changes, a miss repeats or a page is stale.
#[test]
fn keeps_page_switches_in_order() {
  let Some(graphics) = create_test_gpu("text-pages") else {
    return;
  };
  let mut state = State::new(2 * 1024 * 1024, 3);
  let storage = state.prepare(graphics.platform().text_limits()).unwrap();
  let viewport = ViewportBuilder::new().build(256, 256);
  let mut batch = TextBatch::new();
  let first = label("A", 1100.0);
  let second = label("B", 1100.0);
  let origin = [-200.0, 480.0 - first.lines()[0].baseline];
  for layout in [&first, &second, &first] {
    batch.push(TextDraw::screen(layout, origin));
  }
  let mut reference = None;
  for misses in [2, 0] {
    storage.plan([input(1, &viewport, &batch)]).unwrap();
    assert_eq!(storage.atlas.misses().len(), misses);
    let pages: Vec<_> = storage.runs.iter().map(|run| run.page).collect();
    assert_eq!(pages, [0, 1, 0]);
    let pixels = render(&graphics, storage, |storage, _, encoder| {
      encoder.set_viewport_and_scissor(&viewport).unwrap();
      assert_eq!(storage.encode(encoder, 1, &(&viewport).into()).unwrap(), 3);
    });
    assert!(pixels.contains(&255));
    if let Some(previous) = &reference {
      assert_eq!(&pixels, previous);
    }
    reference = Some(pixels);
  }
}

/// Builds a conventional pipeline controlled by four immediate words.
///
/// # Arguments
/// - `graphics` - Owning device.
/// - `pass` - Active single-sample color pass.
///
/// # Returns
/// A fullscreen triangle writing immediate values as linear color bytes.
///
/// # Panics
/// Fails if the fixture shaders do not compile.
fn conventional(graphics: &Gpu, pass: &RenderPass) -> RenderPipeline {
  let mut compiler = ShaderBuilder::new();
  let vertex = compiler
    .try_build(VirtualShader::Source {
      source: "#version 450
      void main() {
        vec2 corner = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
        gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);
      }"
      .into(),
      kind: ShaderKind::Vertex,
      name: "ordinary.vert".into(),
      entry_point: "main".into(),
    })
    .unwrap();
  let fragment = compiler
    .try_build(VirtualShader::Source {
      source: "#version 450
      layout(push_constant) uniform Immediates { uvec4 color; } data;
      layout(location = 0) out vec4 output_color;
      void main() { output_color = vec4(data.color) / 255.0; }"
        .into(),
      kind: ShaderKind::Fragment,
      name: "ordinary.frag".into(),
      entry_point: "main".into(),
    })
    .unwrap();
  return RenderPipelineBuilder::new()
    .with_culling(CullingMode::None)
    .with_immediate_data(16)
    .build(
      graphics,
      COLOR,
      DepthFormat::Depth32Float,
      pass,
      &vertex,
      Some(&fragment),
    );
}

/// Verifies empty batches preserve bindings and ink forces a fresh layout.
///
/// # Panics
/// Fails on a lost immediate, stale channel, leaked clip or missing draw.
#[test]
fn restores_scissor_and_resets_immediates_only_after_ink() {
  let Some(graphics) = create_test_gpu("text-rebind") else {
    return;
  };
  let mut state = State::default();
  let storage = state.prepare(graphics.platform().text_limits()).unwrap();
  let viewport = ViewportBuilder::new()
    .with_coordinates(8, 4)
    .build(128, 128);
  let early = ViewportBuilder::new().with_coordinates(10, 8).build(8, 80);
  let later = ViewportBuilder::new().with_coordinates(24, 8).build(96, 80);
  let clip = ViewportBuilder::new().with_coordinates(40, 8).build(16, 80);
  let mut batch = TextBatch::new();
  batch.push(TextDraw::screen(&label("A", 64.0), [30.0, 0.0]).with_clip(&clip));
  let empty = TextBatch::new();
  storage
    .plan([
      input(2, &viewport, &empty),
      BatchInput {
        scissor: (&later).into(),
        ..input(5, &viewport, &batch)
      },
    ])
    .unwrap();
  let pixels = render(&graphics, storage, |storage, pass, encoder| {
    let pipeline = conventional(&graphics, pass);
    encoder.set_viewport_and_scissor(&viewport).unwrap();
    encoder.set_scissor(&(&early).into()).unwrap();
    encoder.set_pipeline(&pipeline).unwrap();
    encoder.set_immediates(0, &255_u32.to_ne_bytes());
    encoder.set_immediates(12, &255_u32.to_ne_bytes());
    assert_eq!(storage.encode(encoder, 2, &(&early).into()).unwrap(), 0);
    encoder.draw(0..3, 0..1).unwrap();

    encoder.set_scissor(&(&later).into()).unwrap();
    assert_eq!(storage.encode(encoder, 5, &(&later).into()).unwrap(), 1);
    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    assert!(matches!(
      encoder.draw(0..3, 0..1),
      Err(RenderPassError::NoPipeline(_))
    ));
    encoder.set_pipeline(&pipeline).unwrap();
    encoder.set_immediates(4, &255_u32.to_ne_bytes());
    encoder.set_immediates(12, &255_u32.to_ne_bytes());
    encoder.draw(0..3, 0..1).unwrap();
  });

  let colors = pixels.as_chunks::<4>().0;
  for (column, expected) in [
    (9, [0; 4]),
    (10, [255, 0, 0, 255]),
    (18, [0; 4]),
    (24, [0, 255, 0, 255]),
    (48, [0, 255, 0, 255]),
    (119, [0, 255, 0, 255]),
    (120, [0; 4]),
  ] {
    assert_eq!(colors[32 * 256 + column], expected);
  }
}

/// Reads back the panel, text intersection and restored caller clip.
///
/// # Panics
/// Fails on a stale mapping, leaked clip, missing ink or rejected list.
#[test]
fn viewport_panel_pixels_and_text() {
  use super::super::submission::tests::{
    context,
    pixels,
  };
  use crate::render::{
    command::{
      RenderCommand::*,
      RenderDestination,
    },
    targets::offscreen::OffscreenTargetBuilder,
  };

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
  let draw =
    |renderer: &mut crate::render::RenderContext,
     mut list: Vec<crate::render::command::RenderCommand>| {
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
  let mut batch = TextBatch::new();
  batch.push(
    TextDraw::screen(&label("A", 96.0), [478.0, 120.0]).with_clip(&local),
  );
  commands.push(DrawText { batch });
  commands.push(EndRenderPass);
  renderer.prepare_text(&commands).unwrap();
  let clip = renderer.text.storage.as_ref().unwrap().runs[0].clip;
  assert_eq!((clip.start, clip.end), ([500, 100], [514, 300]));
  renderer.text.submitted(false);
  renderer.flush_uploads().unwrap();
  renderer.try_render(commands.clone()).unwrap();
  let image = pixels(&renderer, 0);
  let mut ink = 0;
  for (index, pixel) in image.as_chunks::<4>().0.iter().enumerate() {
    if pixel[3] > 0 {
      assert!(
        (500..514).contains(&(index % 800))
          && (100..300).contains(&(index / 800))
      );
      ink += 1;
    }
  }
  assert!(ink > 0);

  commands.pop();
  let image = draw(&mut renderer, commands);
  assert_eq!(
    [499, 500, 699, 700].map(|x| sample(&image, x)),
    [0, 255, 255, 0]
  );
}

/// A growing label reuses storage and stops at a non-power-of-two budget.
///
/// # Panics
/// Fails if a stream upload fails or a smaller submission shrinks capacity.
#[test]
fn grows_instance_capacity_geometrically_within_the_limit() {
  let Some(graphics) = create_test_gpu("text-growth") else {
    return;
  };
  let mut resources = Resources::new(&graphics).unwrap();
  let instances = [[[0.0; 3]; 5]; 12];
  for (count, capacity) in [
    (1, 1),
    (2, 2),
    (3, 4),
    (4, 4),
    (5, 8),
    (7, 8),
    (9, 11),
    (11, 11),
    (2, 11),
  ] {
    resources
      .stream(&graphics, &instances[..count], 11)
      .unwrap();
    let buffer = resources.instances.as_ref().unwrap();
    assert_eq!(buffer.raw().size(), capacity * size_of::<Instance>() as u64);
  }
  assert!(resources.stream(&graphics, &instances, 11).is_err());
}
