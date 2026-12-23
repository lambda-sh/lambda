//! Public geometry checks against hand-positioned, independent reference cells.

use lambda::text::{
  Affinity::{
    self,
    Downstream,
    Upstream,
  },
  Font,
  FontFamily,
  TextError,
  TextLayoutBuilder,
  TextPosition,
  TextRect,
};

/// Makes a reference family with a fixed character map and kerning table.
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

/// Constructs a position for the visible input.
///
/// # Arguments
/// - `byte` - Candidate UTF-8 offset, including invalid offsets for error tests.
/// - `affinity` - Requested side of the boundary.
///
/// # Returns
/// A position ready to pass to a layout query.
fn position(byte: usize, affinity: Affinity) -> TextPosition {
  return TextPosition { byte, affinity };
}

/// Checks each hit against an exhaustive scan of reference glyph advances.
///
/// # Panics
/// Panics on an incorrect tie decision, run order or geometric round trip.
#[test]
fn compares_mixed_direction_hits_with_a_linear_reference() {
  let layout = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 1000.0)
    .with_fallback(&family!("hebrew.ttf"))
    .build("AאבZ")
    .unwrap();
  // Independent HarfBuzz advances in visual order are 639, 572, 632, 572.
  let stops = [
    (0.0_f32, position(0, Downstream)),
    (639.0, position(1, Upstream)),
    (639.0, position(5, Upstream)),
    (1211.0, position(3, Downstream)),
    (1211.0, position(3, Upstream)),
    (1843.0, position(1, Downstream)),
    (1843.0, position(5, Downstream)),
    (2415.0, position(6, Upstream)),
  ];
  for (coordinate, candidate) in stops {
    let rect = layout.caret(candidate).unwrap();
    assert_eq!(rect.origin, [coordinate, 0.0]);
    assert_eq!(rect.size, [0.0, 1362.0]);
    let hit = layout.hit_test(rect.origin).unwrap();
    assert_eq!(layout.caret(hit).unwrap(), rect);
  }
  for sample in -2..=4832 {
    let point = sample as f32 / 2.0;
    let (_, expected) = stops
      .iter()
      .min_by(|(left, first), (right, second)| {
        return (point - left)
          .abs()
          .total_cmp(&(point - right).abs())
          .then(left.total_cmp(right))
          .then(
            (first.affinity == Upstream).cmp(&(second.affinity == Upstream)),
          )
          .then(first.byte.cmp(&second.byte));
      })
      .unwrap();
    assert_eq!(
      layout.hit_test([point, 50.0]).unwrap(),
      *expected,
      "{point}"
    );
  }
}

/// Verifies two carets at one wrap, vertical ties and clamping outside text.
///
/// # Panics
/// Panics if opposite affinities cannot reach both visual lines.
#[test]
fn selects_wrap_edges_and_clamps_outside_points() {
  let layout = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 1000.0)
    .with_width(572.0)
    .build("00")
    .unwrap();
  let upstream = position(1, Upstream);
  let downstream = position(1, Downstream);
  assert_eq!(layout.caret(upstream).unwrap().origin, [572.0, 0.0]);
  assert_eq!(layout.caret(downstream).unwrap().origin, [0.0, 1362.0]);
  assert_eq!(layout.hit_test([0.0, 1362.0]).unwrap(), downstream);
  assert_eq!(
    layout.hit_test([286.0, 1361.0]).unwrap(),
    position(0, Downstream)
  );
  assert_eq!(layout.hit_test([1e20, -1e20]).unwrap(), upstream);
  assert_eq!(layout.hit_test([-1e20, 1e20]).unwrap(), downstream);
  assert_eq!(
    layout.hit_test([1e20, 1e20]).unwrap(),
    position(2, Upstream)
  );
}

/// Compares font-provided carets with equal subdivision when data is absent.
///
/// # Panics
/// Panics if a ligature is indivisible or ignores available caret data.
#[test]
fn honors_ligature_carets_and_subdivision() {
  let latin = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 1000.0)
    .build("ffi")
    .unwrap();
  for (byte, coordinate) in [0.0, 315.0, 631.0, 946.0].into_iter().enumerate() {
    let caret = latin.caret(position(byte, Downstream)).unwrap();
    assert_eq!(caret.origin[0], coordinate);
  }
  let cubic = TextLayoutBuilder::new(&family!("latin-cff.otf"), 1000.0)
    .build("ff")
    .unwrap();
  assert_eq!(
    cubic.caret(position(1, Downstream)).unwrap().origin[0],
    288.5
  );
}

/// Validates disjoint visual ranges, touching intervals and vector reuse.
///
/// # Panics
/// Panics if highlights bridge unselected text, change order or reallocate.
#[test]
fn highlights_disjoint_visual_intervals_and_merges_neighbors() {
  let layout = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 1000.0)
    .with_fallback(&family!("hebrew.ttf"))
    .build("AאבZ\n ")
    .unwrap();
  let mut output = Vec::with_capacity(4);
  let storage = output.as_ptr();
  layout.selection_rects(0..3, &mut output).unwrap();
  assert_eq!(
    output,
    [
      TextRect {
        origin: [0.0, 0.0],
        size: [639.0, 1362.0]
      },
      TextRect {
        origin: [1211.0, 0.0],
        size: [632.0, 1362.0]
      },
    ]
  );
  layout.selection_rects(0..8, &mut output).unwrap();
  assert_eq!(
    output,
    [
      TextRect {
        origin: [0.0, 0.0],
        size: [2415.0, 1362.0]
      },
      TextRect {
        origin: [0.0, 1362.0],
        size: [260.0, 1362.0]
      },
    ]
  );
  layout.selection_rects(6..7, &mut output).unwrap();
  assert!(output.is_empty());
  layout.selection_rects(0..1, &mut output).unwrap();
  layout.selection_rects(1..1, &mut output).unwrap();
  assert!(output.is_empty());
  assert_eq!(storage, output.as_ptr());
}

/// Checks empty input and both edges of mandatory breaks, including CRLF.
///
/// # Panics
/// Panics if a caret moves across a break or acquires a nonzero width.
#[test]
fn locates_empty_input_and_blank_lines() {
  let builder = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 1000.0);
  let empty = builder.build("").unwrap();
  assert_eq!(
    empty.hit_test([-9.0, 40.0]).unwrap(),
    position(0, Downstream)
  );
  assert_eq!(
    empty.caret(position(0, Upstream)).unwrap(),
    TextRect {
      origin: [0.0; 2],
      size: [0.0, 1362.0]
    }
  );

  let lines = builder.build("A\r\n\n").unwrap();
  for affinity in [Upstream, Downstream] {
    assert_eq!(
      lines.caret(position(1, affinity)).unwrap().origin,
      [639.0, 0.0]
    );
    assert_eq!(
      lines.caret(position(3, affinity)).unwrap().origin,
      [0.0, 1362.0]
    );
    assert_eq!(
      lines.caret(position(4, affinity)).unwrap().origin,
      [0.0, 2724.0]
    );
  }
  assert_eq!(lines.hit_test([35.0, 1500.0]).unwrap().byte, 3);
}

/// Verifies a zero-width space provides a boundary without borrowing ink.
///
/// # Panics
/// Panics if the control takes part of the preceding glyph's advance.
#[test]
fn keeps_invisible_clusters_at_the_same_coordinate() {
  let layout = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 1000.0)
    .build("A\u{200b}A")
    .unwrap();
  let mut output = Vec::new();
  for byte in [1, 4] {
    assert_eq!(
      layout.caret(position(byte, Downstream)).unwrap().origin[0],
      639.0
    );
  }
  layout.selection_rects(1..4, &mut output).unwrap();
  assert!(output.is_empty());
}

/// Rejects split characters, graphemes, reversed ranges and nonfinite points.
///
/// # Panics
/// Panics if the error loses its context or changes the caller's output.
#[test]
fn validates_before_replacing_caller_storage() {
  let layout = TextLayoutBuilder::new(&family!("latin-variable.ttf"), 16.0)
    .build("e\u{301}\r\n")
    .unwrap();
  let saved = TextRect {
    origin: [9.0, 8.0],
    size: [7.0, 6.0],
  };
  let mut output = vec![saved];
  for byte in [1, 2, 4] {
    assert!(matches!(layout.caret(position(byte, Downstream)),
      Err(TextError::InvalidBoundary {byte: invalid}) if invalid == byte));
    assert!(matches!(layout.selection_rects(0..byte, &mut output),
      Err(TextError::InvalidBoundary {byte: invalid}) if invalid == byte));
    assert_eq!(output, [saved]);
  }
  let end = layout.text().len();
  for bytes in [end..0, 0..end + 1] {
    assert!(matches!(layout.selection_rects(bytes.clone(), &mut output),
      Err(TextError::InvalidRange { bytes: invalid, length: 5 }) if invalid == bytes));
    assert_eq!(output, [saved]);
  }
  for point in [[f32::NAN, 1.0], [0.0, f32::INFINITY]] {
    assert!(matches!(
      layout.hit_test(point),
      Err(TextError::InvalidGeometry { field: "point", .. })
    ));
  }
}
