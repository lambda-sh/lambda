//! Shared paths for the engine's tests and text benchmark.

/// Resolves a pinned demo fixture from the engine crate's manifest.
macro_rules! font_fixture_path {
  ($name:literal) => {
    concat!(
      env!("CARGO_MANIFEST_DIR"),
      "/../../demos/render/assets/fonts/fixtures/",
      $name
    )
  };
}

/// Embeds a fixture in a test or benchmark executable only.
macro_rules! font_fixture {
  ($name:literal) => {
    include_bytes!(font_fixture_path!($name))
  };
}
