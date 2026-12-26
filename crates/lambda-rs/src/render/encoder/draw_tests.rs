//! End-to-end draw profiling without a window, surface or virtual display.

use lambda_platform::winit::EventLoopPolicy;

use super::*;
use crate::{
  profiling::{
    GpuDrawSupport,
    ProfileStream,
    ProfilerBuilder,
    RuntimeFrame,
    SessionReader,
    SnapshotWindow,
  },
  render::{
    buffer::{
      BufferBuilder,
      Properties,
      Usage,
    },
    gpu::GpuBuilder,
    instance::{
      Backends,
      InstanceBuilder,
    },
    pipeline::RenderPipelineBuilder,
    render_pass::RenderPassBuilder,
    targets::surface::{
      PresentMode,
      SurfaceConfig,
    },
    texture::{
      TextureBuilder,
      TextureUsages,
    },
  },
};

/// Build the same device on which both the pipeline and query sets operate.
///
/// # Returns
/// An offscreen context backed by the selected headless adapter.
///
/// # Panics
/// If the test cannot initialize its graphics device.
fn context() -> RenderContext {
  let backend = if cfg!(windows) {
    Backends::DX12
  } else if cfg!(target_os = "macos") {
    Backends::METAL
  } else {
    Backends::VULKAN
  };
  let instance = InstanceBuilder::new().with_backends(backend).build();
  let gpu = GpuBuilder::new()
    .with_pass_timestamps(true)
    .with_draw_timestamps(true)
    .build(&instance, None)
    .unwrap();

  let config = SurfaceConfig {
    width: 512,
    height: 512,
    format: TextureFormat::Rgba8Unorm,
    present_mode: PresentMode::Fifo,
    usage: TextureUsages::RENDER_ATTACHMENT,
  };

  return RenderContext {
    label: "draw verification".into(),
    instance,
    surface: None,
    gpu,
    texture_usage: config.usage,
    config,
    size: (512, 512),
    depth_texture: None,
    depth_format: DepthFormat::Depth24Plus,
    depth_sample_count: 1,
    msaa_color: None,
    msaa_sample_count: 1,
    offscreen_targets: vec![],
    render_passes: vec![],
    render_pipelines: vec![],
    bind_group_layouts: vec![],
    bind_groups: vec![],
    buffers: vec![],
    seen_error_messages: Default::default(),
    #[cfg(feature = "text-rendering")]
    text: Default::default(),
  };
}

/// Repeat a pass-only session, a full batch and an exhausted batch on
/// the same device. The last run must start with fresh slots and IDs.
#[test]
#[ignore = "requires the CPU runner's headless adapter"]
fn headless_profiler_draws() {
  let context = context();
  let device = context.gpu();
  let support = device.platform().draw_timestamps();
  let capable = support == platform::gpu::DrawTimestampSupport::Available;
  if std::env::var("LAMBDA_REQUIRE_SOFTWARE_DRAWS").as_deref() == Ok("1") {
    assert!(capable);
  }
  let pass_timing = matches!(
    device.platform().pass_timestamps(),
    platform::gpu::PassTimestampSupport::Available { .. }
  );
  let root =
    std::env::temp_dir().join(format!("lambda-draw-{}", std::process::id()));
  std::fs::create_dir(&root).unwrap();
  let target = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
    .with_size(512, 512)
    .for_render_target()
    .build(device)
    .unwrap();
  let passes = ["geometry", "lighting"].map(|name| {
    RenderPassBuilder::new().with_label(name).build(
      device,
      TextureFormat::Rgba8Unorm,
      DepthFormat::Depth24Plus,
    )
  });
  let (vertex, fragment) = super::tests::compile_triangle_shaders();
  let pipeline = RenderPipelineBuilder::new().build(
    device,
    TextureFormat::Rgba8Unorm,
    DepthFormat::Depth24Plus,
    &passes[0],
    &vertex,
    Some(&fragment),
  );
  let indices = BufferBuilder::new()
    .with_label("triangle indices")
    .with_usage(Usage::INDEX)
    .with_properties(Properties::CPU_VISIBLE)
    .with_buffer_type(BufferType::Index)
    .build(device, vec![0u16, 1, 2])
    .unwrap();

  for (detail, overflow) in
    [(false, false), (true, false), (true, true), (true, false)]
  {
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_streams(&[ProfileStream::Gpu])
      .with_detail(if detail { &[ProfileStream::Gpu] } else { &[] })
      .build()
      .unwrap();
    let session = profiler.start().unwrap();
    {
      let _frame = RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
      let mut encoder = CommandEncoder::new(&context, "draw check");
      for (index, pass) in passes.iter().enumerate() {
        let mut colors = RenderColorAttachments::for_offscreen_pass(
          true,
          1,
          None,
          target.view_ref(),
        );
        encoder
          .with_render_pass(
            pass,
            RenderPassDestinationInfo {
              size: [512, 512],
              color_format: Some(TextureFormat::Rgba8Unorm),
              depth_format: None,
            },
            &mut colors,
            None,
            |commands| {
              #[cfg(debug_assertions)]
              assert!(commands.draw(0..3, 0..1).is_err());
              commands.set_pipeline(&pipeline)?;
              commands.set_index_buffer(&indices, IndexFormat::Uint16)?;
              commands.draw(0..3, 0..1)?;
              commands.draw(0..0, 0..1)?;
              commands.draw_indexed(0..3, 0, 0..1)?;
              commands.draw_indexed(0..3, 0, 0..0)?;
              commands.draw(0..3, 0..1)?;
              if overflow && index == 0 {
                for _ in 3..=platform::timestamps::DRAWS {
                  commands.draw(0..3, 0..1)?;
                }
              }
              return Ok(());
            },
          )
          .unwrap();
      }
      encoder.prepare().submit(&context).unwrap();
    }
    // Only the test waits, outside the frame. Allow a cold software driver
    // to finish shader compilation before exercising normal shutdown.
    let start = std::time::Instant::now();
    while session.pending_gpu_passes() > 0 {
      assert!(start.elapsed() < std::time::Duration::from_secs(15));
      std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let directory = session.stop().unwrap().wait().unwrap();
    let live = profiler.snapshot().unwrap();
    let reader = SessionReader::open(&directory).unwrap();
    let saved = reader.snapshot();
    let window = SnapshotWindow::Cumulative;
    let active = capable && detail;
    let expected = if !active {
      0
    } else if overflow {
      platform::timestamps::DRAWS
    } else {
      6
    };
    let frame = reader.frame(live.session_id(), 1).unwrap();
    assert_eq!(frame.passes.len(), 2);
    assert_eq!(frame.draws.len(), expected);
    let missed = if active && overflow { 4 } else { 0 };
    assert_eq!(live.dropped(ProfileStream::Gpu), missed);
    assert_eq!(saved.dropped(ProfileStream::Gpu), missed);
    let mut ordered = frame.draws.iter();
    for (index, label) in ["geometry", "lighting"].into_iter().enumerate() {
      let totals = live.gpu_pass(label, window).unwrap();
      assert_eq!(Some(totals), saved.gpu_pass(label, window));
      assert_eq!(totals.measured, u64::from(pass_timing));
      assert_eq!(
        totals.draw_support,
        detail.then_some(if capable {
          GpuDrawSupport::Available
        } else {
          GpuDrawSupport::Unsupported
        })
      );
      let exhausted = if missed == 0 {
        0
      } else if index == 0 {
        1
      } else {
        3
      };
      assert_eq!(totals.exhausted_draws, exhausted);
      let count = if !active {
        0
      } else if !overflow {
        3
      } else if index == 0 {
        platform::timestamps::DRAWS
      } else {
        0
      };
      assert!(live.gpu_draw(label, 0, window).is_none());
      assert!(live.gpu_draw(label, count as u32 + 1, window).is_none());
      for number in 1..=count {
        let sample = live.gpu_draw(label, number as u32, window).unwrap();
        assert_eq!(saved.gpu_draw(label, number as u32, window), Some(sample));
        assert_eq!((sample.measured, sample.missing), (1, 0));
        let record = ordered.next().unwrap();
        assert_eq!(record.label, label);
        assert_eq!(record.draw, number as u64);
        assert_eq!(record.submission, 1);
        assert_eq!(record.pass, index as u64 + 1);
        assert_eq!(record.duration_ns, Some(sample.total_ns));
        assert!(sample.total_ns > 0);
      }
    }
    eprintln!(
      "profiled detail={detail} overflow={overflow} passes={} \
       draws={expected} exhausted={missed}",
      frame.passes.len()
    );
  }
  std::fs::remove_dir_all(root).unwrap();
}
