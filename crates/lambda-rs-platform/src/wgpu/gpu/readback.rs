//! Check the colors that reach offscreen attachments through Lambda passes.

use super::{
  Gpu,
  GpuBuildError,
  GpuBuilder,
};
use crate::{
  shader::{
    ShaderCompilerBuilder,
    ShaderKind,
    VirtualShader,
  },
  wgpu::{
    command::CommandEncoder,
    instance::InstanceBuilder,
    pipeline::{
      CullingMode,
      ImmediateDataRange,
      PipelineLayoutBuilder,
      RenderPipelineBuilder,
      ShaderModule,
    },
    render_pass::{
      RenderColorAttachments,
      RenderPassBuilder,
    },
    texture::{
      TextureBuilder,
      TextureFormat,
      TextureUsages,
    },
  },
};

/// Copy one aligned row of 64 RGBA8 pixels and map the staging buffer.
///
/// # Arguments
/// - `graphics` - Device and queue that submitted the draw.
/// - `texture` - Copy source containing at least 64 pixels in its first row.
/// - `staging` - Unmapped readback buffer with room for the row at `offset`.
/// - `offset` - Byte offset of the row, after any timestamp data.
///
/// # Returns
/// A view of the entire buffer, including any prefix. Drop the view before
/// unmapping the buffer.
///
/// # Panics
/// Fails on rejected submission, polling timeout or mapping failure.
pub(super) fn map_color_row(
  graphics: &Gpu,
  texture: &wgpu::Texture,
  staging: &wgpu::Buffer,
  offset: u64,
) -> wgpu::BufferView {
  let device = graphics.device();
  let mut encoder = device.create_command_encoder(&Default::default());
  encoder.copy_texture_to_buffer(
    texture.as_image_copy(),
    wgpu::TexelCopyBufferInfo {
      buffer: staging,
      layout: wgpu::TexelCopyBufferLayout {
        offset,
        bytes_per_row: Some(256),
        rows_per_image: Some(1),
      },
    },
    wgpu::Extent3d {
      width: 64,
      height: 1,
      depth_or_array_layers: 1,
    },
  );
  assert!(graphics.submit_raw([encoder.finish()]));
  return map_submitted_buffer(graphics, staging);
}

/// Maps a submitted copy after bounded device polling.
///
/// # Arguments
/// - `graphics` - Device that owns the staging buffer.
/// - `staging` - Unmapped readback buffer with an accepted copy submission.
///
/// # Returns
/// A mapped view of the entire buffer. Drop the view before unmapping.
///
/// # Panics
/// Fails the test on a polling timeout, failed callback or mapping error.
fn map_submitted_buffer(
  graphics: &Gpu,
  staging: &wgpu::Buffer,
) -> wgpu::BufferView {
  let device = graphics.device();
  let (sender, receiver) = std::sync::mpsc::channel();
  staging.map_async(wgpu::MapMode::Read, .., move |result| {
    sender.send(result).unwrap()
  });
  device
    .poll(wgpu::PollType::Wait {
      submission_index: None,
      timeout: Some(std::time::Duration::from_secs(15)),
    })
    .unwrap();
  receiver
    .recv_timeout(std::time::Duration::from_secs(2))
    .unwrap()
    .unwrap();

  return staging.get_mapped_range(..).unwrap();
}

/// Check partial immediate writes across pipeline and layout changes.
///
/// Each scissored draw covers a different part of one row. White clear
/// pixels distinguish an omitted draw from a correctly reset layout.
///
/// # Panics
/// Fails if a required adapter is missing, the device cannot render or
/// the readback shows lost writes, stale data or a skipped draw.
#[test]
fn immediate_writes_follow_the_bound_layout() {
  let instance = InstanceBuilder::new().build();
  let graphics = match GpuBuilder::new().build(&instance, None) {
    Ok(graphics) => graphics,
    Err(GpuBuildError::AdapterUnavailable)
      if !matches!(
        std::env::var("LAMBDA_REQUIRE_GPU_ADAPTER").as_deref(),
        Ok("1" | "true" | "TRUE")
      ) =>
    {
      eprintln!("Skipping immediate readback without a GPU adapter");
      return;
    }
    Err(error) => panic!("Cannot create immediate test device: {error:?}"),
  };

  let mut compiler = ShaderCompilerBuilder::new().build();
  let mut compile = |kind, source: &str| {
    let binary = compiler.compile_into_binary(&VirtualShader::Source {
      kind,
      source: source.into(),
      name: "immediate-readback".into(),
      entry_point: "main".into(),
    });
    return ShaderModule::from_spirv(&graphics, &binary, None);
  };
  let vertex = compile(
    ShaderKind::Vertex,
    r#"#version 450
    void main() {
      vec2 positions[3] = vec2[3](vec2(-1, -1), vec2(3, -1), vec2(-1, 3));
      gl_Position = vec4(positions[gl_VertexIndex], 0, 1);
    }"#,
  );
  let fragment = compile(
    ShaderKind::Fragment,
    r#"#version 450
    layout(push_constant) uniform Immediates { uvec4 color; } data;
    layout(location = 0) out vec4 output_color;
    void main() { output_color = vec4(data.color) / 255.0; }"#,
  );

  let format = TextureFormat::RGBA8_UNORM;
  let make_layout = || {
    return PipelineLayoutBuilder::new()
      .with_immediate_data_ranges(vec![ImmediateDataRange { range: 0..16 }])
      .build(&graphics);
  };
  let make_pipeline = |layout| {
    return RenderPipelineBuilder::new()
      .with_layout(layout)
      .with_color_target(format)
      .with_cull_mode(CullingMode::None)
      .build(&graphics, &vertex, Some(&fragment));
  };
  let layout = make_layout();
  let original = make_pipeline(&layout);
  let shared = make_pipeline(&layout);

  // Equal size alone must not make two separately built layouts identical.
  let other_layout = make_layout();
  let different = make_pipeline(&other_layout);

  let target = TextureBuilder::new_2d(format)
    .with_size(64, 1)
    .with_usage(TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC)
    .build(&graphics)
    .unwrap();
  let mut encoder = CommandEncoder::new(&graphics, None);
  {
    let mut attachments = RenderColorAttachments::new();
    attachments.push_color(target.view_ref());
    let mut pass = RenderPassBuilder::new().with_clear_color([1.0; 4]).build(
      &mut encoder,
      &mut attachments,
      None,
      None,
      None,
      None,
    );

    pass.set_pipeline(&original);
    pass.set_immediates(0, &31_u32.to_ne_bytes());
    pass.set_immediates(8, &173_u32.to_ne_bytes());
    pass.set_pipeline(&original);
    pass.set_scissor_rect(0, 0, 16, 1);
    pass.draw(0..3, 0..1);

    pass.set_pipeline(&shared);
    pass.set_immediates(4, &97_u32.to_ne_bytes());
    pass.set_scissor_rect(16, 0, 16, 1);
    pass.draw(0..3, 0..1);

    pass.set_pipeline(&different);
    pass.set_scissor_rect(32, 0, 16, 1);
    pass.draw(0..3, 0..1);

    pass.set_immediates(12, &211_u32.to_ne_bytes());
    pass.set_pipeline(&original);
    pass.set_immediates(0, &53_u32.to_ne_bytes());
    pass.set_scissor_rect(48, 0, 16, 1);
    pass.draw(0..3, 0..1);
  }
  assert!(graphics.submit([encoder.finish()]));

  let staging = graphics.device().create_buffer(&wgpu::BufferDescriptor {
    label: Some("immediate readback"),
    size: 256,
    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
    mapped_at_creation: false,
  });
  let row = map_color_row(&graphics, target.raw(), &staging, 0);
  let expected = [
    ("same pipeline", [31, 0, 173, 0]),
    ("shared layout", [31, 97, 173, 0]),
    ("different layout", [0; 4]),
    ("return to original layout", [53, 0, 0, 0]),
  ];
  assert_eq!(row.len(), 256);
  for (index, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
    let (binding, color) = expected[index / 16];
    assert_eq!(*pixel, color, "{binding}, pixel {index}");
  }

  drop(row);
  staging.unmap();
}

/// Compares tightly packed single-channel queue writes with aligned buffer
/// copies, checking every neighboring texel in the readback region.
///
/// # Panics
/// Fails if a required adapter is unavailable, validation accepts a bad
/// region, transfers lose their pending state or any readback byte differs.
#[cfg(feature = "text-rasterization")]
#[test]
fn text_atlas_upload_preserves_gutters_and_tracks_transfers() {
  use crate::wgpu::texture::Texture;

  let instance = InstanceBuilder::new().build();
  let graphics = match GpuBuilder::new().build(&instance, None) {
    Ok(graphics) => graphics,
    Err(GpuBuildError::AdapterUnavailable)
      if !matches!(
        std::env::var("LAMBDA_REQUIRE_GPU_ADAPTER").as_deref(),
        Ok("1" | "true" | "TRUE")
      ) =>
    {
      eprintln!("Skipping atlas readback without a GPU adapter");
      return;
    }
    Err(error) => panic!("Cannot create atlas test device: {error:?}"),
  };
  let adapter = graphics.adapter().get_info();
  eprintln!(
    "Atlas readback on {} via {:?}",
    adapter.name, adapter.backend
  );
  let page = Texture::text_atlas_page(&graphics).unwrap();
  assert_eq!(page.raw().width(), 1024);
  assert_eq!(page.raw().height(), 1024);
  assert_eq!(page.raw().format(), wgpu::TextureFormat::R8Unorm);
  assert!(!graphics.try_flush_pending_uploads().unwrap());

  let pixels: Vec<u8> = (1..=39).collect();
  let neighbor = [199; 39];
  page
    .write_text_region(&graphics, [16, 1], [13, 3], &neighbor)
    .unwrap();
  page
    .write_text_region(&graphics, [1, 1], [13, 3], &pixels)
    .unwrap();
  page
    .write_text_region(&graphics, [1023, 1023], [1, 1], &[255])
    .unwrap();
  assert!(graphics.try_flush_pending_uploads().unwrap());
  assert!(!graphics.try_flush_pending_uploads().unwrap());

  // An accepted invalid upload would replace an existing texel or leave
  // pending work even if a later submission never displayed the damage.
  for (origin, size, length) in [
    ([1, 1], [0, 3], 0),
    ([1, 1], [13, 0], 0),
    ([1, 1], [13, 3], 38),
    ([1, 1], [13, 3], 40),
    ([1, 1], [13, 3], 768),
    ([1012, 1], [13, 3], 39),
    ([1, 1022], [13, 3], 39),
    ([u32::MAX, 1], [13, 3], 39),
    ([1, u32::MAX], [13, 3], 39),
  ] {
    assert!(page
      .write_text_region(&graphics, origin, size, &vec![0; length])
      .is_err());
  }

  let color = TextureBuilder::new_2d(TextureFormat::RGBA8_UNORM)
    .with_size(16, 4)
    .build(&graphics)
    .unwrap();
  let format = TextureFormat::from_wgpu(wgpu::TextureFormat::R8Unorm);
  let read_only = TextureBuilder::new_2d(format)
    .with_size(16, 4)
    .with_usage(TextureUsages::TEXTURE_BINDING)
    .build(&graphics)
    .unwrap();
  let volume = TextureBuilder::new_3d(format)
    .with_size_3d(16, 4, 2)
    .build(&graphics)
    .unwrap();
  for invalid in [color, read_only, volume] {
    assert!(invalid
      .write_text_region(&graphics, [1, 1], [13, 3], &pixels)
      .is_err());
  }
  assert!(!graphics.try_flush_pending_uploads().unwrap());

  // Copy the same glyph into a third slot through a padded upload buffer.
  let device = graphics.device();
  let upload = device.create_buffer(&wgpu::BufferDescriptor {
    label: Some("text atlas reference"),
    size: 3 * 256,
    usage: wgpu::BufferUsages::COPY_SRC,
    mapped_at_creation: true,
  });
  {
    let mut mapped = upload.get_mapped_range_mut(..).unwrap();
    for row in 0..3 {
      mapped
        .slice(row * 256..row * 256 + 13)
        .copy_from_slice(&pixels[row * 13..row * 13 + 13]);
    }
  }
  upload.unmap();

  let staging = device.create_buffer(&wgpu::BufferDescriptor {
    label: Some("text atlas readback"),
    size: 5 * 256,
    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
    mapped_at_creation: false,
  });
  let mut encoder = device.create_command_encoder(&Default::default());
  encoder.copy_buffer_to_texture(
    wgpu::TexelCopyBufferInfo {
      buffer: &upload,
      layout: wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(256),
        rows_per_image: Some(3),
      },
    },
    wgpu::TexelCopyTextureInfo {
      origin: wgpu::Origin3d { x: 31, y: 1, z: 0 },
      ..page.raw().as_image_copy()
    },
    wgpu::Extent3d {
      width: 13,
      height: 3,
      depth_or_array_layers: 1,
    },
  );
  encoder.copy_texture_to_buffer(
    page.raw().as_image_copy(),
    wgpu::TexelCopyBufferInfo {
      buffer: &staging,
      layout: wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(256),
        rows_per_image: Some(5),
      },
    },
    wgpu::Extent3d {
      width: 45,
      height: 5,
      depth_or_array_layers: 1,
    },
  );
  assert!(graphics.submit_raw([encoder.finish()]));
  let data = map_submitted_buffer(&graphics, &staging);
  for row in 0..5 {
    let mut expected = [0; 45];
    if (1..4).contains(&row) {
      let source = &pixels[(row - 1) * 13..row * 13];
      expected[1..14].copy_from_slice(source);
      expected[16..29].fill(199);
      expected[31..44].copy_from_slice(source);
    }
    assert_eq!(&data[row * 256..row * 256 + 45], &expected, "row {row}");
  }
  drop(data);
  staging.unmap();
}
