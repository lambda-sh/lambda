//! Shaping references produced independently with HarfBuzz 15.0.0 using
//! the pinned fonts, default features and UTF-8 clusters in design units.

use super::{
  writing_system,
  FontFace,
  ShapeRun,
};

/// Loads a shared reference font from the engine assets.
macro_rules! fixture {
  ($file:literal) => {
    FontFace::from_bytes(
      include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lambda-rs/assets/fonts/",
        $file
      ))
      .to_vec(),
    )
    .unwrap()
  };
}

/// Builds an isolated run with the default language and an explicit direction.
///
/// # Arguments
/// - `text` - Input whose glyphs are compared with a reference.
/// - `right_to_left` - Whether the reference uses a reversed run.
///
/// # Returns
/// A request borrowing the input with empty context on both sides.
fn request(text: &str, right_to_left: bool) -> ShapeRun<'_> {
  return ShapeRun {
    text,
    right_to_left,
    language: "und",
    before: "",
    after: "",
    script: writing_system(text),
  };
}

/// Compares Latin kerning, a single ligature and its two font-provided carets.
///
/// # Panics
/// Panics if the pinned face no longer matches the reference output.
#[test]
fn measures_kerned_pairs_and_ligature_carets() {
  let face = fixture!("latin-variable.ttf");
  let pair = face.shape(request("AV", false)).unwrap();
  assert_eq!(pair.len(), 2);
  assert_eq!((pair[0].index, pair[0].advance), (34, 599));
  assert_eq!((pair[1].index, pair[1].advance), (55, 600));
  assert_eq!(face.ligature_carets(34), None);

  let ligature = face.shape(request("ffi", false)).unwrap();
  assert_eq!(ligature.len(), 1);
  assert_eq!(ligature[0].index, 126);
  assert_eq!(ligature[0].advance, 946);
  assert_eq!(ligature[0].bytes, 0..3);
  assert_eq!(face.ligature_carets(126), Some(vec![315, 631]));
}

/// Checks actual shaping coverage independently of nominal character maps.
///
/// # Panics
/// Panics if composition changes the input range or hides a missing mark.
#[test]
fn distinguishes_composition_from_an_uncovered_mark() {
  let face = fixture!("latin-cff.otf");
  assert_eq!(face.glyph_index('\u{301}'), None);
  let combined = face.shape(request("e\u{301}", false)).unwrap();
  assert_eq!(combined.len(), 1);
  assert_eq!(combined[0].index, 58);
  assert_eq!(combined[0].advance, 496);
  assert_eq!(combined[0].bytes, 0..3);

  let missing = face.shape(request("x\u{301}", false)).unwrap();
  assert!(missing.iter().any(|glyph| glyph.index == 0));
  assert!(missing.iter().all(|glyph| glyph.bytes == (0..3)));
}

/// Compares reversed Arabic clusters, contextual forms and mark placement.
///
/// # Panics
/// Panics if joining, advances, mark offsets or cluster extents differ.
#[test]
fn preserves_context_and_positions_arabic_marks() {
  let face = fixture!("arabic.ttf");
  let glyphs = face.shape(request("سجّل", true)).unwrap();
  let output: Vec<_> = glyphs
    .iter()
    .map(|glyph| {
      return (
        glyph.index,
        glyph.bytes.clone(),
        glyph.advance,
        glyph.offset,
      );
    })
    .collect();
  assert_eq!(
    output,
    [
      (52, 6..8, 730, [0, 0]),
      (107, 2..6, 0, [-15, -106]),
      (101, 2..6, 0, [185, 2]),
      (17, 2..6, 637, [0, 0]),
      (26, 0..2, 784, [0, 0]),
    ]
  );

  let mut first = request("س", true);
  assert_eq!(face.shape(first).unwrap()[0].index, 23);
  first.after = "جّل";
  assert_eq!(face.shape(first).unwrap()[0].index, 26);
  let mut last = request("ل", true);
  last.before = "سجّ";
  assert_eq!(face.shape(last).unwrap()[0].index, 52);
}

/// Checks Hebrew visual order, Latin digits and an Indic conjunct.
///
/// # Panics
/// Panics if a reference glyph, advance or source cluster changes.
#[test]
fn matches_hebrew_digits_and_indic_references() {
  let hebrew = fixture!("hebrew.ttf");
  let glyphs = hebrew.shape(request("שלום", true)).unwrap();
  let order: Vec<_> = glyphs.iter().map(|glyph| glyph.index).collect();
  assert_eq!(order, [8, 51, 22, 40]);
  assert_eq!(glyphs[1].offset, [-10, 0]);
  assert_eq!(glyphs[1].bytes, 4..6);

  let arabic = fixture!("arabic.ttf");
  let digits = arabic.shape(request("42", false)).unwrap();
  assert_eq!([digits[0].index, digits[1].index], [82, 80]);

  let indic = fixture!("devanagari.ttf");
  let joined = indic.shape(request("क्ष", false)).unwrap();
  assert_eq!(joined.len(), 1);
  assert_eq!(joined[0].index, 21);
  assert_eq!(joined[0].advance, 717);
  assert_eq!(joined[0].bytes, 0..9);
}
