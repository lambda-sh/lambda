//! World-space colored rectangles for the camera and input demos.

#![allow(clippy::needless_return)]

use lambda::render::{
  camera::Camera,
  command::RenderCommand,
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
  viewport::Viewport,
  RenderContext,
  ResourceId,
};

use crate::camera::CameraBinding;

/// Each draw supplies color, world center, and half-extents in eight floats.
const VERTEX: &str = r#"
#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;
layout(push_constant) uniform Rectangle {
  vec4 color;
  vec2 center;
  vec2 radius;
} rectangle;
layout(location = 0) out vec4 vertex_color;

void main() {
  vec2 corners[6] = vec2[](
    vec2(-1, -1), vec2(1, -1), vec2(1, 1),
    vec2(-1, -1), vec2(1, 1), vec2(-1, 1)
  );
  vec2 point = rectangle.center + rectangle.radius * corners[gl_VertexIndex];
  gl_Position = camera.view_projection * vec4(point, 0.0, 1.0);
  vertex_color = rectangle.color;
}
"#;

/// Pass the color supplied by each rectangle to the output.
const FRAGMENT: &str =
  include_str!("../../../crates/lambda-rs/assets/shaders/triangles.frag");

/// Draws colored rectangles in one pass using a shared camera.
pub struct Rectangles {
  /// Render pass targeting the window.
  pass: ResourceId,
  /// Pipeline that generates six vertices for each rectangle.
  pipeline: ResourceId,
  /// Reusable camera matrix at set zero.
  binding: CameraBinding,
}

impl Rectangles {
  /// Creates the camera uniform and rectangle pipeline on attachment.
  ///
  /// # Arguments
  /// - `context`: Render context owning the pass and pipeline.
  ///
  /// # Returns
  /// Resources for drawing the demo scene.
  ///
  /// # Errors
  /// Returns the error from creating the camera binding.
  ///
  /// # Panics
  /// Shader compilation or pipeline creation may panic on device failure.
  pub fn new(context: &mut RenderContext) -> Result<Self, &'static str> {
    let binding = CameraBinding::new(context)?;
    let mut shaders = ShaderBuilder::new();
    let mut compile = |source: &str, kind| {
      return shaders.build(VirtualShader::Source {
        source: source.to_owned(),
        name: "world-rectangles".into(),
        kind,
        entry_point: "main".into(),
      });
    };

    let vertex = compile(VERTEX, ShaderKind::Vertex);
    let fragment = compile(FRAGMENT, ShaderKind::Fragment);
    let pass = RenderPassBuilder::new()
      .with_clear_color([0.008, 0.014, 0.032, 1.0])
      .build(
        context.gpu(),
        context.surface_format(),
        context.depth_format(),
      );
    let pipeline = RenderPipelineBuilder::new()
      .with_culling(CullingMode::None)
      .with_layouts(&[binding.layout()])
      .with_immediate_data(32)
      .build(
        context.gpu(),
        context.surface_format(),
        context.depth_format(),
        &pass,
        &vertex,
        Some(&fragment),
      );

    return Ok(Self {
      pass: context.attach_render_pass(pass),
      pipeline: context.attach_pipeline(pipeline),
      binding,
    });
  }

  /// Updates the uniform once when the view changes.
  ///
  /// # Arguments
  /// - `context`: Render context owning the binding.
  /// - `camera`: View to use for subsequent draws.
  ///
  /// # Returns
  /// Success when the view is ready to draw.
  ///
  /// # Errors
  /// Propagates the uniform write error.
  pub fn upload(
    &self,
    context: &RenderContext,
    camera: &impl Camera,
  ) -> Result<(), &'static str> {
    return self.binding.upload(context, camera);
  }

  /// Starts a pass using the uploaded view and matching scissor.
  ///
  /// # Arguments
  /// - `viewport`: Rectangle supplied by the uploaded camera.
  ///
  /// # Returns
  /// Commands to extend with rectangles and finish with `EndRenderPass`.
  pub fn begin(&self, viewport: &Viewport) -> Vec<RenderCommand> {
    return vec![
      RenderCommand::BeginRenderPass {
        render_pass: self.pass,
        viewport: viewport.clone(),
      },
      RenderCommand::SetScissors {
        start_at: 0,
        viewports: vec![viewport.clone()],
      },
      RenderCommand::SetPipeline {
        pipeline: self.pipeline,
      },
      self.binding.bind(0),
    ];
  }

  /// Appends one opaque rectangle in draw order.
  ///
  /// # Arguments
  /// - `commands`: Active rectangle pass.
  /// - `center`: World position at the center of the rectangle.
  /// - `radius`: Horizontal and vertical half-extents in world units.
  /// - `color`: Linear red, green, and blue components.
  pub fn add(
    &self,
    commands: &mut Vec<RenderCommand>,
    center: [f32; 2],
    radius: [f32; 2],
    color: [f32; 3],
  ) {
    let data = [
      color[0], color[1], color[2], 1.0, center[0], center[1], radius[0],
      radius[1],
    ];

    commands.push(RenderCommand::Immediates {
      pipeline: self.pipeline,
      offset: 0,
      bytes: data.map(f32::to_bits).to_vec(),
    });
    commands.push(RenderCommand::Draw {
      vertices: 0..6,
      instances: 0..1,
    });
  }
}
