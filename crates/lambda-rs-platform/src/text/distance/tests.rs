//! Compare every output texel against independent geometric distances.

use super::*;
#[cfg(lambda_text_fixtures)]
use crate::text::font::FontFace;

/// Finds the signed distance from a texel center to an axis-aligned box.
///
/// # Arguments
/// - `point` - Position in the original mask's edge coordinates.
/// - `edges` - Left, top, right and bottom edges of the solid rectangle.
///
/// # Returns
/// Positive Euclidean distance inside, negative outside and zero on the edge.
fn rectangle(point: [f64; 2], edges: [f64; 4]) -> f64 {
  let [horizontal, vertical] = point;
  let [left, top, right, bottom] = edges;
  let across = (horizontal - left).min(right - horizontal);
  let down = (vertical - top).min(bottom - vertical);
  if across >= 0.0 && down >= 0.0 {
    return across.min(down);
  }
  return -across.min(0.0).hypot(down.min(0.0));
}

/// Checks a hollow frame, including inside corners and outer saturation.
///
/// # Panics
/// Panics on a wrong sign, shifted baseline or inconsistent encoded distance.
#[test]
fn matches_analytic_edges_corners_holes_and_spread() {
  let bounds = ImageBounds {
    origin: [-4, -23],
    size: [30, 28],
  };
  let mut mask = GlyphImage {
    bounds,
    pixels: vec![255; 30 * 28],
  };
  for row in 10..18 {
    mask.pixels[row * 30 + 9..row * 30 + 21].fill(0);
  }
  let field = generate(&mask, padded(bounds).unwrap());
  assert_eq!(field.bounds.origin, [-12, -31]);
  assert_eq!(field.bounds.size, [46, 44]);
  for (index, actual) in field.pixels.iter().enumerate() {
    let point = [(index % 46) as f64 - 7.5, (index / 46) as f64 - 7.5];
    let outer = rectangle(point, [0.0, 0.0, 30.0, 28.0]);
    let hole = rectangle(point, [9.0, 10.0, 21.0, 18.0]);
    let signed = outer.min(-hole);
    let expected =
      ((0.5 + signed / 16.0).clamp(0.0, 1.0) * 255.0).round() as u8;
    assert_eq!(*actual, expected, "sample at {point:?}");
  }
}

/// Exercises subpixel, one-texel and entirely empty masks.
///
/// # Panics
/// Panics if partial coverage vanishes or the transition reverses.
#[test]
fn retains_subpixel_coverage_and_clamps_empty_space() {
  let bounds = ImageBounds {
    origin: [0, -1],
    size: [1, 1],
  };
  let mut previous = 0;
  for sample in [0, 64, 127, 128, 192, 255] {
    let mask = GlyphImage {
      bounds,
      pixels: vec![sample],
    };
    let field = generate(&mask, padded(bounds).unwrap());
    assert_eq!(field.bounds.size, [17, 17]);
    let middle = 8 * 17 + 8;
    if sample == 0 {
      assert!(field.pixels.iter().all(|value| *value == 0));
      continue;
    }
    let center = field.pixels[middle];
    let distance = f64::from(sample) / 255.0 - 0.5;
    assert_eq!(center, ((0.5 + distance / 16.0) * 255.0).round() as u8);
    assert!(center > previous);
    assert_eq!(field.pixels[middle - 1], field.pixels[middle + 1]);
    assert!(field.pixels[middle + 1] < center);
    assert_eq!(field.pixels[0], 0);
    previous = center;
  }
}

/// Checks fixed generation parameters against multiple display scales.
///
/// # Panics
/// Panics on changed keys, unequal images, missing padding or visible spaces.
#[cfg(lambda_text_fixtures)]
#[test]
fn uses_only_font_glyph_and_fixed_generation_parameters() {
  let face =
    FontFace::from_bytes(font_fixture!("latin-variable.ttf").to_vec()).unwrap();
  let index = face.glyph_index('O').unwrap();
  let source = RasterGlyph::Face { face: &face, index };
  let original = source.distance_field().unwrap().unwrap();
  let original_key = (index, FIELD_SIZE, FIELD_SPREAD);
  assert_eq!(original_key, (index, 64, 8));
  for display_size in [12.0, 24.0, 144.0] {
    let glyph = face.glyph_index('O').unwrap();
    let scale = face.metrics(display_size).unwrap().scale;
    assert!((scale * 1000.0 - display_size).abs() < 0.001);
    assert_eq!((glyph, FIELD_SIZE, FIELD_SPREAD), original_key);
    let source = RasterGlyph::Face {
      face: &face,
      index: glyph,
    };
    assert_eq!(source.distance_field().unwrap().unwrap(), original);
    assert_eq!(source.distance_bounds().unwrap(), Some(original.bounds));
  }
  assert!(original.pixels.iter().any(|value| *value > 128));
  let space = RasterGlyph::Face {
    face: &face,
    index: face.glyph_index(' ').unwrap(),
  };
  assert!(space.distance_field().unwrap().is_none());
  let replacement = RasterGlyph::MissingBox.distance_field().unwrap().unwrap();
  assert_eq!(replacement.bounds.origin, [-8, -72]);
  assert_eq!(replacement.bounds.size, [80, 80]);
}

/// Confirms that spread and gutters are budgeted before generation.
///
/// # Panics
/// Panics if an impossible field can reserve storage or origin arithmetic wraps.
#[test]
fn rejects_padding_that_exceeds_page_or_coordinate_limits() {
  let mut bounds = ImageBounds {
    origin: [0; 2],
    size: [1006; 2],
  };
  assert_eq!(padded(bounds).unwrap().size, [1022; 2]);
  bounds.size[1] += 1;
  assert!(padded(bounds).unwrap_err().contains("1025"));
  bounds.size = [1; 2];
  bounds.origin[0] = i32::MIN;
  assert!(padded(bounds).is_err());
}

/// Confirms separate mask and distance stages preserve output and bounds.
///
/// # Panics
/// Fails on changed field bytes, a lost origin or accepted malformed input.
#[test]
fn split_conversion_checks_source_storage_and_matches_the_combined_path() {
  let source = RasterGlyph::MissingBox;
  let mut mask = source.rasterize(FIELD_SIZE).unwrap().unwrap();
  let expected = source.distance_field().unwrap().unwrap();
  assert_eq!(mask.to_distance_field().unwrap(), expected);
  mask.pixels.pop();
  assert!(mask.to_distance_field().is_err());
  mask.bounds.size = [u32::MAX; 2];
  assert!(mask.to_distance_field().is_err());
  mask.bounds.size = [0; 2];
  mask.pixels.clear();
  assert!(mask.to_distance_field().is_err());
}
