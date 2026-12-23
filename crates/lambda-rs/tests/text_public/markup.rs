//! Public markup parser checks using visible geometry and original errors.

use lambda::text::{
  FaceStyle,
  Font,
  FontFamily,
  TextError,
  TextLayoutBuilder,
  TextSpan,
};

/// Constructs a label builder with four distinct fixture faces.
///
/// # Returns
/// A builder with the specification example's size and width.
///
/// # Panics
/// Panics if a fixture fails to load.
fn builder() -> TextLayoutBuilder {
  let load = |bytes: &[u8]| Font::from_bytes(bytes).unwrap();
  let family = FontFamily::new(&load(include_bytes!(
    "../../assets/fonts/latin-variable.ttf"
  )))
  .with_face(
    FaceStyle::Bold,
    &load(include_bytes!("../../assets/fonts/latin-bold.ttf")),
  )
  .with_face(
    FaceStyle::Italic,
    &load(include_bytes!("../../assets/fonts/latin-italic.ttf")),
  )
  .with_face(
    FaceStyle::BoldItalic,
    &load(include_bytes!("../../assets/fonts/latin-bold-italic.ttf")),
  );
  return TextLayoutBuilder::new(&family, 16.0).with_width(240.0);
}

/// Verifies that markup and typed spans yield the same visible selection.
///
/// # Panics
/// Panics if the specification's points label differs across input paths.
#[test]
fn produces_the_same_label_and_selection_as_typed_input() {
  let builder = builder();
  let parsed = builder
    .build_markup("[b]Alex[/b] earned [color=#FFFF00]42[/color] points")
    .unwrap();
  let typed = builder
    .build_spans(&[
      TextSpan::new("Alex").with_style(FaceStyle::Bold),
      TextSpan::new(" earned "),
      TextSpan::new("42").with_color([1.0, 1.0, 0.0, 1.0]),
      TextSpan::new(" points"),
    ])
    .unwrap();

  assert_eq!(parsed.text(), "Alex earned 42 points");
  assert_eq!(parsed.text(), typed.text());
  assert_eq!(parsed.lines(), typed.lines());
  assert_eq!(parsed.ink_bounds(), typed.ink_bounds());
  let mut name = Vec::new();
  let mut reference = Vec::new();
  parsed.selection_rects(0..4, &mut name).unwrap();
  typed.selection_rects(0..4, &mut reference).unwrap();
  assert_eq!(name, reference);
  assert_eq!(name.len(), 1);
}

/// Checks combined styles and restoration after closing an inner size.
///
/// # Panics
/// Panics if any nested override produces incorrect measurements.
#[test]
fn restores_size_and_combines_bold_and_italic() {
  let builder = builder();
  let parsed = builder
    .build_markup(concat!(
      "[size=20.5][i]A[b]A[/b][size=11]A[/size]A[/i][/size]",
      "[b][b]A[/b]A[/b]A"
    ))
    .unwrap();
  let italic = TextSpan::new("A")
    .with_style(FaceStyle::Italic)
    .with_size(20.5);
  let typed = builder
    .build_spans(&[
      italic.clone(),
      TextSpan::new("A")
        .with_style(FaceStyle::BoldItalic)
        .with_size(20.5),
      italic.clone().with_size(11.0),
      italic,
      TextSpan::new("AA").with_style(FaceStyle::Bold),
      TextSpan::new("A"),
    ])
    .unwrap();
  assert_eq!(parsed.lines(), typed.lines());
  assert_eq!(parsed.ink_bounds(), typed.ink_bounds());
}

/// Checks escaped bracket expansion and errors in visible byte coordinates.
///
/// # Panics
/// Panics on a changed literal, false markup error or incorrect join offset.
#[test]
fn expands_escapes_and_keeps_queries_in_visible_bytes() {
  let builder = builder();
  let label = builder.build_markup("é[[b] [b]A[/b]]] [[").unwrap();
  assert_eq!(label.text(), "é[b] A]] [");
  assert!(label.recolored(2..3, [1.0; 4]).is_ok());
  assert!(builder.build_markup("[b][/b]").unwrap().text().is_empty());
  assert!(matches!(
    builder.build_markup("[[e[b]\u{301}[/b]"),
    Err(TextError::InvalidBoundary { byte: 2 })
  ));
}

/// Checks the 32-tag bound even when all tags request the same style.
///
/// # Panics
/// Panics if valid depth fails or excess depth is accepted.
#[test]
fn enforces_the_open_tag_limit() {
  let builder = builder();
  let label = format!("{}A{}", "[b]".repeat(32), "[/b]".repeat(32));
  assert_eq!(builder.build_markup(&label).unwrap().text(), "A");
  assert!(matches!(
    builder.build_markup(&format!("[b]{label}[/b]")),
    Err(TextError::InvalidMarkup { byte: 96, .. })
  ));
}

/// Verifies precise source offsets for syntax errors after multibyte text.
///
/// # Panics
/// Panics on invalid grammar, incorrect byte offsets or failed builder reuse.
#[test]
fn reports_original_bracket_offsets_and_recovers() {
  let builder = builder();
  let prefix = "é[[[i]A[/i]";
  for invalid in [
    "[",
    "[]",
    "[B]",
    "[b ]",
    "[u]",
    "[/b]",
    "[b]open",
    "[color=FFFFFF]",
    "[color=#FFF]",
    "[color=#XX00ff]",
    "[color=#1234567]",
    "[color=#1234é]",
    "[size=0]",
    "[size=.5]",
    "[size=5.]",
    "[size=1.2.3]",
    "[size=+3]",
    "[size=-1]",
    "[size=1e2]",
    "[size=NaN]",
    "[size=1,5]",
    "[size=999999999999999999999999999999999999999999]",
  ] {
    let closing = if invalid.starts_with("[size=") {
      "A[/size]"
    } else if invalid.starts_with("[color=") {
      "A[/color]"
    } else {
      ""
    };
    let result = builder.build_markup(&format!("{prefix}{invalid}{closing}"));
    assert!(
      matches!(result, Err(TextError::InvalidMarkup {
      byte, ref reason
    }) if byte == prefix.len() && !reason.is_empty()),
      "{invalid} {result:?}"
    );
  }
  assert!(matches!(
    builder.build_markup("[b][i]é[/b][/i]"),
    Err(TextError::InvalidMarkup { byte: 8, .. })
  ));
  assert_eq!(builder.build_markup("[i]ok[/i]").unwrap().text(), "ok");
}
