//! Compare device output against a CPU sampler at known pixel centers.
//!
//! A dyadic scale gives exact bilinear weights. Allow one R8 rounding
//! unit at the sampler and one at the output. The field slope amplifies
//! sample error by 16 times the scale, then half opacity halves the error.
//! Outside the quad require exact transparent black.

use lambda_platform::{
  text::{
    bitmap::{
      GlyphImage,
      RasterGlyph,
    },
    font::FontFace,
  },
  wgpu::command::CommandEncoder,
};

use super::*;
use crate::render::{
  buffer::{
    BufferBuilder,
    BufferType,
    Usage,
  },
  color_attachments::RenderColorAttachments,
  encoder::{
    new_render_pass_encoder_for_tests,
    RenderPassDestinationInfo,
  },
  gpu::create_test_gpu,
  render_pass::RenderPassBuilder,
  texture::{
    ColorAttachmentTextureBuilder,
    DepthTextureBuilder,
    TextureBuilder,
  },
  viewport::ViewportBuilder,
};

/// Physical width and height of the linear reference target.
const EDGE: u32 = 256;
/// Destination format leaves color components in linear space.
const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;
/// Exercise both depth and stencil in the same attachment.
const DEPTH: DepthFormat = DepthFormat::Depth24PlusStencil8;

/// Builds an independent test of the depth and stencil clear values.
///
/// A fragment at depth 0.5 must pass against 1.0, but would fail if the
/// text had written 0.0. Only the original stencil reference passes.
///
/// # Arguments
/// - `graphics` - Device owning the pass.
/// - `pass` - Active multisampled color and depth pass.
///
/// # Returns
/// A fullscreen opaque green pipeline with both tests enabled.
///
/// # Panics
/// Fails the test if either probe shader fails to compile.
fn probe(graphics: &Gpu, pass: &RenderPass) -> RenderPipeline {
  let mut compiler = ShaderBuilder::new();
  let vertex = compiler
    .try_build(VirtualShader::Source {
      source: "#version 450
      void main() {
        vec2 corner = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
        gl_Position = vec4(corner * 2.0 - 1.0, 0.5, 1.0);
      }"
      .into(),
      kind: ShaderKind::Vertex,
      name: "text-probe.vert".into(),
      entry_point: "main".into(),
    })
    .unwrap();
  let fragment = compiler
    .try_build(VirtualShader::Source {
      source: "#version 450
      layout(location = 0) out vec4 color;
      void main() { color = vec4(0.0, 1.0, 0.0, 1.0); }"
        .into(),
      kind: ShaderKind::Fragment,
      name: "text-probe.frag".into(),
      entry_point: "main".into(),
    })
    .unwrap();
  let face = StencilFaceState {
    compare: CompareFunction::Equal,
    fail_op: StencilOperation::Keep,
    depth_fail_op: StencilOperation::Keep,
    pass_op: StencilOperation::Keep,
  };
  return RenderPipelineBuilder::new()
    .with_culling(CullingMode::None)
    .with_multi_sample(pass.sample_count())
    .with_depth_format(DEPTH)
    .with_depth_compare(CompareFunction::Less)
    .with_depth_write(false)
    .with_stencil(StencilState {
      front: face,
      back: face,
      read_mask: 255,
      write_mask: 0,
    })
    .build(graphics, COLOR, DEPTH, pass, &vertex, Some(&fragment));
}

/// Draws one glyph at a fixed offset with half opacity and a known tint.
///
/// # Arguments
/// - `graphics` - Device used for rendering and synchronous verification.
/// - `pipelines` - Cache shared across techniques and sizes.
/// - `image` - Unpadded red-channel samples for one glyph.
/// - `scale` - Output pixels per source texel.
/// - `field` - True for signed distances, false for linear coverage.
/// - `check_depth` - Enable four samples, depth, stencil and the probe.
///
/// # Returns
/// Resolved, tightly packed linear color bytes.
///
/// # Panics
/// Fails on resource, pipeline, command, submission or readback errors.
fn render(
  graphics: &Gpu,
  pipelines: &mut Pipelines,
  image: &GlyphImage,
  scale: f32,
  field: bool,
  check_depth: bool,
) -> Vec<u8> {
  let samples = if check_depth { 4 } else { 1 };
  let mut builder = RenderPassBuilder::new()
    .with_clear_color([0.0; 4])
    .with_multi_sample(samples);
  if check_depth {
    builder = builder.with_depth_clear(1.0).with_stencil_clear(7);
  }
  let pass = builder.build(graphics, COLOR, DEPTH);
  assert_eq!(pass.sample_count(), samples);
  let depth_format = check_depth.then_some(DEPTH);
  let target = Target::new(&pass, COLOR, depth_format).unwrap();
  let index = pipelines.ensure(graphics, &pass, target);
  let pipeline = pipelines.get(index).unwrap();
  let (page, binding) = pipelines.page(graphics).unwrap();

  // Surround the clear gutter with opaque neighbors on every side.
  let [width, height] = image.bounds.size;
  let pitch = (width + 4) as usize;
  let mut pixels = vec![255; pitch * (height + 4) as usize];
  for row in pixels
    .chunks_exact_mut(pitch)
    .skip(1)
    .take(height as usize + 2)
  {
    row[1..pitch - 1].fill(0);
  }
  for (row, values) in image.pixels.chunks_exact(width as usize).enumerate() {
    let start = (row + 2) * pitch + 2;
    pixels[start..start + values.len()].copy_from_slice(values);
  }
  page
    .platform_texture()
    .write_text_region(
      graphics.platform(),
      [14, 30],
      [width + 4, height + 4],
      &pixels,
    )
    .unwrap();

  let unit = 2.0 / EDGE as f32;
  let instance: Instance = [
    [-1.0 + 8.0 * unit, width as f32 * scale * unit, 0.0],
    [1.0 - 8.0 * unit, 0.0, -(height as f32) * scale * unit],
    [16.0 / 1024.0, 32.0 / 1024.0, width as f32 / 1024.0],
    [height as f32 / 1024.0, 0.5, if field { 1.0 } else { 0.0 }],
    [1.0, 0.5, 0.25],
  ];
  let instances = BufferBuilder::new()
    .with_buffer_type(BufferType::Vertex)
    .with_usage(Usage::VERTEX)
    .build(graphics, vec![instance])
    .unwrap();
  let resolve = TextureBuilder::new_2d(COLOR)
    .with_size(EDGE, EDGE)
    .for_render_target()
    .build(graphics)
    .unwrap();
  let multisampled = check_depth.then(|| {
    ColorAttachmentTextureBuilder::new(COLOR)
      .with_size(EDGE, EDGE)
      .with_sample_count(samples)
      .build(graphics)
  });
  let depth = check_depth.then(|| {
    DepthTextureBuilder::new()
      .with_size(EDGE, EDGE)
      .with_format(DEPTH)
      .with_sample_count(samples)
      .build(graphics)
  });
  let mut encoder = CommandEncoder::new(graphics.platform(), Some("text"));
  let mut attachments = RenderColorAttachments::for_offscreen_pass(
    true,
    samples,
    multisampled.as_ref().map(|view| view.view_ref()),
    resolve.view_ref(),
  );
  {
    let mut active = new_render_pass_encoder_for_tests(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [EDGE, EDGE],
        color_format: Some(COLOR),
        depth_format,
      },
      &mut attachments,
      depth.as_ref(),
    );
    active.set_pipeline(pipeline).unwrap();
    active.set_vertex_buffer(0, &instances);
    active
      .set_bind_group(
        0,
        &binding,
        &[],
        graphics.limit_min_uniform_buffer_offset_alignment(),
      )
      .unwrap();
    active.draw(0..6, 0..1).unwrap();
    if check_depth {
      active.set_pipeline(&probe(graphics, &pass)).unwrap();
      active.set_stencil_reference(7);
      let bounds = ViewportBuilder::new().build(32, EDGE);
      active.set_scissor(&(&bounds).into()).unwrap();
      active.draw(0..3, 0..1).unwrap();
    }
  }
  assert!(graphics.platform().submit([encoder.finish()]));
  return resolve
    .platform_texture()
    .read_rgba8(graphics.platform())
    .unwrap();
}

/// Integrates the four nearest texels using a clear border.
///
/// # Arguments
/// - `image` - Original samples before atlas packing.
/// - `position` - Position in texels relative to the top left edge.
///
/// # Returns
/// A linear value in the closed interval from zero to one.
///
/// # Panics
/// Fails on inconsistent fixture dimensions.
fn filtered(image: &GlyphImage, position: [f64; 2]) -> f64 {
  let [width, height] = image.bounds.size;
  let [horizontal, vertical] = position.map(|value| value - 0.5);
  let left = horizontal.floor() as i32;
  let top = vertical.floor() as i32;
  let mut value = 0.0;
  for row in top..=top + 1 {
    for column in left..=left + 1 {
      if (row as u32) < height && (column as u32) < width {
        let index = row as usize * width as usize + column as usize;
        let weight = (1.0 - (horizontal - f64::from(column)).abs())
          * (1.0 - (vertical - f64::from(row)).abs());
        value += weight * f64::from(image.pixels[index]) / 255.0;
      }
    }
  }
  return value;
}

/// Checks all channels, including transparent areas and the padded edges.
///
/// # Arguments
/// - `image` - Source mask or field.
/// - `output` - Resolved color attachment.
/// - `scale` - Physical pixels per source texel.
/// - `field` - True to reconstruct distance coverage.
/// - `check_depth` - Expect opaque green in the probe scissor.
///
/// # Panics
/// Fails on any misplaced pixel or channel outside the declared bounds.
fn compare(
  image: &GlyphImage,
  output: &[u8],
  scale: f32,
  field: bool,
  check_depth: bool,
) {
  let scale = f64::from(scale);
  let tolerance = if field { 1 + (8.0 * scale) as u8 } else { 2 };
  let [width, height] = image.bounds.size.map(f64::from);
  assert_eq!(output.len(), (EDGE * EDGE * 4) as usize);
  let mut ink = 0;
  for (index, &pixel) in output.as_chunks::<4>().0.iter().enumerate() {
    let column = index % EDGE as usize;
    let row = index / EDGE as usize;
    if check_depth && column < 32 {
      assert_eq!(pixel, [0, 255, 0, 255]);
      continue;
    }

    let position =
      [column, row].map(|value| (value as f64 + 0.5 - 8.0) / scale);
    if position[0] < 0.0
      || position[1] < 0.0
      || position[0] >= width
      || position[1] >= height
    {
      assert_eq!(pixel, [0; 4], "outside quad at {column}, {row}");
      continue;
    }
    let sample = filtered(image, position);
    let coverage = if field {
      (0.5 + (sample - 0.5) * 16.0 * scale).clamp(0.0, 1.0)
    } else {
      sample
    };
    let expected = [1.0, 0.5, 0.25, 1.0]
      .map(|color| (color * 0.5 * coverage * 255.0).round() as u8);
    assert!(
      pixel.iter().zip(expected).all(|(actual, channel)| actual.abs_diff(channel) <= tolerance),
      "field={field}, scale={scale} at {column}, {row}: {pixel:?} vs {expected:?}"
    );
    ink += usize::from(pixel[3] > 32);
  }
  assert!(ink > 0);
}

/// Verifies accented and narrow glyphs at three scales with one pipeline.
///
/// # Panics
/// Fails on missing fixtures, invalid shaders or incorrect rendered pixels.
#[test]
fn masks_and_fields_match_independent_sampling() {
  let Some(graphics) = create_test_gpu("text-sampling") else {
    return;
  };
  let mut pipelines = Pipelines::new(&graphics).unwrap();
  let face =
    FontFace::from_bytes(font_fixture!("latin-variable.ttf").to_vec()).unwrap();
  for character in ['é', 'i', 'A'] {
    let source = RasterGlyph::Face {
      face: &face,
      index: face.glyph_index(character).unwrap(),
    };
    for field in [false, true] {
      let image = if field {
        source.distance_field()
      } else {
        source.rasterize(64)
      }
      .unwrap()
      .unwrap();
      for scale in [0.5, 1.0, 2.0] {
        let pixels =
          render(&graphics, &mut pipelines, &image, scale, field, false);
        compare(&image, &pixels, scale, field, false);
      }
    }
  }
  assert_eq!(pipelines.entries.len(), 1);
}

/// Verifies multisample resolution and preservation of depth and stencil.
///
/// # Panics
/// Fails if either plane changes, blending is incorrect or the probe fails.
#[test]
fn text_preserves_depth_and_stencil() {
  let Some(graphics) = create_test_gpu("text-planes") else {
    return;
  };
  let mut pipelines = Pipelines::new(&graphics).unwrap();
  let image = RasterGlyph::MissingBox.rasterize(64).unwrap().unwrap();
  let pixels = render(&graphics, &mut pipelines, &image, 1.0, false, true);
  compare(&image, &pixels, 1.0, false, true);
  let pass = RenderPassBuilder::new()
    .without_color()
    .build(&graphics, COLOR, DEPTH);
  assert!(Target::new(&pass, COLOR, None).is_err());
  let pass = RenderPassBuilder::new()
    .with_stencil_clear(0)
    .build(&graphics, COLOR, DEPTH);
  assert!(Target::new(&pass, COLOR, Some(DepthFormat::Depth32Float)).is_err());
}
