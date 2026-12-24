//! Downstream command ownership and diagnostic privacy.

use lambda::{
  render::{
    command::RenderCommand,
    text::{
      TextBatch,
      TextDraw,
    },
  },
  text::{
    Font,
    FontFamily,
    TextLayoutBuilder,
  },
};

/// Checks that a command outlives the caller and omits user text from logs.
///
/// # Panics
/// Fails if the fixture cannot be loaded or the command loses its snapshot.
#[test]
fn owns_its_label_without_printing_the_contents() {
  let command = {
    let font =
      Font::from_bytes(include_bytes!("../../assets/fonts/latin-variable.ttf"))
        .unwrap();
    let layout = TextLayoutBuilder::new(&FontFamily::new(&font), 18.0)
      .build("Private name")
      .unwrap();
    let mut batch = TextBatch::new();
    batch.push(TextDraw::screen(&layout, [1.25, 3.0]));
    let snapshot = RenderCommand::DrawText {
      batch: batch.clone(),
    };
    batch.clear();
    snapshot
  };
  let replay = command.clone();
  drop(command);
  let description = format!("{replay:?}");
  assert!(description.contains("1.25"));
  assert!(!description.contains("Private name"));
  assert!(!description.contains("FontFace"));
}
