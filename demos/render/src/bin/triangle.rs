//! Draw a centered triangle with an orthographic camera.

#![allow(clippy::needless_return)]
use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    WindowEvent,
  },
  render::{
    command::RenderCommand,
    pipeline,
    render_pass,
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    viewport,
    RenderContext,
  },
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;

/// Draws the scene using the physical window dimensions.
pub struct DemoComponent {
  fragment_shader: Shader,
  vertex_shader: Shader,
  render_pass_id: Option<lambda::render::ResourceId>,
  render_pipeline_id: Option<lambda::render::ResourceId>,
  /// Fitted view and its shared uniform, initialized on attachment.
  camera: Option<SceneCamera>,
  /// Current physical target width. Zero suspends the pass.
  width: u32,
  /// Current physical target height. Zero suspends the pass.
  height: u32,
}

impl Component<ComponentResult, String> for DemoComponent {
  fn on_attach(
    &mut self,
    render_context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    logging::info!("Attached the demo component to the renderer");
    (self.width, self.height) = render_context.surface_size();
    let camera = SceneCamera::new(render_context)?;

    let render_pass = render_pass::RenderPassBuilder::new().build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
    );

    let pipeline = pipeline::RenderPipelineBuilder::new()
      .with_layouts(&[camera.layout()])
      .with_culling(pipeline::CullingMode::None)
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        render_context.depth_format(),
        &render_pass,
        &self.vertex_shader,
        Some(&self.fragment_shader),
      );

    // Attach the render pass and pipeline to the render context
    self.render_pass_id = Some(render_context.attach_render_pass(render_pass));
    self.render_pipeline_id = Some(render_context.attach_pipeline(pipeline));

    logging::info!("Attached the DemoComponent.");
    self.camera = Some(camera);
    return Ok(ComponentResult::Success);
  }

  fn on_detach(
    self: &mut DemoComponent,
    _render_context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn event_mask(&self) -> EventMask {
    return EventMask::WINDOW | EventMask::KEYBOARD;
  }

  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    match event {
      WindowEvent::Resize { width, height } => {
        logging::info!("Window resized to {}x{}", width, height);
        self.width = *width;
        self.height = *height;
      }
      WindowEvent::Close => {
        logging::info!("Window closed");
      }
    }
    return Ok(());
  }

  fn on_keyboard_event(&mut self, event: &Key) -> Result<(), String> {
    match event {
      Key::Pressed {
        scan_code: _,
        virtual_key,
      } => {
        logging::debug!("Key pressed: {:?}", virtual_key);
      }
      Key::Released {
        scan_code: _,
        virtual_key,
      } => {
        logging::debug!("Key released: {:?}", virtual_key);
      }
      Key::ModifierPressed {
        modifier: _,
        virtual_key,
      } => {
        logging::debug!("Modifier pressed: {:?}", virtual_key);
      }
    }
    return Ok(());
  }

  fn on_update(
    self: &mut DemoComponent,
    last_frame: &std::time::Duration,
  ) -> Result<ComponentResult, String> {
    if last_frame.as_millis() > 20 {
      logging::warn!("Last frame took {}ms", last_frame.as_millis());
    }
    return Ok(ComponentResult::Success);
  }
  fn on_render(
    self: &mut DemoComponent,
    render_context: &mut lambda::render::RenderContext,
  ) -> Vec<RenderCommand> {
    let target =
      viewport::ViewportBuilder::new().build(self.width, self.height);
    let Some((viewport, bind_camera)) =
      self.camera.as_mut().and_then(|camera| {
        return camera.prepare(render_context, target, 0);
      })
    else {
      return Vec::new();
    };

    // Begin the pass first, then set pipeline/state inside
    return vec![
      RenderCommand::BeginRenderPass {
        render_pass: self
          .render_pass_id
          .expect("No render pass attached to the component"),
        viewport,
      },
      RenderCommand::SetPipeline {
        pipeline: self
          .render_pipeline_id
          .expect("No pipeline attached to the component"),
      },
      bind_camera,
      RenderCommand::Draw {
        vertices: 0..3,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
    ];
  }
}

impl Default for DemoComponent {
  /// Load in shaders upon creation.
  fn default() -> Self {
    // Specify virtual shaders to use for rendering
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

    // Create a shader builder to compile the shaders.
    let mut builder = ShaderBuilder::new();
    let vs = builder.build(triangle_vertex);
    let fs = builder.build(triangle_fragment);

    return DemoComponent {
      vertex_shader: vs,
      fragment_shader: fs,
      render_pass_id: None,
      render_pipeline_id: None,
      camera: None,
      width: 0,
      height: 0,
    };
  }
}

/// Run the triangle demo with an optional frame limit.
///
/// # Returns
/// Success after the demo finishes.
///
/// # Errors
/// Propagates invalid frame limits and bounded runtime failures.
fn main() -> Result<(), Box<dyn std::error::Error>> {
  let builder = ApplicationRuntimeBuilder::new("2D Triangle Demo")
    .with_renderer_configured_as(move |render_context_builder| {
      return render_context_builder.with_render_timeout(1_000_000_000);
    })
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(1200, 600)
        .with_name("2D Triangle Window");
    })
    .with_component(move |runtime, demo: DemoComponent| {
      return (runtime, demo);
    });

  return lambda_demos_render::run_demo(builder);
}
