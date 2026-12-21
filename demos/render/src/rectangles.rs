//! World-space colored rectangles for the camera and input demos.

#![allow(clippy::needless_return)]

use lambda::render::{
  bind::BindGroupLayout,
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

/// Draws colored rectangles in one pass with a caller-supplied camera.
pub struct Rectangles {
  /// Render pass targeting the window.
  pass: ResourceId,
  /// Pipeline that generates six vertices for each rectangle.
  pipeline: ResourceId,
}

impl Rectangles {
  /// Creates the rectangle pass and pipeline on attachment.
  ///
  /// # Arguments
  /// - `context`: Render context owning the pass and pipeline.
  /// - `camera_layout`: Camera uniform layout at set zero.
  ///
  /// # Returns
  /// Resources for drawing the demo scene.
  ///
  /// # Panics
  /// Shader compilation or pipeline creation may panic on device failure.
  pub fn new(
    context: &mut RenderContext,
    camera_layout: &BindGroupLayout,
  ) -> Self {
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
      .with_layouts(&[camera_layout])
      .with_immediate_data(32)
      .build(
        context.gpu(),
        context.surface_format(),
        context.depth_format(),
        &pass,
        &vertex,
        Some(&fragment),
      );

    return Self {
      pass: context.attach_render_pass(pass),
      pipeline: context.attach_pipeline(pipeline),
    };
  }

  /// Starts a pass using the uploaded view and matching scissor.
  ///
  /// # Arguments
  /// - `viewport`: Rectangle supplied by the uploaded camera.
  ///
  /// # Returns
  /// Commands to start the pass. Bind the camera at set zero before
  /// appending rectangles and finish with `EndRenderPass`.
  pub fn begin(&self, viewport: &Viewport) -> Vec<RenderCommand> {
    return vec![
      RenderCommand::BeginRenderPass {
        render_pass: self.pass,
        viewport: viewport.clone(),
      },
      RenderCommand::SetPipeline {
        pipeline: self.pipeline,
      },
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
