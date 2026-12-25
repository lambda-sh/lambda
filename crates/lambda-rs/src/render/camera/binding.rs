//! GPU uniform binding for any camera implementing the shared interface.

use crate::{
  math::matrix::Matrix,
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayout,
      BindGroupLayoutBuilder,
      BindingVisibility,
    },
    buffer::{
      Buffer,
      BufferBuilder,
      BufferType,
      Properties,
      Usage,
    },
    camera::Camera,
    command::RenderCommand,
    RenderContext,
    ResourceId,
  },
};

/// Owns a vertex-stage view-projection uniform for one rendered view.
///
/// The layout contains a single non-dynamic uniform at binding zero.
/// Each upload writes a column-major 4 × 4 matrix with the camera's current
/// world-to-clip transform. The render context retains the registered bind
/// group for its lifetime.
///
/// Create one binding per view whose draws need different transforms in
/// a submission. Reusing one binding for multiple uploads before submission
/// makes those draws see the last uploaded matrix. Use the same render
/// context for construction, upload, pipeline creation, and rendering.
///
/// The application selects the camera, submits uploads when the view changes,
/// and passes that camera's viewport to its render pass.
pub struct CameraBinding {
  /// Layout at binding zero, shared with the scene pipeline.
  layout: BindGroupLayout,
  /// The view's 64-byte column-major uniform.
  uniform: Buffer,
  /// Bind group registered with the owning render context.
  group: ResourceId,
}

impl CameraBinding {
  /// Allocates a camera binding with an initially zero matrix.
  ///
  /// Upload a camera before using the binding in a draw.
  ///
  /// # Arguments
  /// - `context`: Owner of the bind group and rendering device.
  ///
  /// # Returns
  /// A reusable uniform and its binding resources.
  ///
  /// # Errors
  /// Returns the buffer creation error if the uniform cannot be built.
  ///
  /// # Panics
  /// Graphics backend validation or device failures may panic during
  /// resource creation, as with other render resource builders.
  pub fn new(context: &mut RenderContext) -> Result<Self, &'static str> {
    let layout = BindGroupLayoutBuilder::new()
      .with_uniform(0, BindingVisibility::Vertex)
      .build(context.gpu());
    let uniform = BufferBuilder::new()
      .with_usage(Usage::UNIFORM)
      .with_buffer_type(BufferType::Uniform)
      .with_properties(Properties::CPU_VISIBLE)
      .with_label("view-projection")
      .build(context.gpu(), vec![[[0.0_f32; 4]; 4]])?;
    let group = BindGroupBuilder::new()
      .with_layout(&layout)
      .with_uniform(0, &uniform, 0, None)
      .build(context.gpu());

    return Ok(Self {
      layout,
      uniform,
      group: context.attach_bind_group(group),
    });
  }

  /// Borrows the vertex uniform layout for pipeline construction.
  ///
  /// # Returns
  /// The layout used to create this bind group.
  pub fn layout(&self) -> &BindGroupLayout {
    return &self.layout;
  }

  /// Writes one matrix for all draws using the supplied view.
  ///
  /// # Arguments
  /// - `context`: Render context that owns this binding.
  /// - `camera`: Camera whose viewport will be used by the scene pass.
  ///
  /// # Returns
  /// Success when the matrix write has been queued for subsequent draws.
  ///
  /// The matrix is read once and transposed to the shader's column-major
  /// layout. Later changes to the camera require another explicit upload.
  ///
  /// # Errors
  /// Propagates a buffer write error so callers can skip the draw.
  ///
  /// # Panics
  /// Graphics backend validation may panic if the context owns a different
  /// device or if the device fails.
  pub fn upload<C: Camera + ?Sized>(
    &self,
    context: &RenderContext,
    camera: &C,
  ) -> Result<(), &'static str> {
    let columns = camera.view_projection_matrix().transpose();
    return self.uniform.try_write_value(context.gpu(), 0, &columns);
  }

  /// Binds this view for subsequent scene draws.
  ///
  /// # Arguments
  /// - `set`: Group index declared by the scene shader.
  ///
  /// # Returns
  /// A bind command using the registered group with no dynamic offsets.
  ///
  /// The pipeline must include this layout at the supplied set index.
  /// Record the command in an active render pass after setting the pipeline.
  pub fn bind(&self, set: u32) -> RenderCommand {
    return RenderCommand::SetBindGroup {
      set,
      group: self.group,
      dynamic_offsets: Vec::new(),
    };
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::render::{
    camera::Camera2DBuilder,
    command::RenderDestination,
    gpu::create_test_gpu_with_instance,
    instance::InstanceBuilder,
    pipeline::{
      CullingMode,
      RenderPipelineBuilder,
    },
    render_pass::RenderPassBuilder,
    shader::{
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    targets::{
      offscreen::OffscreenTargetBuilder,
      surface::{
        PresentMode,
        SurfaceConfig,
      },
    },
    texture::{
      DepthFormat,
      TextureFormat,
      TextureUsages,
    },
    viewport::ViewportBuilder,
  };

  /// Exercise camera upload and bind commands on an actual offscreen
  /// render target. A second camera uses an independent group in the same
  /// context, and subsequent uploads reuse the original group.
  #[test]
  fn camera_binding_uploads_camera_views_and_draws() {
    let instance = InstanceBuilder::new().build();
    let Some(gpu) = create_test_gpu_with_instance(&instance, "camera-binding")
    else {
      return;
    };

    let config = SurfaceConfig {
      width: 64,
      height: 64,
      format: TextureFormat::Rgba8Unorm,
      present_mode: PresentMode::Fifo,
      usage: TextureUsages::RENDER_ATTACHMENT,
    };
    let mut context = RenderContext {
      label: "camera-binding".into(),
      instance,
      surface: None,
      gpu,
      config: config.clone(),
      texture_usage: config.usage,
      size: (64, 64),
      depth_texture: None,
      depth_format: DepthFormat::Depth32Float,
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

    let binding = CameraBinding::new(&mut context).unwrap();
    let second_binding = CameraBinding::new(&mut context).unwrap();
    let viewport = ViewportBuilder::new().build(64, 64);
    let mut camera = Camera2DBuilder::new()
      .with_position(0.25, -0.25)
      .with_rotation_in_turns(0.125)
      .with_zoom(16.0)
      .build(&viewport)
      .unwrap();
    let second_camera = Camera2DBuilder::new()
      .with_zoom(8.0)
      .build(&viewport)
      .unwrap();

    binding.upload(&context, &camera).unwrap();
    second_binding
      .upload(&context, &second_camera as &dyn Camera)
      .unwrap();
    camera.set_zoom(12.0).unwrap();
    binding.upload(&context, &camera).unwrap();

    assert_eq!(context.bind_groups.len(), 2);
    assert_eq!(binding.layout().dynamic_binding_count(), 0);
    let RenderCommand::SetBindGroup {
      set,
      group,
      dynamic_offsets,
    } = binding.bind(1)
    else {
      panic!("camera binding must produce a bind group command");
    };

    assert_eq!(set, 1);
    assert_eq!(group, 0);
    assert!(dynamic_offsets.is_empty());
    let RenderCommand::SetBindGroup { group, .. } = second_binding.bind(0)
    else {
      panic!("second camera must produce a bind group command");
    };
    assert_eq!(group, 1);

    let target = OffscreenTargetBuilder::new()
      .with_color(context.surface_format(), 64, 64)
      .build(context.gpu())
      .unwrap();
    let destination = context.attach_offscreen_target(target);
    let pass = RenderPassBuilder::new().build(
      context.gpu(),
      context.surface_format(),
      context.depth_format(),
    );

    let mut shaders = ShaderBuilder::new();
    let vertex = shaders.build(VirtualShader::Source {
      source: r#"
        #version 450
        layout(set = 1, binding = 0) uniform Camera {
          mat4 view_projection;
        } camera;

        void main() {
          vec2 positions[3] = vec2[3](
            vec2(0.0, -0.5), vec2(-0.5, 0.5), vec2(0.5, 0.5)
          );
          gl_Position = camera.view_projection *
            vec4(positions[gl_VertexIndex], 0.0, 1.0);
        }
      "#
      .into(),
      kind: ShaderKind::Vertex,
      name: "camera-binding-vertex".into(),
      entry_point: "main".into(),
    });
    let fragment = shaders.build(VirtualShader::Source {
      source: r#"
        #version 450
        layout(location = 0) out vec4 color;
        void main() { color = vec4(1.0); }
      "#
      .into(),
      kind: ShaderKind::Fragment,
      name: "camera-binding-fragment".into(),
      entry_point: "main".into(),
    });
    let pipeline = RenderPipelineBuilder::new()
      .with_culling(CullingMode::None)
      .with_layouts(&[binding.layout(), second_binding.layout()])
      .build(
        context.gpu(),
        context.surface_format(),
        context.depth_format(),
        &pass,
        &vertex,
        Some(&fragment),
      );
    let pipeline = context.attach_pipeline(pipeline);
    let render_pass = context.attach_render_pass(pass);

    for (other_binding, view_binding) in
      [(&binding, &second_binding), (&second_binding, &binding)]
    {
      let presented = context
        .try_render(vec![
          RenderCommand::BeginRenderPassTo {
            render_pass,
            viewport: viewport.clone(),
            destination: RenderDestination::Offscreen(destination),
          },
          RenderCommand::SetPipeline { pipeline },
          other_binding.bind(0),
          view_binding.bind(1),
          RenderCommand::Draw {
            vertices: 0..3,
            instances: 0..1,
          },
          RenderCommand::EndRenderPass,
        ])
        .expect("camera uniform should bind and draw successfully");
      assert!(!presented, "offscreen camera draws must not present");
    }
  }
}
