//! Width and direction tests using source offsets and independent advances.

use std::ops::Range;

use lambda::text::{
  Font,
  FontFamily,
  TextDirection,
  TextError,
  TextLayout,
  TextLayoutBuilder,
  TextWrap,
};

/// Builds a ten-pixel reference configuration from a pinned face.
macro_rules! builder {
  ($file:literal) => {
    TextLayoutBuilder::new(
      &FontFamily::new(
        &Font::from_bytes(include_bytes!(concat!(
          env!("CARGO_MANIFEST_DIR"),
          "/assets/fonts/",
          $file
        )))
        .unwrap(),
      ),
      10.0,
    )
  };
}

/// Collects visible byte ranges in line order.
///
/// # Arguments
/// - `layout` - Completed layout to inspect.
///
/// # Returns
/// One original UTF-8 range per line, excluding hard break bytes.
fn ranges(layout: &TextLayout) -> Vec<Range<usize>> {
  return layout
    .lines()
    .iter()
    .map(|line| line.bytes.clone())
    .collect();
}

/// Compares word, grapheme and no-wrap choices on identical input.
///
/// # Panics
/// Panics if a word break loses a space or if an unconstrained line wraps.
#[test]
fn prefers_the_last_fitting_word_boundary() {
  let base = builder!("latin-variable.ttf");
  let builder = base.clone().with_width(20.0);
  let words = builder.build("00 00").unwrap();
  assert_eq!(ranges(&words), [0..3, 3..5]);
  assert!((words.lines()[0].bounds.size[0] - 14.04).abs() < 0.01);

  let split = builder.clone().with_wrap(TextWrap::Grapheme);
  assert_eq!(ranges(&split.build("00 00").unwrap()), [0..4, 4..5]);

  let overflow = builder.with_wrap(TextWrap::None).build("00 00").unwrap();
  assert_eq!(overflow.lines().len(), 1);
  assert!(overflow.size()[0] > 20.0);

  for policy in [TextWrap::None, TextWrap::Word, TextWrap::Grapheme] {
    let layout = base.clone().with_wrap(policy).build("00 00\n00").unwrap();
    assert_eq!(ranges(&layout), [0..5, 6..8]);
  }
}

/// Ensures overlong words and overwide graphemes always advance intact.
///
/// # Panics
/// Panics if a combining sequence is split or the last line is dropped.
#[test]
fn advances_even_when_no_word_or_grapheme_fits() {
  let base = builder!("latin-variable.ttf");
  let narrow = base.clone().with_width(12.0).build("00000").unwrap();
  assert_eq!(ranges(&narrow), [0..2, 2..4, 4..5]);
  let tiny = base.with_width(0.01).build("x\u{301}é0").unwrap();
  assert_eq!(ranges(&tiny), [0..3, 3..5, 5..6]);
  assert!(tiny.lines().iter().all(|line| line.bounds.size[0] > 0.01));
}

/// Verifies mandatory breaks, directional inheritance, and paired CRLF.
///
/// # Panics
/// Panics if digits inherit the wrong direction or a break byte appears.
#[test]
fn distinguishes_line_and_paragraph_breaks_with_wrapping_off() {
  let base = builder!("arabic.ttf").with_wrap(TextWrap::None);
  for (separator, preserve) in [
    ("\u{b}", true),
    ("\u{c}", true),
    ("\u{2028}", true),
    ("\r", false),
    ("\n", false),
    ("\r\n", false),
    ("\u{85}", false),
    ("\u{2029}", false),
  ] {
    let text = format!("سلام{separator}42");
    for builder in [base.clone(), base.clone().with_width(100.0)] {
      let layout = builder.build(&text).unwrap();
      assert_eq!(ranges(&layout), [0..8, 8 + separator.len()..text.len()]);
      let digits = &layout.lines()[1];
      assert_eq!(digits.bounds.origin[0] > 0.0, preserve, "{separator:?}");
      assert!((digits.bounds.size[0] - 11.44).abs() < 0.01);
    }
  }
  let blank = base.build("\r\n\n\r\n").unwrap();
  assert_eq!(ranges(&blank), [0..0, 2..2, 3..3, 5..5]);
}

/// Confirms explicit directions preserve embedded glyphs and override Auto.
///
/// # Panics
/// Panics on incorrect physical alignment or changed text after wrapping.
#[test]
fn keeps_embedded_runs_in_their_paragraph() {
  let latin = FontFamily::new(
    &Font::from_bytes(include_bytes!("../../assets/fonts/latin-variable.ttf"))
      .unwrap(),
  );
  let base = builder!("hebrew.ttf")
    .with_fallback(&latin)
    .with_width(26.0);
  let source = "שלום 42";
  let auto = base.build(source).unwrap();
  assert_eq!(ranges(&auto), [0..9, 9..11]);
  assert!(auto.lines()[1].bounds.origin[0] > 0.0);
  let left = base
    .clone()
    .with_direction(TextDirection::LeftToRight)
    .build(source)
    .unwrap();
  assert_eq!(left.lines()[1].bounds.origin[0], 0.0);
  let right = base
    .with_direction(TextDirection::RightToLeft)
    .build("42")
    .unwrap();
  assert!(right.lines()[0].bounds.origin[0] > 0.0);
  assert_eq!(right.text(), "42");
}

/// Checks four-space tab stops at line starts and after visible glyphs.
///
/// # Panics
/// Panics if tab advances use a previous line's pen or consume missing ink.
#[test]
fn restarts_tab_stops_on_each_line() {
  let base = builder!("latin-variable.ttf");
  let layout = base.build("0\t0\n\t0\n\t\t").unwrap();
  for (line, expected) in layout.lines().iter().zip([16.12, 16.12, 20.8]) {
    assert!((line.bounds.size[0] - expected).abs() < 0.01);
  }
  assert!(layout.missing_ranges().is_empty());
  let wrapped = base.with_width(12.0).build("0\t0").unwrap();
  assert_eq!(ranges(&wrapped), [0..2, 2..3]);
}

/// Compares contextual line edges with independently shaped reference values.
///
/// # Panics
/// Panics if the old ligature or joining forms cross a line boundary.
#[test]
fn reshapes_ligatures_and_arabic_joining_at_final_edges() {
  let latin = builder!("latin-variable.ttf")
    .with_width(7.0)
    .build("ffi")
    .unwrap();
  assert_eq!(ranges(&latin), [0..2, 2..3]);
  assert!((latin.lines()[0].bounds.size[0] - 6.88).abs() < 0.01);
  let arabic = builder!("arabic.ttf")
    .with_width(17.0)
    .build("سسس")
    .unwrap();
  assert_eq!(ranges(&arabic), [0..2, 2..4, 4..6]);
  for line in arabic.lines() {
    assert!((line.bounds.size[0] - 12.09).abs() < 0.01);
  }
}

/// Tests exact Thai dictionary and Japanese punctuation break locations.
///
/// # Panics
/// Panics on a split word, misplaced closing punctuation or invalid offset.
#[test]
fn tailors_word_wrapping_to_the_language() {
  let thai = builder!("thai.ttf")
    .with_language("th-TH")
    .with_width(24.0)
    .build("ภาษาไทย")
    .unwrap();
  assert_eq!(ranges(&thai), [0..12, 12..21]);
  let japanese = builder!("japanese.ttf")
    .with_language("ja")
    .with_width(50.0)
    .build("「日」、本。")
    .unwrap();
  assert_eq!(ranges(&japanese), [0..12, 12..18]);
}

/// Ensures bad tags and width limits fail without invalidating prior layouts.
///
/// # Panics
/// Panics if the wrong field is reported or corrected settings cannot build.
#[test]
fn validates_width_and_language_at_build_time() {
  let base = builder!("latin-variable.ttf");
  for width in [0.0, -1.0, f32::INFINITY, f32::NAN] {
    assert!(matches!(
      base.clone().with_width(width).build(""),
      Err(TextError::InvalidStyle { field: "width", .. })
    ));
  }
  let invalid = base.with_language("not_a_tag");
  assert!(matches!(
    invalid.build("0"),
    Err(TextError::InvalidStyle {
      field: "language",
      ..
    })
  ));
  assert!(invalid.with_language("qaa").build("0").is_ok());
}
