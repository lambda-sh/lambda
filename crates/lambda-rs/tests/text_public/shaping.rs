//! Headless shaping and fallback through the public text API.

use lambda::text::{
  Font,
  FontFamily,
  TextError,
  TextLayoutBuilder,
};

/// Loads a pinned fixture from the shared engine assets.
macro_rules! family {
  ($file:literal) => {
    FontFamily::new(
      &Font::from_bytes(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/fonts/",
        $file
      )))
      .unwrap(),
    )
  };
}

/// Compares a logical width with an independent shaping result.
///
/// # Arguments
/// - `actual` - Measured advance in logical pixels.
/// - `expected` - HarfBuzz reference scaled to the requested em size.
///
/// # Panics
/// Panics on a deviation of at least one hundredth of a pixel.
fn check_width(actual: f32, expected: f32) {
  assert!(
    (actual - expected).abs() < 0.01,
    "{actual} versus {expected}"
  );
}

/// Verifies printable characters, kerning, ligatures and source retention.
///
/// # Panics
/// Panics if shaping fails or default Latin features change.
#[test]
fn retains_latin_after_releasing_sources_and_fonts() {
  let layout = {
    let text: String = (' '..='~').collect();
    let builder = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 20.0);
    check_width(builder.build("AV").unwrap().size()[0], 23.98);
    check_width(builder.build("ffi").unwrap().size()[0], 18.92);
    builder.build(&text).unwrap().clone()
  };

  assert_eq!(layout.text().len(), 95);
  assert_eq!(layout.lines().len(), 1);
  assert!(layout.missing_ranges().is_empty());
  assert!(layout.ink_bounds().is_some());
  assert!(!format!("{layout:?}").contains(layout.text()));
}

/// Checks that a face can compose e plus acute but must fall back for x.
///
/// # Panics
/// Panics if nominal coverage wins over shaping or the input is normalized.
#[test]
fn selects_the_first_face_that_shapes_the_entire_grapheme() {
  let primary = family!("latin-cff.otf");
  let fallback = family!("latin-variable.ttf");
  let builder =
    TextLayoutBuilder::new(&primary, 100.0).with_fallback(&fallback);
  let composed = builder.build("e\u{301}").unwrap();
  check_width(composed.size()[0], 49.6);
  assert_eq!(composed.text(), "e\u{301}");
  assert_eq!(composed.lines()[0].bytes, 0..3);
  assert!(composed.missing_ranges().is_empty());

  let together = builder.build("x\u{301}").unwrap();
  let expected = TextLayoutBuilder::new(&fallback, 100.0)
    .build("x\u{301}")
    .unwrap();
  check_width(together.size()[0], 52.9);
  assert_eq!(together.ink_bounds(), expected.ink_bounds());
  assert!(together.missing_ranges().is_empty());

  let mixed = builder.build("Ax\u{301}A").unwrap();
  check_width(mixed.size()[0], 54.4 + 52.9 + 54.4);
  assert!(mixed.missing_ranges().is_empty());
}

/// Checks contextual Arabic, an Indic conjunct and mixed-direction coverage.
///
/// # Panics
/// Panics if a joined run is broken or fallback changes the visible bytes.
#[test]
fn shapes_multilingual_runs_and_embedded_digits() {
  let builder = TextLayoutBuilder::new(&family!("arabic.ttf"), 100.0)
    .with_fallback(&family!("latin-variable.ttf"))
    .with_fallback(&family!("hebrew.ttf"))
    .with_fallback(&family!("devanagari.ttf"));
  check_width(builder.build("سجّل").unwrap().size()[0], 215.1);
  check_width(builder.build("שלום").unwrap().size()[0], 222.7);
  check_width(builder.build("क्ष").unwrap().size()[0], 71.7);
  let message = "سجّل Alex 42 نقطة שלום क्ष";
  let layout = builder.build(message).unwrap();
  assert_eq!(layout.text(), message);
  assert!(
    layout.missing_ranges().is_empty(),
    "{:?}",
    layout.missing_ranges()
  );
}

/// Checks visible replacements and source ordering for reversed text.
///
/// # Panics
/// Panics if a fallback splits a grapheme or records ranges in visual order.
#[test]
fn replaces_missing_graphemes_once_in_logical_order() {
  let latin = family!("latin-variable.ttf");
  let builder = TextLayoutBuilder::new(&latin, 24.0);
  let missing = builder.build("ש\u{5b0}ב").unwrap();
  assert_eq!(missing.missing_ranges(), &[0..4, 4..6]);
  let literal = builder.build("��").unwrap();
  assert_eq!(missing.ink_bounds(), literal.ink_bounds());
  assert!(literal.missing_ranges().is_empty());

  let without_replacement =
    TextLayoutBuilder::new(&family!("latin-cff.otf"), 24.0);
  let boxed = without_replacement.build("x\u{301}").unwrap();
  assert_eq!(boxed.missing_ranges().len(), 1);
  assert_eq!(boxed.missing_ranges()[0], 0..3);
  assert_eq!(boxed.size()[0], 24.0);
  assert_eq!(boxed.ink_bounds().unwrap().size, [24.0, 24.0]);
}

/// Verifies empty input, ignorable controls, and literal markup brackets.
///
/// # Panics
/// Panics on unexpected ink, missing glyphs or interpreted markup.
#[test]
fn keeps_controls_in_text_without_rendering_replacements() {
  let builder = TextLayoutBuilder::new(&family!("latin-cff.otf"), 18.0);
  let empty = builder.build("").unwrap();
  assert!(empty.lines().is_empty());
  assert_eq!(empty.size(), [0.0; 2]);
  assert!(empty.ink_bounds().is_none());

  let controls = "\u{200e}\u{2067}\u{200f}\u{2069}\u{200d}";
  let layout = builder.build(controls).unwrap();
  assert_eq!(layout.text(), controls);
  assert!(layout.missing_ranges().is_empty());
  assert!(layout.ink_bounds().is_none());
  assert_eq!(layout.size()[0], 0.0);
  assert_eq!(builder.build("[b]Alex[/b]").unwrap().text(), "[b]Alex[/b]");
}

/// Checks invalid sizes and arithmetic overflow before publishing geometry.
///
/// # Panics
/// Panics if an invalid setting succeeds or loses its machine-readable fields.
#[test]
fn reports_bad_sizes_and_metric_overflow() {
  let family = family!("latin-variable.ttf");
  for size in [0.0, -1.0, f32::NAN, f32::INFINITY] {
    let builder = TextLayoutBuilder::new(&family, size);
    assert!(matches!(
      builder.build(""),
      Err(TextError::InvalidStyle {
        field: "size",
        span: None,
        ..
      })
    ));
  }
  let huge = TextLayoutBuilder::new(&family, f32::MAX);
  assert!(
    matches!(huge.build("A"), Err(TextError::LayoutFailed { bytes, .. }) if bytes == (0..1))
  );
}
