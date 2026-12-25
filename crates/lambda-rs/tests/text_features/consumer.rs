//! Run layout and record commands without requesting a window or device.

#[cfg(any(feature = "complete", feature = "unified"))]
include!("example.rs");

mod panel {
  include!("panel.rs");
}

/// Recognizes a text command with an exhaustive downstream match.
///
/// # Arguments
/// - `command` - A command seen by the application after feature resolution.
///
/// # Returns
/// True for a text batch and false for every other command.
#[allow(deprecated)]
fn draws_text(command: &lambda::render::command::RenderCommand) -> bool {
  use lambda::render::command::RenderCommand::*;

  return match command {
    #[cfg(any(feature = "typed", feature = "complete", feature = "unified"))]
    DrawText { .. } => true,
    SetViewport { .. }
    | SetScissor { .. }
    | SetViewportAndScissor { .. }
    | SetViewports { .. }
    | SetScissors { .. }
    | SetPipeline { .. }
    | BeginRenderPass { .. }
    | BeginRenderPassTo { .. }
    | EndRenderPass
    | SetStencilReference { .. }
    | Immediates { .. }
    | BindVertexBuffer { .. }
    | BindIndexBuffer { .. }
    | Draw { .. }
    | DrawIndexed { .. }
    | SetBindGroup { .. } => false,
  };
}

/// Exercises the public items promised to this consumer.
///
/// # Panics
/// Fails on a missing fixture, unexpected geometry or wrong command variant.
fn main() {
  use lambda::render::command::RenderCommand as Command;
  use Command::*;

  assert!(!draws_text(&Command::EndRenderPass));
  let panel = panel::panel(0, 1);
  assert!(matches!(&panel[2], SetScissor { rect } if rect.x == 500));
  assert!(matches!(&panel[3], SetViewport { viewport } if viewport.x == 400));

  #[cfg(any(feature = "layout", feature = "typed"))]
  {
    use lambda::text::{
      Font,
      FontFamily,
      TextLayoutBuilder,
      TextSpan,
    };

    let font =
      Font::from_bytes(include_bytes!("fonts/latin-variable.ttf")).unwrap();
    let layout = TextLayoutBuilder::new(&FontFamily::new(&font), 16.0)
      .build_spans(&[TextSpan::new("[b]Alex[/b]")])
      .unwrap();
    assert_eq!(layout.text(), "[b]Alex[/b]");
    assert!(layout.size()[0] > 0.0);

    #[cfg(feature = "typed")]
    {
      use lambda::render::text::{
        TextBatch,
        TextDraw,
      };

      let mut batch = TextBatch::new();
      batch.push(TextDraw::screen(&layout, [12.0, 24.0]));
      assert!(draws_text(&Command::DrawText { batch }));
    }
  }

  #[cfg(any(feature = "complete", feature = "unified"))]
  {
    use lambda::render::{
      camera::Camera2DBuilder,
      viewport::ViewportBuilder,
    };

    let regular = include_bytes!("fonts/latin-variable.ttf");
    let bold = include_bytes!("fonts/latin-bold.ttf");
    let label = label(regular, bold).unwrap();
    assert_eq!(label.text(), "Alex earned 42 points");

    let latin = FontFamily::new(&Font::from_bytes(regular).unwrap())
      .with_face(FaceStyle::Bold, &Font::from_bytes(bold).unwrap());
    let arabic = FontFamily::new(
      &Font::from_bytes(include_bytes!("fonts/arabic.ttf")).unwrap(),
    );
    let layout = message(&arabic, &latin).unwrap();
    assert!(layout.missing_ranges().is_empty());

    let viewport = ViewportBuilder::new().build(800, 600);
    let camera = Camera2DBuilder::new().build(&viewport).unwrap();
    let commands = frame(0, &viewport, &camera, &layout);
    assert!(draws_text(&commands[1]));

    #[cfg(feature = "unified")]
    assert!(draws_text(&Command::DrawText {
      batch: overlay::TextBatch::new(),
    }));
  }
}
