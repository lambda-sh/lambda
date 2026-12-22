//! Independent device check for CPU runners. This uses the raw graphics API
//! to distinguish a driver failure from an error in the profiler's recorder.

use super::*;
use crate::wgpu::instance::{
  Backends,
  InstanceBuilder,
};

/// Render three overlapping triangles. Each adds a different channel, so
/// white output proves that all three commands reached the attachment.
const SHADER: &str = r#"
struct Vertex {
  @builtin(position) position: vec4f,
  @location(0) color: vec3f,
}
@vertex fn vertex(@builtin(vertex_index) index: u32,
                  @builtin(instance_index) channel: u32) -> Vertex {
  let positions = array(vec2f(-1,-1), vec2f(3,-1), vec2f(-1,3));
  let colors = array(vec3f(1,0,0), vec3f(0,1,0), vec3f(0,0,1));
  return Vertex(vec4f(positions[index],0,1), colors[channel]);
}
@fragment fn fragment(input: Vertex) -> @location(0) vec4f {
  return vec4f(input.color, 1);
}
"#;

/// Verify OpenGL on a host that provides the required rendering features.
///
/// # Panics
/// Fails if the adapter is missing, a different backend is selected, or
/// the rendered pixels differ from the reference.
#[cfg(feature = "wgpu-with-gl")]
#[test]
#[ignore = "requires a native OpenGL adapter with immediate data support"]
fn gl_render_readback() {
  let instance = InstanceBuilder::new().with_backends(Backends::GL).build();
  let graphics = GpuBuilder::new().build(&instance, None).unwrap();
  let adapter = graphics.adapter().get_info();

  eprintln!("OpenGL adapter: {adapter:?}");
  assert_eq!(adapter.backend, wgpu::Backend::Gl);
  verify_draws(graphics, false);
}

/// Require a real submission and bounded readback even on pass-only devices.
/// Standard runners explicitly select this test and require its output.
///
/// # Panics
/// Fails if the selected adapter or the required drawing support is absent,
/// or the reference draw or timestamp checks fail.
#[cfg(feature = "profile-gpu-draw-timestamps")]
#[test]
#[ignore = "requires the headless runner's graphics adapter"]
fn headless_draw_clock() {
  let backend = if cfg!(windows) {
    Backends::DX12
  } else if cfg!(target_os = "macos") {
    Backends::METAL
  } else {
    Backends::VULKAN
  };
  let instance = InstanceBuilder::new().with_backends(backend).build();
  let graphics = GpuBuilder::new()
    .with_pass_timestamps(true)
    .with_draw_timestamps(true)
    .build(&instance, None)
    .unwrap();
  let adapter = graphics.adapter().get_info();
  let capable = graphics.draw_timestamps() == DrawTimestampSupport::Available;
  eprintln!(
    "adapter={:?} name={} type={:?} driver={} {} period={} draw={:?}",
    adapter.backend,
    adapter.name,
    adapter.device_type,
    adapter.driver,
    adapter.driver_info,
    graphics.queue().get_timestamp_period(),
    graphics.draw_timestamps()
  );
  if std::env::var("LAMBDA_REQUIRE_SOFTWARE_DRAWS").as_deref() == Ok("1") {
    assert!(capable, "runner lacks in-pass timestamps");
    assert!(
      adapter.device_type == wgpu::DeviceType::Cpu
        || adapter.name == "Microsoft Basic Render Driver"
    );
  }

  verify_draws(graphics, capable);
}

/// Compare the three color channels of a submitted draw to a white row.
///
/// # Arguments
/// - `graphics` - Device and queue for the selected backend.
/// - `capable` - Whether to also capture and verify per-draw timestamps.
///
/// # Panics
/// Fails on a submission, pixel, or timestamp mismatch.
fn verify_draws(graphics: Gpu, capable: bool) {
  let device = graphics.device();
  let queue = graphics.queue();
  let texture = device.create_texture(&wgpu::TextureDescriptor {
    label: None,
    size: wgpu::Extent3d {
      width: 512,
      height: 512,
      depth_or_array_layers: 1,
    },
    mip_level_count: 1,
    sample_count: 1,
    dimension: wgpu::TextureDimension::D2,
    format: wgpu::TextureFormat::Rgba8Unorm,
    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
      | wgpu::TextureUsages::COPY_SRC,
    texture_binding_view_dimension: None,
    view_formats: &[],
  });
  let view = texture.create_view(&Default::default());
  let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
    label: None,
    source: wgpu::ShaderSource::Wgsl(SHADER.into()),
  });
  let add = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
  };
  let pipeline =
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
      label: None,
      layout: None,
      vertex: wgpu::VertexState {
        module: &module,
        entry_point: Some("vertex"),
        compilation_options: Default::default(),
        buffers: &[],
      },
      fragment: Some(wgpu::FragmentState {
        module: &module,
        entry_point: Some("fragment"),
        compilation_options: Default::default(),
        targets: &[Some(wgpu::ColorTargetState {
          format: texture.format(),
          blend: Some(wgpu::BlendState {
            color: add,
            alpha: add,
          }),
          write_mask: wgpu::ColorWrites::ALL,
        })],
      }),
      primitive: Default::default(),
      depth_stencil: None,
      multisample: Default::default(),
      multiview_mask: None,
      cache: None,
    });
  let queries = capable.then(|| {
    device.create_query_set(&wgpu::QuerySetDescriptor {
      label: None,
      ty: wgpu::QueryType::Timestamp,
      count: 6,
    })
  });
  let mut encoder = device.create_command_encoder(&Default::default());
  {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
      color_attachments: &[Some(wgpu::RenderPassColorAttachment {
        view: &view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations {
          load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
          store: wgpu::StoreOp::Store,
        },
      })],
      ..Default::default()
    });
    pass.set_pipeline(&pipeline);
    for draw in 0..3 {
      if let Some(set) = &queries {
        pass.write_timestamp(set, 2 * draw);
      }
      pass.draw(0..3, draw..draw + 1);
      if let Some(set) = &queries {
        pass.write_timestamp(set, 2 * draw + 1);
      }
    }
  }
  // Use a full aligned row after the timestamps for the pixel check.
  let buffer = |usage| {
    device.create_buffer(&wgpu::BufferDescriptor {
      label: None,
      size: 512,
      usage,
      mapped_at_creation: false,
    })
  };
  let staging =
    buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
  if let Some(set) = &queries {
    let resolve =
      buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
    encoder.resolve_query_set(set, 0..6, &resolve, 0);
    encoder.copy_buffer_to_buffer(&resolve, 0, &staging, 0, 48);
  }
  assert!(queue.submit([encoder.finish()]).is_some());
  verify_pixels(device, queue, &texture, &staging);
  let data = staging.get_mapped_range(..).unwrap();
  let mut pairs = Vec::new();
  if capable {
    for pair in data[..48].as_chunks::<16>().0 {
      let start = u64::from_ne_bytes(pair[..8].try_into().unwrap());
      let end = u64::from_ne_bytes(pair[8..].try_into().unwrap());
      assert!(end > start, "invalid draw pair {start}..{end}");
      pairs.push(end - start);
    }
  }
  drop(data);
  staging.unmap();

  #[cfg(feature = "profile-gpu-draw-timestamps")]
  {
    // Repeat the same workload through the instrumented pass. Clear first
    // so an omitted draw cannot accidentally reuse the reference pixel.
    let mut commands =
      crate::wgpu::command::CommandEncoder::new(&graphics, None);
    commands.enable_pass_timestamps(&graphics);
    commands.enable_draw_timestamps();
    {
      let mut pass =
        commands.begin_render_pass_raw(wgpu::RenderPassDescriptor {
          color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
              load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
              store: wgpu::StoreOp::Store,
            },
          })],
          ..Default::default()
        });
      pass.raw.set_pipeline(&pipeline);
      for draw in 0..3 {
        pass.draw(0..3, draw..draw + 1);
      }
    }
    let readback = commands.resolve_pass_timestamps();
    assert!(graphics.submit([commands.finish()]));
    if let Some(mut batch) = readback {
      let _passes = super::timestamp_tests::completed(&mut batch);
      assert_eq!(batch.draw_count(0), if capable { 3 } else { 0 });
      let mut results = [None; crate::wgpu::timestamps::DRAWS];
      batch.read_draws(&mut results);
      assert_eq!(results.iter().flatten().count(), pairs.len());
    } else {
      assert!(!capable);
    }
    verify_pixels(device, queue, &texture, &staging);
  }
  eprintln!("headless pixels=white ticks={pairs:?}");
}

/// Read a fresh aligned row after the instrumented submission.
///
/// # Arguments
/// - `device` - Device used to submit and poll the copy.
/// - `queue` - Queue that received the instrumented draw.
/// - `texture` - Rendered target with a 64-pixel test row.
/// - `staging` - Readable buffer with a 256-byte prefix and space for the
///   copied row.
///
/// # Panics
/// If the copy or mapping fails, times out, or the test row contains unexpected
/// pixels.
fn verify_pixels(
  device: &wgpu::Device,
  queue: &wgpu::Queue,
  texture: &wgpu::Texture,
  staging: &wgpu::Buffer,
) {
  let mut encoder = device.create_command_encoder(&Default::default());
  encoder.copy_texture_to_buffer(
    texture.as_image_copy(),
    wgpu::TexelCopyBufferInfo {
      buffer: staging,
      layout: wgpu::TexelCopyBufferLayout {
        offset: 256,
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
  assert!(queue.submit([encoder.finish()]).is_some());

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

  let data = staging.get_mapped_range(..).unwrap();
  assert_eq!(&data[256..], &[255; 256]);
}
