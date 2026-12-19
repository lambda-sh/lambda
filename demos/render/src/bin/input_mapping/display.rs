//! Draw the selection counter and horizontal marker with colored rectangles.

use lambda::render::{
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
  viewport::ViewportBuilder,
  RenderContext,
  ResourceId,
};

/// Each rectangle takes eight floats for its color, center and half size.
const VERTEX: &str = r#"
#version 450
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
  gl_Position = vec4(point, 0, 1);
  vertex_color = rectangle.color;
}
"#;

/// Fragment shader that outputs the interpolated rectangle color.
const FRAGMENT: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/../../crates/lambda-rs/assets/shaders/triangles.frag"
));

/// References the rendering resources owned by the demo's render context.
///
/// A single pass and pipeline render the track, selection marker and
/// counter. Rectangles supply their own immediate color and geometry data.
pub(super) struct Display {
  /// Handle to the render pass that clears and draws the demo surface.
  pass: ResourceId,
  /// Handle to the pipeline that draws colored rectangles.
  pipeline: ResourceId,
}

impl Display {
  /// Creates the reusable rectangle pipeline during attachment.
  ///
  /// # Arguments
  /// - `context`: Active render context used for surface formats, shader
  ///   pipeline creation and resource attachment.
  ///
  /// # Returns
  /// Display handles referencing the attached pass and pipeline.
  ///
  /// # Panics
  /// May panic if shader compilation or render pipeline creation fails.
  pub(super) fn new(context: &mut RenderContext) -> Self {
    let mut shaders = ShaderBuilder::new();

    let mut compile = |source: &str, kind| {
      return shaders.build(VirtualShader::Source {
        source: source.to_owned(),
        name: "input-mapping".into(),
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

  /// Builds the track, marker and selection counter render commands.
  ///
  /// # Arguments
  /// - `(width, height)`: Surface dimensions in physical pixels.
  /// - `position`: Horizontal marker position in the normalized range
  ///   `[-1.0, 1.0]`.
  /// - `selections`: Number of selection presses to display as decimal digits.
  /// - `held`: Whether the selection action is held, which changes the
  ///   accent color of the marker and counter.
  ///
  /// # Returns
  /// A complete render pass command sequence that draws the current demo.
  pub(super) fn draw(
    &self,
    (width, height): (u32, u32),
    position: f32,
    selections: u32,
    held: bool,
  ) -> Vec<RenderCommand> {
    let mut commands = vec![
      RenderCommand::BeginRenderPass {
        render_pass: self.pass,
        viewport: ViewportBuilder::new().build(width, height),
      },
      RenderCommand::SetPipeline {
        pipeline: self.pipeline,
      },
    ];

    let accent = if held {
      [1.0, 0.55, 0.08]
    } else {
      [0.06, 0.85, 0.68]
    };

    let mut rectangle = |x, y, horizontal, vertical, color: [f32; 3]| {
      let data = [
        color[0], color[1], color[2], 1.0, x, y, horizontal, vertical,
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
    };

    let track = [0.10, 0.17, 0.27];
    rectangle(0.0, -0.38, 0.8, 0.008, track);

    for tick in -4..=4 {
      rectangle(tick as f32 * 0.2, -0.38, 0.004, 0.04, track);
    }

    rectangle(position * 0.8, -0.38, 0.03, 0.10, accent);

    // Seven segments per digit, clockwise from the top, then the middle.
    let digits = format!("{selections:03}");

    let segments = [
      (0.0, 0.14, 0.034, 0.012),
      (0.04, 0.07, 0.007, 0.056),
      (0.04, -0.07, 0.007, 0.056),
      (0.0, -0.14, 0.034, 0.012),
      (-0.04, -0.07, 0.007, 0.056),
      (-0.04, 0.07, 0.007, 0.056),
      (0.0, 0.0, 0.034, 0.012),
    ];
    let masks = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];

    for (index, digit) in digits.bytes().enumerate() {
      let center = (index as f32 - (digits.len() - 1) as f32 / 2.0) * 0.14;
      let mask = masks[(digit - b'0') as usize];

      for (bit, (x, y, horizontal, vertical)) in segments.iter().enumerate() {
        if mask & (1 << bit) != 0 {
          rectangle(center + x, 0.25 + y, *horizontal, *vertical, accent);
        }
      }
    }

    commands.push(RenderCommand::EndRenderPass);

    return commands;
  }
}
