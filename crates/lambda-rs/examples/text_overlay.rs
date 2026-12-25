//! Present a triangle and retained label together, then close the window.
//! Pass a font path as the first argument or use the checkout's demo face.
#![allow(clippy::needless_return)]

use lambda::{
  render::{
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
    text::{
      TextBatch,
      TextDraw,
    },
    viewport::ViewportBuilder,
    window::{
      run_window_loop,
      WindowBuilder,
      WindowLoopEvent,
    },
    RenderContext,
    RenderContextBuilder,
  },
  text::{
    Font,
    FontFamily,
    TextLayoutBuilder,
  },
};

/// Draws a single scene and overlay with one surface acquisition.
///
/// # Arguments
/// - `context` - Live renderer created on the first resume.
///
/// # Returns
/// Success after the combined list reaches presentation.
///
/// # Errors
/// Reports font, shader, layout, render or presentation failures.
fn present(context: &mut RenderContext) -> Result<(), String> {
  let mut compiler = ShaderBuilder::new();
  let vertex = compiler.try_build(VirtualShader::Source {
    source: include_str!("../assets/shaders/triangle.vert").into(),
    kind: ShaderKind::Vertex,
    name: "triangle.vert".into(),
    entry_point: "main".into(),
  })?;
  let fragment = compiler.try_build(VirtualShader::Source {
    source: include_str!("../assets/shaders/triangle.frag").into(),
    kind: ShaderKind::Fragment,
    name: "triangle.frag".into(),
    entry_point: "main".into(),
  })?;
  let pass = RenderPassBuilder::new()
    .with_clear_color([0.01, 0.02, 0.04, 1.0])
    .build(
      context.gpu(),
      context.surface_format(),
      context.depth_format(),
    );
  let pipeline = RenderPipelineBuilder::new()
    .with_culling(CullingMode::None)
    .build(
      context.gpu(),
      context.surface_format(),
      context.depth_format(),
      &pass,
      &vertex,
      Some(&fragment),
    );
  let render_pass = context.attach_render_pass(pass);
  let pipeline = context.attach_pipeline(pipeline);

  let path = std::env::args_os()
    .nth(1)
    .map(std::path::PathBuf::from)
    .unwrap_or_else(|| {
      std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../demos/render/assets/fonts/fixtures/latin-variable.ttf")
    });
  let font = Font::from_file(&path).map_err(|error| error.to_string())?;
  let label = TextLayoutBuilder::new(&FontFamily::new(&font), 24.0)
    .build("Triangle")
    .map_err(|error| error.to_string())?;
  let mut batch = TextBatch::new();
  batch.push(TextDraw::screen(&label, [16.0, 12.0]));
  let (width, height) = context.surface_size();
  let presented = context
    .try_render(vec![
      RenderCommand::BeginRenderPass {
        render_pass,
        viewport: ViewportBuilder::new().build(width, height),
      },
      RenderCommand::SetPipeline { pipeline },
      RenderCommand::Draw {
        vertices: 0..3,
        instances: 0..1,
      },
      RenderCommand::DrawText { batch },
      RenderCommand::EndRenderPass,
    ])
    .map_err(|error| format!("Scene submission failed: {error:?}"))?;
  if !presented {
    return Err("The scene did not reach presentation".into());
  }
  println!("Presented the triangle and label in one frame.");
  return Ok(());
}

/// Runs the single-frame surface check on the native main thread.
///
/// # Returns
/// Success when the scene and overlay reach presentation together.
///
/// # Errors
/// Reports initialization, event loop, early closure or drawing failures.
///
/// # Panics
/// Some platforms require native event loop creation on the main thread.
fn main() -> Result<(), String> {
  let mut presented = false;
  run_window_loop(
    |context| {
      let window = WindowBuilder::new()
        .with_name("Text overlay")
        .with_dimensions(480, 320)
        .build(context)?;
      let renderer = RenderContextBuilder::new("Text overlay")
        .build(&window)
        .map_err(|error| error.to_string())?;
      return Ok((renderer, window));
    },
    |(renderer, window), context, event| {
      // The native loop can deliver queued redraws while exit is pending.
      if presented {
        return Ok(());
      }
      match event {
        WindowLoopEvent::Resumed => window.redraw(),
        WindowLoopEvent::Resized { width, height } => {
          renderer.resize(width, height)
        }
        WindowLoopEvent::RedrawRequested => {
          present(renderer)?;
          presented = true;
          context.exit();
        }
        WindowLoopEvent::CloseRequested => {
          return Err("Closed before drawing".into())
        }
        WindowLoopEvent::Suspended => {}
      }
      return Ok(());
    },
  )?;
  if !presented {
    return Err("Event loop exited before presentation".into());
  }
  return Ok(());
}
