//! Verify retained data and identity without exposing cache keys publicly.

use std::{
  fs,
  io::Write,
  sync::Arc,
};

use super::{
  FaceStyle,
  Font,
  FontFamily,
};

/// Regular and bold fixtures share the same index for A.
const REGULAR: &[u8] =
  include_bytes!("../../../assets/fonts/latin-variable.ttf");
/// A second face with a wider A and a different contour.
const BOLD: &[u8] = include_bytes!("../../../assets/fonts/latin-bold.ttf");

/// Checks that clones share storage and fresh loads receive new identities.
///
/// # Panics
/// Panics if the input must outlive the font or identities are reused.
#[test]
fn cloning_retains_data_but_loading_identical_bytes_is_distinct() {
  let retained = {
    let mut bytes = REGULAR.to_vec();
    let font = Font::from_bytes(&bytes).unwrap();
    bytes.fill(0);
    let clone = font.clone();
    assert!(Arc::ptr_eq(&font.face, &clone.face));
    assert_eq!(font.identity, clone.identity);
    clone
  };

  let fresh = Font::from_bytes(REGULAR).unwrap();
  assert_ne!(fresh.identity, retained.identity);
  let glyph = retained.face.glyph_index('A').unwrap();
  assert_eq!(retained.face.advance(glyph), Some(639));
}

/// Compares the same glyph after replacing and then deleting its file.
///
/// # Panics
/// Panics on fixture I/O failures or stale or lost glyph data.
#[test]
fn replacing_a_path_preserves_the_old_face_and_rekeys_the_new_one() {
  let path = std::env::temp_dir()
    .join(format!("lambda-reload-{}.ttf", std::process::id()));
  fs::File::create_new(&path)
    .unwrap()
    .write_all(REGULAR)
    .unwrap();
  let retained = Font::from_file(&path).unwrap().clone();

  fs::write(&path, BOLD).unwrap();
  let replacement = Font::from_file(&path).unwrap();
  fs::remove_file(path).unwrap();

  assert_ne!(retained.identity, replacement.identity);
  let glyph = retained.face.glyph_index('A').unwrap();
  assert_eq!(replacement.face.glyph_index('A'), Some(glyph));
  assert_eq!(retained.face.advance(glyph), Some(639));
  assert_eq!(replacement.face.advance(glyph), Some(692));

  let mut original = Vec::new();
  let mut updated = Vec::new();
  retained.face.outline(glyph, &mut original).unwrap();
  replacement.face.outline(glyph, &mut updated).unwrap();
  assert_ne!(original, updated);
}

/// Ensures the last assignment wins without changing previous snapshots.
///
/// # Panics
/// Panics on incorrect style selection or shared mutable assignments.
#[test]
fn replacing_one_style_preserves_other_assignments() {
  let regular = Font::from_bytes(REGULAR).unwrap();
  let bold = Font::from_bytes(BOLD).unwrap();
  let italic =
    Font::from_bytes(include_bytes!("../../../assets/fonts/latin-italic.ttf"))
      .unwrap();
  let combined = Font::from_bytes(include_bytes!(
    "../../../assets/fonts/latin-bold-italic.ttf"
  ))
  .unwrap();

  let first = FontFamily::new(&regular)
    .with_face(FaceStyle::Bold, &regular)
    .with_face(FaceStyle::Italic, &italic)
    .with_face(FaceStyle::BoldItalic, &combined);
  let second = first
    .clone()
    .with_face(FaceStyle::Regular, &italic)
    .with_face(FaceStyle::Bold, &bold);

  assert_eq!(first.regular.identity, regular.identity);
  assert_eq!(first.bold.unwrap().identity, regular.identity);
  assert_eq!(second.regular.identity, italic.identity);
  assert_eq!(second.bold.unwrap().identity, bold.identity);
  assert_eq!(second.italic.unwrap().identity, italic.identity);
  assert_eq!(second.bold_italic.unwrap().identity, combined.identity);
}
