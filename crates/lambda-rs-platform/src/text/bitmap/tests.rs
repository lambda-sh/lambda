//! Physical masks checked against independent HarfBuzz and FontTools data.

use super::*;
use crate::text::shape::{
  writing_system,
  ShapeRun,
};

/// Loads the named fixture without consulting system font directories.
macro_rules! fixture {
  ($name:literal) => {
    FontFace::from_bytes(
      include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lambda-rs/assets/fonts/",
        $name
      ))
      .to_vec(),
    )
    .unwrap()
  };
}

/// Checks printable ASCII, accents, counter shapes and empty advances.
///
/// # Panics
/// Panics if either format changes coverage, packing or spacing behavior.
#[test]
fn rasterizes_printable_characters_and_skips_spaces() {
  for face in [fixture!("latin-variable.ttf"), fixture!("latin-cff.otf")] {
    for size in [16, 48] {
      for character in (' '..='~').chain("ÅÉàçéñü".chars()) {
        let index = face.glyph_index(character).unwrap();
        let glyph = RasterGlyph::Face { face: &face, index };
        let image = glyph.rasterize(size).unwrap();
        if character == ' ' {
          assert!(image.is_none());
          assert!(face.advance(index).unwrap() > 0);
          continue;
        }
        let image = image.unwrap();
        assert_eq!(Some(image.bounds), glyph.bounds(size).unwrap());
        let [width, height] = image.bounds.size.map(|length| length as usize);
        assert_eq!(image.pixels.len(), width * height);
        assert!(image.pixels.iter().any(|pixel| *pixel > 0), "{character}");
        if character == 'O' {
          assert_eq!(image.pixels[(height / 2) * width + width / 2], 0);
          assert!(image.pixels.iter().any(|pixel| (1..255).contains(pixel)));
        }
      }
    }
  }
}

/// Compares a mask with independent bearings and the integrated outline area.
///
/// # Arguments
/// - `face` - Pinned fixture with 1,000 design units per em.
/// - `index` - HarfBuzz glyph identifier in that fixture.
/// - `edges` - HarfBuzz left, top, right and bottom design coordinates.
/// - `area` - Absolute FontTools AreaPen contour area in square ems.
///
/// # Panics
/// Panics on shifted bearings, truncated edges or coverage error exceeding
/// one pixel plus two percent for curve flattening and quantization.
fn compare_mask(face: &FontFace, index: u16, edges: [i32; 4], area: f64) {
  let glyph = RasterGlyph::Face { face, index };
  for size in [20, 64] {
    let image = glyph.rasterize(size).unwrap().unwrap();
    let [left, top, right, bottom] = edges.map(|edge| {
      return f64::from(edge) * f64::from(size) / 1000.0;
    });
    assert_eq!(
      image.bounds.origin,
      [left.floor() as i32, (-top).floor() as i32]
    );
    assert_eq!(
      image.bounds.size,
      [
        (right.ceil() - left.floor()) as u32,
        (top.ceil() - bottom.floor()) as u32,
      ]
    );
    let measured = image
      .pixels
      .iter()
      .map(|pixel| f64::from(*pixel))
      .sum::<f64>()
      / 255.0;
    let expected = area * f64::from(size * size);
    assert!(
      (measured - expected).abs() < 1.0 + expected * 0.02,
      "glyph {index} at {size} pixels measured {measured}, expected {expected}"
    );
  }
}

/// Checks negative bearings, accents and substituted ligatures in both formats.
///
/// # Panics
/// Panics if the rasterizer loses ink, bearings or contextual substitutions.
#[test]
fn matches_reference_bounds_and_areas() {
  let quadratic = fixture!("latin-variable.ttf");
  compare_mask(&quadratic, 34, [0, 717, 638, 0], 0.14156354);
  compare_mask(&quadratic, 108, [55, 766, 513, -10], 0.13620929);
  compare_mask(&quadratic, 75, [-55, 737, 181, -240], 0.084754);
  compare_mask(&quadratic, 126, [15, 765, 869, 0], 0.23841525);

  let cubic = fixture!("latin-cff.otf");
  compare_mask(&cubic, 2, [3, 656, 541, 0], 0.11552025);
  compare_mask(&cubic, 58, [45, 735, 458, -12], 0.11295860);
  compare_mask(&cubic, 37, [-40, 694, 178, -217], 0.07214795);
  compare_mask(&cubic, 62, [24, 724, 604, 0], 0.15604020);
}

/// Confirms that a joined Arabic glyph uses its shaped identifier.
///
/// # Panics
/// Panics if shaping or coverage falls back to the isolated form.
#[test]
fn draws_contextual_arabic_by_glyph_index() {
  let face = fixture!("arabic.ttf");
  let glyphs = face
    .shape(ShapeRun {
      text: "سجّل",
      before: "",
      after: "",
      script: writing_system("س"),
      language: "ar",
      right_to_left: true,
    })
    .unwrap();
  let index = glyphs.last().unwrap().index;
  assert_ne!(Some(index), face.glyph_index('س'));
  assert_eq!(index, 26);
  compare_mask(&face, index, [0, 403, 734, -5], 0.11016138);
}

/// Verifies the one-em replacement, including its hollow interior.
///
/// # Panics
/// Panics if the box changes its baseline, dimensions or border coverage.
#[test]
fn anchors_the_missing_box_on_the_baseline() {
  for size in [1, 16, 48, MAX_IMAGE_EDGE] {
    let image = RasterGlyph::MissingBox.rasterize(size).unwrap().unwrap();
    assert_eq!(image.bounds.origin, [0, -(size as i32)]);
    assert_eq!(image.bounds.size, [size; 2]);
    let width = size as usize;
    assert!(image.pixels[..width].iter().all(|pixel| *pixel == 255));
    if size > 1 {
      assert_eq!(image.pixels[(width + 1) * (width / 2)], 0);
    }
  }
}

/// Checks invalid IDs and page limits before potentially large allocations.
///
/// # Panics
/// Panics if an invalid size, index or gutter overflow is accepted.
#[test]
fn rejects_impossible_masks_before_allocating() {
  let face = fixture!("latin-variable.ttf");
  let letter = RasterGlyph::Face {
    face: &face,
    index: 34,
  };
  for size in [0, u32::MAX] {
    assert!(letter.rasterize(size).is_err());
    assert!(RasterGlyph::MissingBox.rasterize(size).is_err());
  }
  let invalid = RasterGlyph::Face {
    face: &face,
    index: u16::MAX,
  };
  assert!(invalid.rasterize(16).is_err());
  let oversized = RasterGlyph::MissingBox.rasterize(MAX_IMAGE_EDGE + 1);
  assert!(oversized.unwrap_err().contains("1025 by 1025"));
}
