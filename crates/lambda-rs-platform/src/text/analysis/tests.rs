//! Reference boundaries are hand-counted UTF-8 offsets and Unicode examples.

use super::{
  analyze,
  Direction,
  DIRECTION_VERSION,
  GRAPHEME_VERSION,
  SEGMENTATION_DATA_VERSION,
};

/// Ensures a data upgrade triggers explicit review of reference cases.
///
/// # Panics
/// Panics if a dependency selects a different Unicode or dictionary release.
#[test]
fn pins_the_data_used_for_boundaries_and_levels() {
  assert_eq!(GRAPHEME_VERSION, "18.0.0");
  assert_eq!(SEGMENTATION_DATA_VERSION, "49.0.0");
  assert_eq!(DIRECTION_VERSION, (16, 0, 0));
}

/// Checks decomposed Latin, Indic virama joining, and emoji sequences.
///
/// # Panics
/// Panics if a cluster splits, changes representation, or loses source bytes.
#[test]
fn preserves_graphemes_and_original_bytes() {
  let text = "e\u{301}क्ष👩‍💻🇹🇭";
  let paragraphs = analyze(text, "und", Direction::Auto).unwrap();
  let clusters = paragraphs[0].graphemes();
  let ranges: Vec<_> = clusters.iter().map(|item| item.bytes.clone()).collect();
  assert_eq!(ranges, [0..3, 3..12, 12..23, 23..31]);
  assert_eq!(&text[ranges[0].clone()], "e\u{301}");
  assert_eq!(&text[ranges[1].clone()], "क्ष");
}

/// Compares all mandatory controls after Arabic text before any width limit.
///
/// # Panics
/// Panics if a control changes the wrong paragraph or splits a CRLF pair.
#[test]
fn separates_mandatory_breaks_from_direction_resets() {
  for (control, reset) in [
    ("\u{b}", false),
    ("\u{c}", false),
    ("\u{2028}", false),
    ("\r", true),
    ("\n", true),
    ("\r\n", true),
    ("\u{85}", true),
    ("\u{2029}", true),
  ] {
    let text = format!("سلام{control}42");
    let paragraphs = analyze(&text, "ar", Direction::Auto).unwrap();
    assert_eq!(paragraphs.len(), if reset { 2 } else { 1 });
    assert_eq!(paragraphs[0].base_level(), 1);
    let first = &paragraphs[0].lines()[0];
    assert_eq!(first.bytes, 0..8);
    assert_eq!(first.terminator, 8..8 + control.len());
    assert_eq!(paragraphs[0].graphemes()[4].bytes, first.terminator);

    let last = paragraphs.last().unwrap();
    assert_eq!(last.base_level(), if reset { 0 } else { 1 });
    let line = last.lines().last().unwrap();
    assert_eq!(line.bytes, 8 + control.len()..text.len());
    let runs = last.visual_runs(line.graphemes.clone()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].level % 2, 0);

    let explicit = analyze(&text, "ar", Direction::RightToLeft).unwrap();
    assert!(explicit.iter().all(|paragraph| paragraph.base_level() == 1));
  }
}

/// Checks empty text, consecutive breaks and trailing empty lines.
///
/// # Panics
/// Panics if empty lines disappear or a line query accepts invalid indices.
#[test]
fn keeps_empty_lines_but_empty_input_has_no_paragraph() {
  assert!(analyze("", "und", Direction::Auto).unwrap().is_empty());
  let paragraphs = analyze("\r\n\u{b}\n", "und", Direction::Auto).unwrap();
  let ranges: Vec<_> = paragraphs
    .iter()
    .flat_map(|paragraph| paragraph.lines())
    .map(|line| line.bytes.clone())
    .collect();
  assert_eq!(ranges, [0..0, 2..2, 3..3, 4..4]);
  assert!(paragraphs[0].visual_runs(0..0).unwrap().is_empty());
  assert!(paragraphs[0].visual_runs(0..1).is_none());
  assert!(paragraphs[1].visual_runs(0..2).is_none());
  assert!(paragraphs[2].visual_runs(0..1).is_none());
}

/// Checks reordered runs, explicit bases and embedded directional isolates.
///
/// # Panics
/// Panics if a paragraph chooses the wrong strong character or visual order.
#[test]
fn resolves_embedded_runs_without_reversing_digits() {
  let paragraphs = analyze("אב 42", "he", Direction::Auto).unwrap();
  let paragraph = &paragraphs[0];
  assert_eq!(paragraph.base_level(), 1);
  let runs = paragraph.visual_runs(0..5).unwrap();
  assert_eq!(runs.len(), 2);
  assert_eq!(runs[0].graphemes, 3..5);
  assert_eq!(runs[0].level, 2);
  assert_eq!(runs[1].graphemes, 0..3);
  assert_eq!(runs[1].level, 1);

  let forced = analyze("אב 42", "he", Direction::LeftToRight).unwrap();
  assert_eq!(forced[0].base_level(), 0);
  assert_eq!(forced[0].visual_runs(0..2).unwrap()[0].level, 1);
  let isolated =
    analyze("\u{2067}אב\u{2069}A", "und", Direction::Auto).unwrap();
  assert_eq!(isolated[0].base_level(), 0);
  assert_eq!(isolated[0].visual_runs(1..3).unwrap()[0].level, 1);
}

/// Tests line-specific whitespace resets without losing paragraph context.
///
/// # Panics
/// Panics if the first line's trailing space retains its embedded level.
#[test]
fn resets_trailing_whitespace_when_wrapping() {
  let paragraphs = analyze("Aאב גד", "he", Direction::Auto).unwrap();
  let paragraph = &paragraphs[0];
  let full = paragraph.visual_runs(0..6).unwrap();
  let wrapped = paragraph.visual_runs(0..4).unwrap();
  assert_eq!(full.last().unwrap().level, 1);
  assert_eq!(wrapped.last().unwrap().graphemes, 3..4);
  assert_eq!(wrapped.last().unwrap().level, 0);
}

/// Verifies dictionary segmentation and Japanese punctuation constraints.
///
/// # Panics
/// Panics if words split internally or forbidden punctuation starts a line.
#[test]
fn uses_thai_words_and_japanese_punctuation() {
  for (text, language, expected) in [
    ("ภาษาไทย", "th-TH", &[12, 21][..]),
    ("「日」、本。", "ja-JP", &[12, 18][..]),
  ] {
    let paragraphs = analyze(text, language, Direction::Auto).unwrap();
    let breaks: Vec<_> = paragraphs[0]
      .graphemes()
      .iter()
      .filter(|cluster| cluster.can_break_after)
      .map(|cluster| cluster.bytes.end)
      .collect();
    assert_eq!(breaks, expected, "{text}");
  }
}

/// Distinguishes malformed language tags from well-formed unknown tags.
///
/// # Panics
/// Panics if validation depends on input length or an installed locale.
#[test]
fn validates_tags_without_requiring_a_known_language() {
  for tag in [
    "",
    "en_US",
    "en--US",
    "x-",
    "x-a-",
    "de-1901-1901",
    "en-a-us-a-ca",
    "x-longvalue",
  ] {
    assert!(analyze("", tag, Direction::Auto).is_err(), "{tag}");
  }
  let reference = analyze("one two", "und", Direction::Auto).unwrap();
  for tag in ["qaa", "zz-ZZ", "x-game", "i-klingon", "en-US-u-ca-gregory"] {
    let result = analyze("one two", tag, Direction::Auto).unwrap();
    assert_eq!(result[0].graphemes(), reference[0].graphemes());
  }
}
