#![allow(clippy::needless_return)]

//! Project the triangle into an offscreen texture with `Camera2D`.
//! Sample the completed image directly on a full-screen quad.
//!
//! Enable `lambda-rs/profiling-gpu` for a 60-frame manual recording.
//! Add `lambda-rs/profiling-gpu-detail` and pass `--gpu-detail` to report
//! draw timing support alongside the measured passes.
//! Use `--no-timestamps` to exercise a device without negotiated queries,
//! or `--inactive` to prepare the device without recording. Supply
//! `--frames N` for a bounded run with independent frame interval output.
//! The default build remains interactive without arguments.

use std::{
  cell::RefCell,
  error::Error,
  num::NonZeroU64,
  rc::Rc,
};

use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  logging,
  profiling::{
    ProfileStream,
    ProfilerBuilder,
    GPU_TIMING_COMPILED,
  },
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayout,
      BindGroupLayoutBuilder,
    },
    buffer::BufferBuilder,
    command::{
      RenderCommand,
      RenderDestination,
    },
    mesh::{
      Mesh,
      MeshBuilder,
    },
    pipeline::{
      CullingMode,
      RenderPipelineBuilder,
    },
    render_pass::RenderPassBuilder,
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    targets::offscreen::OffscreenTargetBuilder,
    texture::SamplerBuilder,
    vertex::{
      ColorFormat,
      Vertex,
      VertexAttribute,
      VertexBuilder,
      VertexElement,
    },
    viewport::ViewportBuilder,
    RenderContext,
    ResourceId,
  },
  runtime::Runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;

// ------------------------------ SHADER SOURCE --------------------------------

const POST_VERTEX_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 vertex_position;
layout (location = 2) in vec3 vertex_color; // uv packed into .xy

layout (location = 0) out vec2 v_uv;

void main() {
  gl_Position = vec4(vertex_position, 1.0);
  // Texture row zero is the top of the rendered scene.
  v_uv = vec2(vertex_color.x, 1.0 - vertex_color.y);
}
"#;

const POST_FRAGMENT_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec2 v_uv;
layout (location = 0) out vec4 fragment_color;

layout (set = 0, binding = 1) uniform texture2D tex;
layout (set = 0, binding = 2) uniform sampler samp;

void main() {
  fragment_color = texture(sampler2D(tex, samp), v_uv);
}
"#;

// --------------------------------- COMPONENT ---------------------------------

/// Draws a camera pass and a full-surface sampling pass.
pub struct OffscreenPostExample {
  /// Fitted scene view used only for the offscreen pass.
  camera: Option<SceneCamera>,
  triangle_vs: Shader,
  triangle_fs: Shader,
  post_vs: Shader,
  post_fs: Shader,
  quad_mesh: Option<Mesh>,

  offscreen_pass: Option<ResourceId>,
  offscreen_pipeline: Option<ResourceId>,
  offscreen_target: Option<ResourceId>,

  post_pass: Option<ResourceId>,
  post_pipeline: Option<ResourceId>,
  post_bind_group: Option<ResourceId>,
  post_layout: Option<BindGroupLayout>,

  width: u32,
  height: u32,
  /// Start-to-start intervals in nanoseconds shared with the benchmark driver.
  intervals: Option<Rc<RefCell<Vec<u128>>>>,
}

impl Component<ComponentResult, String> for OffscreenPostExample {
  fn on_attach(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    logging::info!("Attaching OffscreenPostExample");

    let surface_size = render_context.surface_size();
    let offscreen_target = OffscreenTargetBuilder::new()
      .with_color(
        render_context.surface_format(),
        surface_size.0,
        surface_size.1,
      )
      .with_label("offscreen-post-target")
      .build(render_context.gpu())
      .map_err(|e| format!("Failed to build offscreen target: {:?}", e))?;
    let offscreen_target_id =
      render_context.attach_offscreen_target(offscreen_target);

    let offscreen_pass =
      RenderPassBuilder::new().with_label("offscreen-pass").build(
        render_context.gpu(),
        render_context.surface_format(),
        render_context.depth_format(),
      );

    let camera = SceneCamera::new(render_context)?;
    let offscreen_pipeline = RenderPipelineBuilder::new()
      .with_layouts(&[camera.layout()])
      .with_label("offscreen-pipeline")
      .with_culling(CullingMode::None)
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        render_context.depth_format(),
        &offscreen_pass,
        &self.triangle_vs,
        Some(&self.triangle_fs),
      );

    let post_pass = RenderPassBuilder::new().with_label("post-pass").build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
    );

    let post_layout = BindGroupLayoutBuilder::new()
      .with_sampled_texture(1)
      .with_sampler(2)
      .build(render_context.gpu());

    let sampler = SamplerBuilder::new()
      .linear_clamp()
      .with_label("offscreen-post-sampler")
      .build(render_context.gpu());

    let offscreen_ref =
      render_context.get_offscreen_target(offscreen_target_id);
    let post_bind_group = BindGroupBuilder::new()
      .with_layout(&post_layout)
      .with_texture(1, offscreen_ref.color_texture())
      .with_sampler(2, &sampler)
      .build(render_context.gpu());

    let quad_mesh = Self::build_fullscreen_quad_mesh();
    let quad_vertex_buffer =
      BufferBuilder::build_from_mesh(&quad_mesh, render_context.gpu())
        .map_err(|e| format!("Failed to build quad vertex buffer: {:?}", e))?;

    let post_pipeline = RenderPipelineBuilder::new()
      .with_label("post-pipeline")
      .with_culling(CullingMode::None)
      .with_layouts(&[&post_layout])
      .with_buffer(quad_vertex_buffer, quad_mesh.attributes().to_vec())
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        render_context.depth_format(),
        &post_pass,
        &self.post_vs,
        Some(&self.post_fs),
      );

    self.offscreen_pass =
      Some(render_context.attach_render_pass(offscreen_pass));
    self.offscreen_pipeline =
      Some(render_context.attach_pipeline(offscreen_pipeline));
    self.offscreen_target = Some(offscreen_target_id);

    self.post_pass = Some(render_context.attach_render_pass(post_pass));
    self.post_pipeline = Some(render_context.attach_pipeline(post_pipeline));
    self.post_bind_group =
      Some(render_context.attach_bind_group(post_bind_group));
    self.post_layout = Some(post_layout);
    self.quad_mesh = Some(quad_mesh);

    self.camera = Some(camera);
    (self.width, self.height) = surface_size;

    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    &mut self,
    _render_context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn event_mask(&self) -> EventMask {
    return EventMask::WINDOW;
  }

  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    if let WindowEvent::Resize { width, height } = event {
      self.width = *width;
      self.height = *height;
    }
    return Ok(());
  }

  fn on_update(
    &mut self,
    last_frame: &std::time::Duration,
  ) -> Result<ComponentResult, String> {
    // The runtime measures start-to-start intervals independently of probes.
    if let Some(intervals) = &self.intervals {
      intervals.borrow_mut().push(last_frame.as_nanos());
    }
    return Ok(ComponentResult::Success);
  }

  fn on_render(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Vec<RenderCommand> {
    if self.width == 0 || self.height == 0 {
      return Vec::new();
    }

    let (Some(camera), Some(target)) =
      (&mut self.camera, self.offscreen_target)
    else {
      return Vec::new();
    };
    let surface_size = render_context.surface_size();
    let Some(layout) = &self.post_layout else {
      return Vec::new();
    };
    let Some(group) = self.post_bind_group else {
      return Vec::new();
    };
    if let Err(error) =
      Self::resize_target(render_context, target, layout, group)
    {
      logging::error!("Cannot resize offscreen pass: {}", error);
      return Vec::new();
    }

    let (width, height) = render_context.get_offscreen_target(target).size();
    let rectangle = ViewportBuilder::new().build(width, height);
    let Some((offscreen_viewport, bind_camera)) =
      camera.prepare(render_context, rectangle, 0)
    else {
      return Vec::new();
    };
    let surface_viewport =
      ViewportBuilder::new().build(surface_size.0, surface_size.1);

    return vec![
      RenderCommand::BeginRenderPassTo {
        render_pass: self.offscreen_pass.expect("offscreen pass not set"),
        viewport: offscreen_viewport,
        destination: RenderDestination::Offscreen(target),
      },
      RenderCommand::SetPipeline {
        pipeline: self.offscreen_pipeline.expect("offscreen pipeline not set"),
      },
      bind_camera,
      RenderCommand::Draw {
        vertices: 0..3,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
      RenderCommand::BeginRenderPass {
        render_pass: self.post_pass.expect("post pass not set"),
        viewport: surface_viewport,
      },
      RenderCommand::SetPipeline {
        pipeline: self.post_pipeline.expect("post pipeline not set"),
      },
      RenderCommand::SetBindGroup {
        set: 0,
        group,
        dynamic_offsets: vec![],
      },
      RenderCommand::BindVertexBuffer {
        pipeline: self.post_pipeline.expect("post pipeline not set"),
        buffer: 0,
      },
      RenderCommand::Draw {
        vertices: 0..6,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
    ];
  }
}

impl OffscreenPostExample {
  fn build_fullscreen_quad_mesh() -> Mesh {
    let vertices: [Vertex; 6] = [
      VertexBuilder::new()
        .with_position([-1.0, -1.0, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([0.0, 0.0, 0.0])
        .build(),
      VertexBuilder::new()
        .with_position([1.0, -1.0, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([1.0, 0.0, 0.0])
        .build(),
      VertexBuilder::new()
        .with_position([1.0, 1.0, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([1.0, 1.0, 0.0])
        .build(),
      VertexBuilder::new()
        .with_position([-1.0, -1.0, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([0.0, 0.0, 0.0])
        .build(),
      VertexBuilder::new()
        .with_position([1.0, 1.0, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([1.0, 1.0, 0.0])
        .build(),
      VertexBuilder::new()
        .with_position([-1.0, 1.0, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([0.0, 1.0, 0.0])
        .build(),
    ];

    return vertices
      .into_iter()
      .fold(MeshBuilder::new(), |builder, vertex| {
        return builder.with_vertex(vertex);
      })
      .with_attributes(vec![
        VertexAttribute {
          location: 0,
          offset: 0,
          element: VertexElement {
            format: ColorFormat::Rgb32Sfloat,
            offset: 0,
          },
        },
        VertexAttribute {
          location: 1,
          offset: 0,
          element: VertexElement {
            format: ColorFormat::Rgb32Sfloat,
            offset: 12,
          },
        },
        VertexAttribute {
          location: 2,
          offset: 0,
          element: VertexElement {
            format: ColorFormat::Rgb32Sfloat,
            offset: 24,
          },
        },
      ])
      .build();
  }

  /// Keeps the sampled texture and target at the current surface size.
  ///
  /// # Arguments
  /// - `render_context`: Owner of the target and sampling resources.
  /// - `offscreen_id`: Attached color target for the scene pass.
  /// - `post_layout`: Texture and sampler layout for the post pass.
  /// - `bind_group_id`: Sampling group to update with the new color texture.
  ///
  /// # Returns
  /// Success when both passes can use the target.
  ///
  /// # Errors
  /// Propagates target creation and resource replacement failures.
  fn resize_target(
    render_context: &mut RenderContext,
    offscreen_id: ResourceId,
    post_layout: &BindGroupLayout,
    bind_group_id: ResourceId,
  ) -> Result<(), String> {
    let surface_size = render_context.surface_size();
    let target_size = render_context.get_offscreen_target(offscreen_id).size();
    if target_size == surface_size {
      return Ok(());
    }

    let new_target = OffscreenTargetBuilder::new()
      .with_color(
        render_context.surface_format(),
        surface_size.0,
        surface_size.1,
      )
      .with_label("offscreen-post-target")
      .build(render_context.gpu())
      .map_err(|error| format!("Cannot create target: {error:?}"))?;
    let sampler = SamplerBuilder::new()
      .linear_clamp()
      .with_label("offscreen-post-sampler")
      .build(render_context.gpu());
    let new_bind_group = BindGroupBuilder::new()
      .with_layout(post_layout)
      .with_texture(1, new_target.color_texture())
      .with_sampler(2, &sampler)
      .build(render_context.gpu());

    render_context.replace_bind_group(bind_group_id, new_bind_group)?;
    return render_context.replace_offscreen_target(offscreen_id, new_target);
  }
}

impl Default for OffscreenPostExample {
  fn default() -> Self {
    let triangle_vertex = VirtualShader::Source {
      source: include_str!("../shaders/triangle.vert").to_string(),
      kind: ShaderKind::Vertex,
      name: String::from("triangle"),
      entry_point: String::from("main"),
    };

    let triangle_fragment = VirtualShader::Source {
      source: include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/lambda-rs/assets/shaders/triangle.frag"
      ))
      .to_string(),
      kind: ShaderKind::Fragment,
      name: String::from("triangle"),
      entry_point: String::from("main"),
    };

    let mut builder = ShaderBuilder::new();
    let triangle_vs = builder.build(triangle_vertex);
    let triangle_fs = builder.build(triangle_fragment);

    let post_vs = builder.build(VirtualShader::Source {
      source: POST_VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "offscreen-post".to_string(),
    });
    let post_fs = builder.build(VirtualShader::Source {
      source: POST_FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "offscreen-post".to_string(),
    });

    return OffscreenPostExample {
      triangle_vs,
      triangle_fs,
      post_vs,
      post_fs,
      camera: None,
      quad_mesh: None,
      offscreen_pass: None,
      offscreen_pipeline: None,
      offscreen_target: None,
      post_pass: None,
      post_pipeline: None,
      post_bind_group: None,
      post_layout: None,
      intervals: None,
      width: 0,
      height: 0,
    };
  }
}

/// Keep recording ownership outside the event loop so device draining
/// and file publication never block a callback.
///
/// # Returns
/// Success after rendering, stopping any capture and reporting requested frame
/// intervals.
///
/// # Errors
/// Reports invalid arguments, sample reservation errors, rendering failures or
/// recording failures.
fn main() -> Result<(), Box<dyn Error>> {
  let mut arguments = std::env::args().skip(1);
  let mut frames: Option<NonZeroU64> = None;
  let mut inactive = false;
  let mut timestamps = true;
  let mut detail = false;
  while let Some(argument) = arguments.next() {
    match argument.as_str() {
      "--frames" if frames.is_none() => {
        frames = Some(arguments.next().ok_or("missing frame count")?.parse()?);
      }
      "--inactive" if GPU_TIMING_COMPILED => inactive = true,
      "--gpu-detail" if GPU_TIMING_COMPILED => detail = true,
      "--no-timestamps" if GPU_TIMING_COMPILED => timestamps = false,
      _ => {
        return Err(format!("unknown or unavailable option {argument}").into())
      }
    }
  }
  let intervals = if let Some(count) = frames {
    let mut samples = Vec::new();
    samples.try_reserve_exact(usize::try_from(count.get())?)?;
    Some(Rc::new(RefCell::new(samples)))
  } else {
    None
  };
  let mut builder = ApplicationRuntimeBuilder::new("Offscreen Post Process")
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(1200, 600)
        .with_name("Offscreen Post Process");
    })
    .with_component(|runtime, mut component: OffscreenPostExample| {
      component.intervals = intervals.clone();
      return (runtime, component);
    });

  let mut recording = None;
  if GPU_TIMING_COMPILED {
    let profiler = ProfilerBuilder::new()
      .with_gpu_timestamps(timestamps)
      .with_detail(if detail { &[ProfileStream::Gpu] } else { &[] })
      .build()?;
    builder = builder.with_profiler(profiler.clone());
    frames = frames.or(NonZeroU64::new(60));
    if !inactive {
      recording = Some(profiler.start()?);
    }
  }
  if let Some(count) = frames {
    builder = builder.with_frame_limit(count);
  }
  let result = builder.build().run();
  if let Some(recording) = recording {
    println!("Pending GPU passes {}", recording.pending_gpu_passes());
    let directory = recording.stop()?.wait()?;
    println!("Saved session {}", directory.display());
  }
  result?;
  if let Some(intervals) = intervals {
    println!("Frame intervals (ns) {:?}", intervals.borrow());
  }
  return Ok(());
}
