//! Styled input and paint-only changes through the headless text API.

use lambda::text::{
  FaceStyle,
  Font,
  FontFamily,
  TextError,
  TextLayoutBuilder,
  TextSpan,
};

/// Linear yellow used for the points label and hover feedback.
const YELLOW: [f32; 4] = [1.0, 1.0, 0.0, 1.0];

/// Loads a test face from the pinned, redistributable fixtures.
///
/// # Arguments
/// - `file` - File name relative to the shared font fixtures.
///
/// # Returns
/// An immutable handle to the fixture.
///
/// # Panics
/// Panics if the requested fixture cannot be loaded.
fn font(file: &str) -> Font {
  let directory = std::path::Path::new(font_fixture_path!(""));
  return Font::from_file(&directory.join(file)).unwrap();
}

/// Creates the regular and bold variants for the example labels.
///
/// # Returns
/// The shared Latin fixture family.
///
/// # Panics
/// Panics if either fixture is unavailable.
fn latin() -> FontFamily {
  return FontFamily::new(&font("latin-variable.ttf"))
    .with_face(FaceStyle::Bold, &font("latin-bold.ttf"));
}

/// Checks that neither plain nor typed text interprets bracket syntax.
///
/// # Panics
/// Panics if original bytes change or empty spans affect geometry.
#[test]
fn joins_literal_spans_and_skips_empty_content() {
  let builder = TextLayoutBuilder::new(&latin(), 16.0);
  let plain = builder.build("[[ [b]Alex[/b] [unknown]").unwrap();
  let styled = builder
    .build_spans(&[
      TextSpan::new("[[ [b]"),
      TextSpan::new("").with_size(100.0),
      TextSpan::new("Alex[/b] [unknown]"),
    ])
    .unwrap();

  assert_eq!(styled.text(), "[[ [b]Alex[/b] [unknown]");
  assert_eq!(styled.text(), plain.text());
  assert_eq!(styled.lines(), plain.lines());
  assert_eq!(styled.ink_bounds(), plain.ink_bounds());
  assert!(builder.build_spans(&[]).unwrap().lines().is_empty());
  assert!(builder
    .build_spans(&[TextSpan::new("")])
    .unwrap()
    .text()
    .is_empty());
}

/// Checks per-span overrides against independent advances in font units.
///
/// # Panics
/// Panics on inherited styles, ignored overrides or incorrect line height.
#[test]
fn resets_family_size_and_face_at_each_span() {
  let family = latin();
  let builder = TextLayoutBuilder::new(&family, 100.0);
  let other = FontFamily::new(&font("latin-cff.otf"));
  let layout = builder
    .build_spans(&[
      TextSpan::new("A").with_family(&other).with_size(50.0),
      TextSpan::new("A")
        .with_style(FaceStyle::Italic)
        .with_style(FaceStyle::Bold)
        .with_size(40.0)
        .with_size(200.0),
      TextSpan::new("A"),
    ])
    .unwrap();

  let expected = 54.4 * 0.5 + 69.2 * 2.0 + 63.9;
  assert!((layout.size()[0] - expected).abs() < 0.01);
  let tall =
    TextLayoutBuilder::new(&FontFamily::new(&font("latin-bold.ttf")), 200.0)
      .build("A")
      .unwrap();
  assert_eq!(layout.size()[1], tall.size()[1]);
  assert_eq!(layout.lines()[0].baseline, tall.lines()[0].baseline);
}

/// Exercises both specification examples with the same visible byte model.
///
/// # Panics
/// Panics on a missing glyph, an incorrect selection or a moved caret.
#[test]
fn measures_labels_and_repaints_a_name_in_mixed_direction_text() {
  let family = latin();
  let label = TextLayoutBuilder::new(&family, 16.0)
    .with_width(240.0)
    .build_spans(&[
      TextSpan::new("Alex").with_style(FaceStyle::Bold),
      TextSpan::new(" earned "),
      TextSpan::new("42").with_color(YELLOW),
      TextSpan::new(" points"),
    ])
    .unwrap();
  assert_eq!(label.text(), "Alex earned 42 points");
  let mut selection = Vec::new();
  label.selection_rects(0..4, &mut selection).unwrap();
  let bold = FontFamily::new(&font("latin-bold.ttf"));
  let width = TextLayoutBuilder::new(&bold, 16.0)
    .build("Alex")
    .unwrap()
    .size()[0];
  assert_eq!(selection.len(), 1);
  assert!((selection[0].size[0] - width).abs() < 0.01);

  let arabic = FontFamily::new(&font("arabic.ttf"));
  let message = TextLayoutBuilder::new(&arabic, 18.0)
    .with_fallback(&family)
    .with_language("ar")
    .with_width(260.0)
    .build_spans(&[
      TextSpan::new("سجّل "),
      TextSpan::new("Alex").with_style(FaceStyle::Bold),
      TextSpan::new(" 42 نقطة"),
    ])
    .unwrap();
  assert_eq!(message.text(), "سجّل Alex 42 نقطة");
  assert!(message.missing_ranges().is_empty());
  let start = "سجّل ".len();
  let hover = message.recolored(start..start + 4, YELLOW).unwrap();
  assert!(std::ptr::eq(hover.lines(), message.lines()));
  assert!(std::ptr::eq(hover.text(), message.text()));
  assert_eq!(hover.ink_bounds(), message.ink_bounds());
  for column in 0..260 {
    let point = [column as f32, 10.0];
    assert_eq!(
      hover.hit_test(point).unwrap(),
      message.hit_test(point).unwrap()
    );
  }
}

/// Verifies that color-only boundaries preserve ligatures, joins and wrapping.
///
/// # Panics
/// Panics if a paint boundary changes a glyph or line measurement.
#[test]
fn preserves_context_and_wrapping_across_paint_changes() {
  let family = FontFamily::new(&font("arabic.ttf"));
  let builder = TextLayoutBuilder::new(&family, 24.0)
    .with_fallback(&latin())
    .with_width(65.0);
  let plain = builder.build("سجّل ffi AV").unwrap();
  let styled = builder
    .build_spans(&[
      TextSpan::new("س").with_color(YELLOW),
      TextSpan::new("جّل f").with_family(&family),
      TextSpan::new("fi A").with_color(YELLOW),
      TextSpan::new("V"),
    ])
    .unwrap();
  assert!(plain.lines().len() > 1);
  assert_eq!(styled.lines(), plain.lines());
  assert_eq!(styled.ink_bounds(), plain.ink_bounds());
}

/// Verifies that every join uses the original extended grapheme boundaries.
///
/// # Panics
/// Panics if identical styles conceal a split cluster or line terminator.
#[test]
fn rejects_joins_inside_graphemes_and_hard_breaks() {
  let builder = TextLayoutBuilder::new(&latin(), 20.0);
  for (left, right) in [("Ae", "\u{301}"), ("a\r", "\n"), ("👩", "\u{200d}🔬")]
  {
    let result =
      builder.build_spans(&[TextSpan::new(left), TextSpan::new(right)]);
    assert!(
      matches!(result, Err(TextError::InvalidBoundary { byte }) if byte == left.len())
    );
  }
  let original = builder.build("e\u{301}").unwrap();
  assert!(matches!(
    original.recolored(1..3, YELLOW),
    Err(TextError::InvalidBoundary { byte: 1 })
  ));
  assert!(matches!(
    original.recolored(0..4, YELLOW),
    Err(TextError::InvalidRange { .. })
  ));
  let end = original.text().len();
  assert!(matches!(
    original.recolored(end..0, YELLOW),
    Err(TextError::InvalidRange { .. })
  ));
  assert!(original.recolored(0..end, YELLOW).is_ok());
}

/// Checks span-indexed errors and the separate paint validation path.
///
/// # Panics
/// Panics if invalid style data reaches a layout or a repaint succeeds.
#[test]
fn rejects_invalid_colors_and_sizes_with_source_context() {
  let builder = TextLayoutBuilder::new(&latin(), 16.0);
  let layout = builder.build("A").unwrap();
  for channel in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
    let color = [1.0, 0.5, 0.0, channel];
    let result = builder
      .build_spans(&[TextSpan::new(""), TextSpan::new("A").with_color(color)]);
    assert!(matches!(
      result,
      Err(TextError::InvalidStyle {
        field: "color",
        span: Some(1),
        ..
      })
    ));
    assert!(matches!(
      layout.recolored(0..1, color),
      Err(TextError::InvalidStyle {
        field: "color",
        span: None,
        ..
      })
    ));
  }
  for size in [f32::NAN, f32::INFINITY, 0.0, -20.0] {
    assert!(matches!(
      builder.build_spans(&[TextSpan::new("A").with_size(size)]),
      Err(TextError::InvalidStyle {
        field: "size",
        span: Some(0),
        ..
      })
    ));
  }
}

/// A requested style can resolve to an existing face in any family.
///
/// # Panics
/// Panics if a redundant style changes kerning, ligatures, or wrapping,
/// or if a real bold fallback loses its own metrics.
#[test]
fn shapes_across_styles_that_resolve_to_the_same_face() {
  let regular = FontFamily::new(&font("latin-variable.ttf"));
  let arabic = FontFamily::new(&font("arabic.ttf"));
  for builder in [
    TextLayoutBuilder::new(&regular, 20.0),
    TextLayoutBuilder::new(&regular, 20.0).with_fallback(&latin()),
    TextLayoutBuilder::new(&arabic, 20.0).with_fallback(&regular),
  ] {
    for (first, last) in [("A", "V"), ("f", "fi")] {
      let expected = builder.build(&format!("{first}{last}")).unwrap();
      let actual = builder
        .clone()
        .with_width(expected.size()[0] + 0.1)
        .build_spans(&[
          TextSpan::new(first),
          TextSpan::new(last).with_style(FaceStyle::Bold),
        ])
        .unwrap();
      assert_eq!(actual.lines(), expected.lines());
      assert_eq!(actual.ink_bounds(), expected.ink_bounds());
    }
  }

  let bold = [
    TextSpan::new("A"),
    TextSpan::new("V").with_style(FaceStyle::Bold),
  ];
  let family = latin();
  let expected = TextLayoutBuilder::new(&family, 20.0)
    .build_spans(&bold)
    .unwrap();
  let actual = TextLayoutBuilder::new(&arabic, 20.0)
    .with_fallback(&family)
    .build_spans(&bold)
    .unwrap();
  // The base families contribute different minimum line heights.
  let ink = actual.ink_bounds().unwrap().size;
  assert_eq!(ink, expected.ink_bounds().unwrap().size);
  let plain = TextLayoutBuilder::new(&regular, 20.0).build("AV").unwrap();
  assert_ne!(ink, plain.ink_bounds().unwrap().size);
}
