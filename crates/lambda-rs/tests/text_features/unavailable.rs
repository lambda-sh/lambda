//! Compile failures for APIs excluded by the selected consumer features.

#[cfg(not(feature = "typed"))]
pub use lambda::render::text::TextBatch;
#[cfg(not(any(feature = "layout", feature = "typed")))]
pub use lambda::text::Font;

/// References only the items that the tested configuration must exclude.
fn main() {
  #[cfg(not(feature = "typed"))]
  {
    use lambda::render::command::RenderCommand;
    let _ =
      matches!(RenderCommand::EndRenderPass, RenderCommand::DrawText { .. });
  }

  #[cfg(any(feature = "layout", feature = "typed"))]
  let _ = lambda::text::TextLayoutBuilder::build_markup;
}
