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
