//! Font and text processing for Lambda's headless layout engine.

/// Embeds a demo font only in platform tests.
#[cfg(all(test, lambda_text_fixtures))]
macro_rules! font_fixture {
  ($name:literal) => {
    include_bytes!(concat!(
      env!("CARGO_MANIFEST_DIR"),
      "/../../demos/render/assets/fonts/fixtures/",
      $name
    ))
  };
}

pub mod analysis;
#[cfg(feature = "text-rasterization")]
pub mod bitmap;
#[cfg(feature = "text-rasterization")]
pub mod distance;
pub mod font;
pub mod shape;
