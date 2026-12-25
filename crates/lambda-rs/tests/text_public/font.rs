//! Exercise public font ownership and diagnostics without a render context.

use std::{
  error::Error,
  io::ErrorKind,
  path::Path,
};

use lambda::text::{
  bundled,
  FaceStyle,
  Font,
  FontFamily,
  FontSource,
  TextError,
  TextLayoutBuilder,
};

/// Checks the packaged files as an application would, without fallback fonts.
///
/// # Panics
/// Panics if a face is missing, contains a Git LFS pointer, or cannot
/// shape the demo's Latin characters and numbers into visible ink.
#[test]
fn packaged_faces_cover_demo_labels_without_fallback() {
  for bytes in [
    bundled::OPEN_MONO,
    bundled::GOHUFONT,
    bundled::GEIST_PIXEL,
    bundled::DATATYPE,
  ] {
    let font = Font::from_bytes(bytes).unwrap();
    let family = FontFamily::new(&font);
    let label = TextLayoutBuilder::new(&family, 16.0)
      .build("North Harbor / Alex 0123456789 [b]Café 7[/b]")
      .unwrap();

    assert!(label.missing_ranges().is_empty());
    assert!(label.ink_bounds().is_some());
  }
}

/// Reads both outline formats by path and from temporary application bytes.
///
/// # Panics
/// Panics if a fixture cannot load or diagnostics expose font contents.
#[test]
fn accepts_standalone_fonts_and_retains_temporary_handles() {
  for name in ["latin-variable.ttf", "latin-cff.otf"] {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
      .join("assets/fonts")
      .join(name);
    let file = Font::from_file(&path).unwrap();
    let memory = Font::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
    let family = FontFamily::new(&file)
      .with_face(FaceStyle::Bold, &memory)
      .with_face(FaceStyle::Italic, &file)
      .with_face(FaceStyle::BoldItalic, &memory);
    drop((file, memory));

    let diagnostic = format!("{family:?}");
    assert_eq!(diagnostic, format!("{:?}", family.clone()));
    assert!(!diagnostic.contains(name));
    assert!(!diagnostic.contains("Lambda Test"));
    assert!(!diagnostic.contains('['));
  }
}

/// Rejects invalid bytes with a cause and no copy of the input in errors.
///
/// # Panics
/// Panics on incorrect attribution, exposure of input data, or success.
#[test]
fn invalid_memory_reports_a_parse_reason_without_input_bytes() {
  let error = Font::from_bytes(b"private font payload").unwrap_err();
  assert!(matches!(
    &error,
    TextError::InvalidFont { source: FontSource::Bytes, reason }
      if !reason.is_empty() && error.to_string().contains(reason)
  ));
  assert!(error.source().is_none());
  assert!(!format!("{error:?} {error}").contains("private font payload"));
}

/// Distinguishes a file read failure from an unsupported bitmap font.
///
/// # Panics
/// Panics if either error lacks its path, source kind, or underlying cause.
#[test]
fn file_diagnostics_preserve_the_path_and_failure_stage() {
  let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
  let missing = directory.join("missing.ttf");
  let error = Font::from_file(&missing).unwrap_err();
  assert!(matches!(
    &error,
    TextError::FontIo { path, cause }
      if path == &missing && cause.kind() == ErrorKind::NotFound
  ));
  assert!(error.source().is_some());
  assert!(error.to_string().contains("missing.ttf"));

  let bitmap = directory.join("bitmap.ttf");
  let error = Font::from_file(&bitmap).unwrap_err();
  assert!(matches!(
    &error,
    TextError::InvalidFont { source: FontSource::File(path), reason }
      if path == &bitmap && reason.contains("outlines")
  ));
  assert!(error.to_string().contains("bitmap.ttf"));
}
