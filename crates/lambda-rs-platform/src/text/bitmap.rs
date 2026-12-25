//! Linear, one-channel glyph masks in baseline-relative pixel coordinates.

use ab_glyph_rasterizer::{
  point,
  Rasterizer,
};

use super::font::{
  FontFace,
  OutlineBounds,
  OutlineCommand,
};

/// A 1,024-texel page reserves a one-texel gutter along each outer edge.
pub const MAX_IMAGE_EDGE: u32 = 1022;

/// The source of one image, independent of paint and draw placement.
#[derive(Clone, Copy)]
pub enum RasterGlyph<'face> {
  /// An already shaped glyph in the retained default font instance.
  Face {
    /// Face selected during layout, borrowed only for image generation.
    face: &'face FontFace,
    /// Face-local glyph index after contextual substitutions.
    index: u16,
  },
  /// Built-in one-em square used when no face offers a replacement glyph.
  MissingBox,
}

/// Integer texel edges enclosing a glyph, excluding the atlas gutter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageBounds {
  /// Top left relative to the baseline pen, positive right and down.
  pub origin: [i32; 2],
  /// Width and height in texels, both positive and within a single page.
  pub size: [u32; 2],
}

/// A tightly packed single-channel image with no row padding.
#[derive(Debug, PartialEq, Eq)]
pub struct GlyphImage {
  /// Image extent and its offset from the glyph origin.
  pub bounds: ImageBounds,
  /// One linear byte per texel, ordered left to right and top to bottom.
  pub pixels: Vec<u8>,
}

impl RasterGlyph<'_> {
  /// Computes outward-rounded edges from retained design bounds.
  ///
  /// # Arguments
  /// - `outline` - Bounds for the shaped face, absent for a blank glyph.
  ///   The built-in box supplies its own bounds.
  /// - `pixels_per_em` - Positive integer generation resolution.
  ///
  /// # Returns
  /// Left, top, right and bottom texel edges relative to the pen, or
  /// `None` for empty ink. Wide coordinates allow clipping before a
  /// visible image must fit a page.
  pub fn texel_edges(
    self,
    outline: Option<OutlineBounds>,
    pixels_per_em: u32,
  ) -> Option<[i64; 4]> {
    let (minimum, maximum, units) = match self {
      Self::MissingBox => ([0, 0], [1, 1], 1),
      Self::Face { face, .. } => {
        let bounds = outline?;
        (bounds.minimum, bounds.maximum, face.units_per_em())
      }
    };
    if minimum[0] >= maximum[0]
      || minimum[1] >= maximum[1]
      || pixels_per_em == 0
    {
      return None;
    }
    // Signed 16-bit coordinates times a 32-bit resolution fit in i64.
    // Integer division avoids growing an exact edge by one texel.
    let floor = |value: i64| {
      return (value * i64::from(pixels_per_em)).div_euclid(i64::from(units));
    };
    return Some([
      floor(i64::from(minimum[0])),
      floor(-i64::from(maximum[1])),
      -floor(-i64::from(maximum[0])),
      -floor(i64::from(minimum[1])),
    ]);
  }

  /// Computes the pixel envelope without allocating an image.
  ///
  /// # Arguments
  /// - `pixels_per_em` - Positive physical em size after bitmap rounding.
  ///
  /// # Returns
  /// Outward-rounded bounds or `None` for a glyph without an outline.
  ///
  /// # Errors
  /// Rejects invalid sizes or indices and images too large for a page.
  pub fn bounds(
    self,
    pixels_per_em: u32,
  ) -> Result<Option<ImageBounds>, String> {
    if pixels_per_em == 0 {
      return Err("expected at least one physical pixel per em".into());
    }
    let outline = match self {
      Self::MissingBox => None,
      Self::Face { face, index } => {
        if face.advance(index).is_none() {
          return Err(format!("missing horizontal metrics for glyph {index}"));
        }
        face.bounds(index)
      }
    };
    let Some([left, top, right, bottom]) =
      self.texel_edges(outline, pixels_per_em)
    else {
      return Ok(None);
    };
    let width = right - left;
    let height = bottom - top;
    if width.max(height) > i64::from(MAX_IMAGE_EDGE) {
      return Err(format!(
        "padded glyph requires {} by {} texels on a 1024 by 1024 page",
        width + 2,
        height + 2
      ));
    }
    let origin = [i32::try_from(left), i32::try_from(top)];
    let [Ok(horizontal), Ok(vertical)] = origin else {
      return Err("glyph origin exceeds signed pixel coordinates".into());
    };
    return Ok(Some(ImageBounds {
      origin: [horizontal, vertical],
      size: [width as u32, height as u32],
    }));
  }

  /// Rasterizes a shaped outline or the replacement box into a linear mask.
  ///
  /// # Arguments
  /// - `pixels_per_em` - Rounded physical pixels per em, at least one.
  ///
  /// # Returns
  /// An eight-bit coverage image or `None` for empty glyphs such as spaces.
  ///
  /// # Errors
  /// Returns a description of invalid bounds, missing glyphs or bad outlines.
  pub fn rasterize(
    self,
    pixels_per_em: u32,
  ) -> Result<Option<GlyphImage>, String> {
    let Some(bounds) = self.bounds(pixels_per_em)? else {
      return Ok(None);
    };
    // Both dimensions have been checked against the page interior. This
    // also bounds the rasterizer's floating-point accumulator allocation.
    let [width, height] = bounds.size.map(|length| length as usize);
    let mut pixels = vec![0; width * height];
    match self {
      Self::MissingBox => {
        let stroke = (width / 16).max(1);
        for row in 0..height {
          let start = row * width;
          if row < stroke || row >= height - stroke {
            pixels[start..start + width].fill(255);
          } else {
            pixels[start..start + stroke].fill(255);
            pixels[start + width - stroke..start + width].fill(255);
          }
        }
      }
      Self::Face { face, index } => {
        let mut commands = Vec::new();
        face
          .write_outline(index, &mut commands)
          .ok_or_else(|| format!("could not read glyph {index} outline"))?;
        let mut rasterizer = Rasterizer::new(width, height);
        let scale = f64::from(pixels_per_em) / f64::from(face.units_per_em());
        draw_outline(&mut rasterizer, &commands, scale, bounds.origin);
        rasterizer.for_each_pixel(|position, coverage| {
          pixels[position] = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
        });
      }
    }
    return Ok(Some(GlyphImage { bounds, pixels }));
  }
}

/// Converts upward font contours to downward pixel paths about the baseline.
///
/// # Arguments
/// - `rasterizer` - Empty accumulator sized for this glyph.
/// - `commands` - Validated design-unit contours in winding order.
/// - `scale` - Physical pixels per design unit.
/// - `origin` - Top left of the mask relative to the baseline in pixels.
fn draw_outline(
  rasterizer: &mut Rasterizer,
  commands: &[OutlineCommand],
  scale: f64,
  origin: [i32; 2],
) {
  let convert = |[horizontal, vertical]: [f32; 2]| {
    return point(
      (f64::from(horizontal) * scale - f64::from(origin[0])) as f32,
      (-f64::from(vertical) * scale - f64::from(origin[1])) as f32,
    );
  };
  let mut current = point(0.0, 0.0);
  let mut start = current;
  for command in commands {
    match *command {
      OutlineCommand::Move(position) => {
        start = convert(position);
        current = start;
      }
      OutlineCommand::Line(position) => {
        let end = convert(position);
        rasterizer.draw_line(current, end);
        current = end;
      }
      OutlineCommand::Quadratic(control, position) => {
        let end = convert(position);
        rasterizer.draw_quad(current, convert(control), end);
        current = end;
      }
      OutlineCommand::Cubic(first, second, position) => {
        let end = convert(position);
        rasterizer.draw_cubic(current, convert(first), convert(second), end);
        current = end;
      }
      OutlineCommand::Close => {
        rasterizer.draw_line(current, start);
        current = start;
      }
    }
  }
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
