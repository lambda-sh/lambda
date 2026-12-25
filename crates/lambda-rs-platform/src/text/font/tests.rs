//! Compare font parsing against the committed FontTools fixtures.

use super::{
  FontFace,
  OutlineBounds,
  OutlineCommand,
};

/// Embeds one fixture from the shared engine assets by filename.
macro_rules! fixture {
  ($name:literal) => {
    include_bytes!(concat!(
      env!("CARGO_MANIFEST_DIR"),
      "/../lambda-rs/assets/fonts/",
      $name
    ))
  };
}

/// A TrueType face with default weight 400 and width 100.
const VARIABLE: &[u8] = fixture!("latin-variable.ttf");
/// An OpenType face with cubic outlines and no combining acute.
const CUBIC: &[u8] = fixture!("latin-cff.otf");

/// Checks two sizes against independent design-unit values for both formats.
///
/// # Panics
/// Panics if a fixture fails to load or its metrics or coverage change.
#[test]
fn scales_known_metrics_without_pixel_rounding() {
  for (bytes, ascent, descent, capital, accented) in [
    (VARIABLE, 1069.0, 293.0, 639.0, 564.0),
    (CUBIC, 1000.0, 326.0, 544.0, 496.0),
  ] {
    let face = FontFace::from_bytes(bytes.to_vec()).unwrap();
    for size in [12.0, 27.5] {
      let metrics = face.metrics(size).unwrap();
      assert!((metrics.ascent - ascent * size / 1000.0).abs() < 0.0001);
      assert!((metrics.descent - descent * size / 1000.0).abs() < 0.0001);
      assert_eq!(metrics.line_gap, 0.0);

      for (character, width) in [('A', capital), ('é', accented)] {
        let glyph = face.glyph_index(character).unwrap();
        let advance = f32::from(face.advance(glyph).unwrap()) * metrics.scale;
        assert!((advance - width * size / 1000.0).abs() < 0.0001);
      }
    }

    for character in ' '..='~' {
      let glyph = face.glyph_index(character).unwrap();
      assert!(face.advance(glyph).is_some());
    }
  }
}

/// Verifies default variation axes through a shared glyph with a bold face.
///
/// # Panics
/// Panics if nominal IDs, advances, or default outlines change.
#[test]
fn uses_the_default_variable_instance() {
  let regular = FontFace::from_bytes(VARIABLE.to_vec()).unwrap();
  let bold = FontFace::from_bytes(fixture!("latin-bold.ttf").to_vec()).unwrap();
  let glyph = regular.glyph_index('A').unwrap();
  assert_eq!(bold.glyph_index('A'), Some(glyph));
  assert_eq!(regular.advance(glyph), Some(639));
  assert_eq!(bold.advance(glyph), Some(692));

  let mut commands = Vec::new();
  let bounds = regular.outline(glyph, &mut commands).unwrap();
  assert_eq!(bounds.minimum, [0, 0]);
  assert_eq!(bounds.maximum, [638, 717]);
  assert_ne!(bold.outline(glyph, &mut commands), Some(bounds));
}

/// Verifies curve types, contour closure, and path reuse for empty ink.
///
/// # Panics
/// Panics on missing paths, incorrect bounds, or stale commands.
#[test]
fn preserves_quadratic_and_cubic_contours() {
  let mut commands = Vec::new();
  for (bytes, minimum, maximum) in [
    (VARIABLE, [51, -10], [502, 724]),
    (CUBIC, [42, -12], [495, 668]),
  ] {
    let face = FontFace::from_bytes(bytes.to_vec()).unwrap();
    let glyph = face.glyph_index('S').unwrap();
    let bounds = face.outline(glyph, &mut commands).unwrap();
    assert_eq!(bounds, OutlineBounds { minimum, maximum });
    assert_eq!(face.bounds(glyph), Some(bounds));
    assert!(matches!(commands.first(), Some(OutlineCommand::Move(_))));
    assert_eq!(commands.last(), Some(&OutlineCommand::Close));
    assert!(commands.iter().any(|command| match command {
      OutlineCommand::Quadratic(..) => bytes == VARIABLE,
      OutlineCommand::Cubic(..) => bytes == CUBIC,
      _ => false,
    }));

    let space = face.glyph_index(' ').unwrap();
    assert!(face.advance(space).unwrap() > 0);
    assert_eq!(face.bounds(space), None);
    assert_eq!(face.outline(space, &mut commands), None);
    assert!(commands.is_empty());
    assert_eq!(face.bounds(u16::MAX), None);
    assert_eq!(face.outline(u16::MAX, &mut commands), None);
    assert_eq!(face.advance(u16::MAX), None);
  }
}

/// Checks coverage needed for style selection and whole-grapheme fallback.
///
/// # Panics
/// Panics if a named fixture cannot supply its expected characters or gaps.
#[test]
fn exposes_expected_coverage_and_gaps() {
  let cases: &[(&[u8], &str, char)] = &[
    (VARIABLE, "e\u{301}\u{fffd}", '日'),
    (CUBIC, "eé", '\u{301}'),
    (fixture!("latin-italic.ttf"), "Alex", 'ש'),
    (fixture!("latin-bold-italic.ttf"), "42", 'س'),
    (fixture!("arabic.ttf"), "سجّل 42 نقطة", 'A'),
    (fixture!("hebrew.ttf"), "שלום", 'A'),
    (fixture!("devanagari.ttf"), "नमस्ते क्ष", 'A'),
    (fixture!("thai.ttf"), "ภาษาไทย", 'A'),
    (fixture!("japanese.ttf"), "「日本語」、。", 'A'),
  ];

  for (bytes, covered, gap) in cases {
    let face = FontFace::from_bytes(bytes.to_vec()).unwrap();
    for character in covered.chars() {
      assert!(face.glyph_index(character).is_some(), "{character:?}");
    }
    assert_eq!(face.glyph_index(*gap), None);
  }
}

/// Ensures overflow and invalid sizes cannot poison later measurements.
///
/// # Panics
/// Panics if an invalid measurement succeeds or a valid retry fails.
#[test]
fn rejects_invalid_scales_and_overflow() {
  let face = FontFace::from_bytes(VARIABLE.to_vec()).unwrap();
  for size in [
    -1.0,
    0.0,
    f32::NAN,
    f32::INFINITY,
    f32::MAX,
    f32::from_bits(1),
  ] {
    assert_eq!(face.metrics(size), None);
  }
  assert!(face.metrics(16.0).is_some());
}

/// Checks failure reasons for unsupported inputs and truncated data.
///
/// # Panics
/// Panics if the parser accepts an unsupported face or loses the cause.
#[test]
fn rejects_collections_bitmaps_and_malformed_faces() {
  for bytes in [&[][..], b"bad!", &VARIABLE[..100]] {
    let reason = FontFace::from_bytes(bytes.to_vec()).unwrap_err();
    assert!(reason.contains("cannot parse"));
  }

  let bitmap = fixture!("bitmap.ttf");
  let reason = FontFace::from_bytes(bitmap.to_vec()).unwrap_err();
  assert!(reason.contains("outlines"));

  // Wrap a valid face in a single-member collection. Table offsets are
  // relative to the beginning of the collection, including its header.
  let mut collection = b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10".to_vec();
  collection.extend_from_slice(VARIABLE);
  let count = u16::from_be_bytes([VARIABLE[4], VARIABLE[5]]);
  let (records, _) = collection[28..].as_chunks_mut::<16>();
  for record in &mut records[..usize::from(count)] {
    let offset = u32::from_be_bytes(record[8..12].try_into().unwrap());
    record[8..12].copy_from_slice(&(offset + 16).to_be_bytes());
  }
  assert!(read_fonts::FontRef::from_index(&collection, 0).is_ok());
  let reason = FontFace::from_bytes(collection).unwrap_err();
  assert!(reason.contains("collections"));
}

/// Confirms required tables are checked even when the header is intact.
///
/// # Panics
/// Panics if a fixture table is absent or a damaged face loads.
#[test]
fn rejects_missing_layout_tables() {
  for (tag, expected) in [
    (b"head", "font header"),
    (b"maxp", "glyph count"),
    (b"cmap", "character map"),
    (b"hhea", "horizontal metrics"),
    (b"hmtx", "horizontal metrics"),
    (b"glyf", "outlines"),
    (b"loca", "outlines"),
  ] {
    let mut bytes = VARIABLE.to_vec();
    let (records, _) = bytes[12..].as_chunks_mut::<16>();
    let record = records
      .iter_mut()
      .find(|record| record[..4] == *tag)
      .unwrap();
    record[..4].fill(0);

    let reason = FontFace::from_bytes(bytes).unwrap_err();
    assert!(reason.contains(expected), "{reason}");
  }
}

/// Guards against silently substituting defaults for corrupt font metrics.
///
/// # Panics
/// Panics if a required fixture field is absent or the face loads without
/// a valid em size, glyph count or horizontal advance record.
#[test]
fn rejects_invalid_design_metrics_before_shaping() {
  // Each offset names a big-endian 16-bit field within its OpenType table.
  for (tag, offset, value, expected) in [
    (b"head", 18, 0_u16, "units per em"),
    (b"head", 18, 16_385, "units per em"),
    (b"maxp", 4, 0, "glyph"),
    (b"hhea", 34, 0, "horizontal metrics"),
    (b"hhea", 34, u16::MAX, "horizontal metrics"),
  ] {
    let face = read_fonts::FontRef::new(VARIABLE).unwrap();
    let record = face
      .table_directory()
      .table_records()
      .iter()
      .find(|record| record.tag() == read_fonts::types::Tag::new(tag))
      .unwrap();
    let start = record.offset() as usize + offset;
    let mut bytes = VARIABLE.to_vec();
    bytes[start..start + 2].copy_from_slice(&value.to_be_bytes());

    let reason = FontFace::from_bytes(bytes).unwrap_err();
    assert!(reason.contains(expected), "{reason}");
  }
}
