//! Public measurements compared with independent design-unit font data.

use lambda::text::{
  Font,
  FontFamily,
  TextAlign,
  TextDirection,
  TextError,
  TextLayoutBuilder,
  TextSpan,
  TextWrap,
  VerticalAlign,
};

/// Loads the regular fixture as a family with no optional style assignments.
macro_rules! family {
  ($name:literal) => {
    FontFamily::new(&Font::from_bytes(font_fixture!($name)).unwrap())
  };
}

/// Checks a pair of logical pixel measurements against a fixed reference.
///
/// # Arguments
/// - `actual` - Observed position or extent.
/// - `expected` - Reference position or extent in the same coordinate space.
///
/// # Panics
/// Panics if either value differs by more than one hundredth of a pixel.
fn check(actual: [f32; 2], expected: [f32; 2]) {
  for (value, reference) in actual.into_iter().zip(expected) {
    assert!(
      (value - reference).abs() <= 0.01,
      "{actual:?} versus {expected:?}"
    );
  }
}

/// Checks independent maximum ascent and descent with the base face as floor.
///
/// # Panics
/// Panics if bounds ignore fallback, trailing spaces or empty line metrics.
#[test]
fn measures_mixed_faces_and_blank_lines() {
  let layout = TextLayoutBuilder::new(&family!("latin-cff.otf"), 100.0)
    .with_fallback(&family!("latin-variable.ttf"))
    .build("x\u{301}\n \n")
    .unwrap();
  assert_eq!(layout.lines().len(), 3);
  let lines = layout.lines();
  check(lines[0].bounds.size, [52.9, 139.5]);
  check(lines[1].bounds.size, [20.0, 132.6]);
  check(lines[2].bounds.size, [0.0, 132.6]);
  check([lines[0].baseline, lines[1].baseline], [106.9, 239.5]);
  check(
    [lines[2].bounds.origin[1], lines[2].baseline],
    [272.1, 372.1],
  );
  check(layout.size(), [52.9, 404.7]);
}

/// Separates advance bounds from overhangs and whitespace-only ink.
///
/// # Panics
/// Panics if the renderer would clip a negative bearing or draw spaces.
#[test]
fn distinguishes_ink_advance_and_empty_content() {
  let builder = TextLayoutBuilder::new(&family!("latin-italic.ttf"), 100.0);
  let label = builder.build("A ").unwrap();
  check(label.size(), [82.2, 136.2]);
  let ink = label.ink_bounds().unwrap();
  check(ink.origin, [-5.7, 35.5]);
  check(ink.size, [57.0, 71.4]);

  let whitespace = builder.build("  ").unwrap();
  check(whitespace.size(), [52.0, 136.2]);
  assert_eq!(whitespace.ink_bounds(), None);
  let empty = builder
    .with_width(100.0)
    .with_height(80.0)
    .with_vertical_align(VerticalAlign::Bottom)
    .build("")
    .unwrap();
  assert_eq!(empty.size(), [0.0; 2]);
  assert_eq!(empty.ink_bounds(), None);
  assert!(empty.lines().is_empty());
}

/// Verifies all directional and physical alignment modes at fractional offsets.
///
/// # Panics
/// Panics if alignment changes the measured size or leaves ink behind.
#[test]
fn aligns_line_bounds_and_ink_in_both_directions() {
  let builder = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 100.0)
    .with_width(100.0);
  for (alignment, left, right) in [
    (TextAlign::Start, 0.0, 36.1),
    (TextAlign::End, 36.1, 0.0),
    (TextAlign::Center, 18.05, 18.05),
    (TextAlign::Left, 0.0, 0.0),
    (TextAlign::Right, 36.1, 36.1),
  ] {
    for (direction, offset) in [
      (TextDirection::LeftToRight, left),
      (TextDirection::RightToLeft, right),
    ] {
      let layout = builder
        .clone()
        .with_direction(direction)
        .with_align(alignment)
        .build("A")
        .unwrap();
      check(layout.size(), [63.9, 136.2]);
      check(layout.lines()[0].bounds.origin, [offset, 0.0]);
      let ink = layout.ink_bounds().unwrap();
      check(ink.origin, [offset, 35.2]);
      check(ink.size, [63.8, 71.7]);
    }
  }
}

/// Verifies vertical alignment and negative space without clipping either line.
///
/// # Panics
/// Panics if an overflowing line disappears or any baseline fails to shift.
#[test]
fn offsets_the_whole_block_even_when_it_overflows() {
  let builder = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 100.0)
    .with_width(40.0)
    .with_wrap(TextWrap::None)
    .with_align(TextAlign::Right);
  for (height, alignment, offset) in [
    (300.0, VerticalAlign::Top, 0.0),
    (300.0, VerticalAlign::Middle, 13.8),
    (300.0, VerticalAlign::Bottom, 27.6),
    (100.0, VerticalAlign::Middle, -86.2),
    (100.0, VerticalAlign::Bottom, -172.4),
  ] {
    let layout = builder
      .clone()
      .with_height(height)
      .with_vertical_align(alignment)
      .build("A\nA")
      .unwrap();
    check(layout.size(), [63.9, 272.4]);
    assert_eq!(layout.lines().len(), 2);
    check(layout.lines()[0].bounds.origin, [-23.9, offset]);
    check(layout.lines()[1].bounds.origin, [-23.9, offset + 136.2]);
    check(
      [layout.lines()[0].baseline, layout.lines()[1].baseline],
      [offset + 106.9, offset + 243.1],
    );
    let ink = layout.ink_bounds().unwrap();
    check(ink.origin, [-23.9, offset + 35.2]);
    check(ink.size, [63.8, 207.9]);
  }
}

/// Exercises overwritten settings, invalid heights and accumulated overflow.
///
/// # Panics
/// Panics if validation mutates prior layouts or publishes infinite geometry.
#[test]
fn validates_final_constraints_without_altering_previous_layouts() {
  let family = family!("latin-variable.ttf");
  let builder = TextLayoutBuilder::new(&family, 100.0)
    .with_height(f32::NAN)
    .with_height(150.0)
    .with_width(-1.0)
    .with_width(80.0)
    .with_vertical_align(VerticalAlign::Top)
    .with_vertical_align(VerticalAlign::Bottom)
    .with_align(TextAlign::Left)
    .with_align(TextAlign::Center);
  let saved = builder.build("A").unwrap();
  for height in [0.0, -1.0, f32::NAN, f32::INFINITY] {
    assert!(matches!(
      builder.clone().with_height(height).build("A"),
      Err(TextError::InvalidStyle {
        field: "height",
        ..
      })
    ));
  }
  assert!(matches!(
    TextLayoutBuilder::new(&family, f32::MAX / 2.0).build("\n"),
    Err(TextError::LayoutFailed { .. })
  ));
  check(saved.lines()[0].bounds.origin, [8.05, 13.8]);
  assert_eq!(saved.lines(), builder.build("A").unwrap().lines());
}

/// A synthetic box must fit its own line even above the base em size.
///
/// # Panics
/// Panics if replacement ink overlaps the previous line or its selection
/// omits part of the box.
#[test]
fn reserves_ascent_for_a_large_missing_box() {
  let layout = TextLayoutBuilder::new(&family!("latin-cff.otf"), 12.0)
    .build_spans(&[TextSpan::new(" \n"), TextSpan::new("漢").with_size(72.0)])
    .unwrap();
  let line = &layout.lines()[1];
  let ink = layout.ink_bounds().unwrap();
  check(ink.size, [72.0; 2]);
  check(ink.origin, [0.0, layout.lines()[0].bounds.size[1]]);
  check(
    [line.baseline - line.bounds.origin[1], line.bounds.size[1]],
    [72.0, 75.912],
  );
  let mut selection = Vec::new();
  layout
    .selection_rects(2..layout.text().len(), &mut selection)
    .unwrap();
  assert_eq!(selection, [line.bounds]);
}
