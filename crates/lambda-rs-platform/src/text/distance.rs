//! Fixed-resolution signed distances for glyphs that change display scale.

use super::bitmap::{
  GlyphImage,
  ImageBounds,
  RasterGlyph,
  MAX_IMAGE_EDGE,
};

/// Glyph raster size in texels per em, independent of physical display size.
pub const FIELD_SIZE: u32 = 64;
/// Distance in texels from the edge to either saturation value.
pub const FIELD_SPREAD: u32 = 8;
/// Inclusive radius used for indexing the local distance kernel.
const RADIUS: usize = FIELD_SPREAD as usize;

impl RasterGlyph<'_> {
  /// Checks the full field extent before allocating the source image.
  ///
  /// # Returns
  /// Baseline-relative bounds including the spread, or `None` without ink.
  ///
  /// # Errors
  /// Rejects invalid glyphs, excessive padding or origin overflow.
  pub fn distance_bounds(self) -> Result<Option<ImageBounds>, String> {
    return self.bounds(FIELD_SIZE)?.map(padded).transpose();
  }

  /// Generates a single-channel field from a fixed-size linear mask.
  ///
  /// Distances are positive inside the shape. The edge is at 0.5 and
  /// the field saturates eight texels on either side.
  ///
  /// # Returns
  /// A field including the spread or `None` for an empty outline.
  ///
  /// # Errors
  /// Propagates bounds, outline and rasterization failures.
  pub fn distance_field(self) -> Result<Option<GlyphImage>, String> {
    let Some(bounds) = self.distance_bounds()? else {
      return Ok(None);
    };
    let Some(mask) = self.rasterize(FIELD_SIZE)? else {
      return Ok(None);
    };
    return Ok(Some(generate(&mask, bounds)));
  }
}

impl GlyphImage {
  /// Converts an existing fixed-resolution coverage mask into a distance field.
  ///
  /// This separates rasterization from distance generation for profiling.
  /// Callers supply a linear mask rasterized at [`FIELD_SIZE`] pixels per em.
  ///
  /// # Returns
  /// The padded field with its origin relative to the original baseline.
  ///
  /// # Errors
  /// Rejects inconsistent row data, empty masks or unrepresentable padding.
  pub fn to_distance_field(&self) -> Result<Self, String> {
    let [width, height] = self.bounds.size;
    if width == 0
      || height == 0
      || width.max(height) > MAX_IMAGE_EDGE
      || self.pixels.len() != (width * height) as usize
    {
      return Err("invalid distance source mask dimensions".into());
    }
    return Ok(generate(self, padded(self.bounds)?));
  }
}

/// Adds the distance spread without consuming the outer atlas gutter.
///
/// # Arguments
/// - `mask` - Checked bounds of the fixed-resolution mask.
///
/// # Returns
/// The full image extent with the original baseline preserved.
///
/// # Errors
/// Rejects an unrepresentable origin or a field that cannot fit a page.
fn padded(mask: ImageBounds) -> Result<ImageBounds, String> {
  let size = mask.size.map(|length| length + 2 * FIELD_SPREAD);
  if size.iter().any(|length| *length > MAX_IMAGE_EDGE) {
    return Err(format!(
      "padded distance field requires {} by {} texels on a 1024 by 1024 page",
      size[0] + 2,
      size[1] + 2
    ));
  }
  let [Some(left), Some(top)] = mask
    .origin
    .map(|offset| offset.checked_sub(FIELD_SPREAD as i32))
  else {
    return Err(
      "distance field origin exceeds signed pixel coordinates".into(),
    );
  };
  return Ok(ImageBounds {
    origin: [left, top],
    size,
  });
}

/// Builds distances from texel centers to the nearest opposite square.
///
/// A binary edge lies halfway between adjacent centers. Partial coverage
/// estimates how far that edge lies inside a boundary texel. Keeping the
/// fractional distance at its center also preserves subpixel strokes.
/// Only boundary texels can improve a neighbor's distance. Each visits
/// at most a fixed 17 by 17 region, independent of glyph dimensions.
///
/// # Arguments
/// - `mask` - Linear coverage bytes before padding.
/// - `bounds` - Checked bounds of this mask enlarged by the spread.
///
/// # Returns
/// A row-major image with signed distances mapped to linear bytes.
fn generate(mask: &GlyphImage, bounds: ImageBounds) -> GlyphImage {
  let [width, height] = bounds.size.map(|length| length as usize);
  let stride = mask.bounds.size[0] as usize;
  let mut pixels = vec![0; width * height];
  for (row, source) in mask.pixels.chunks_exact(stride).enumerate() {
    let start = (row + RADIUS) * width + RADIUS;
    pixels[start..start + stride].copy_from_slice(source);
  }

  let mut kernel = [[0.0; RADIUS + 1]; RADIUS + 1];
  for (row, distances) in kernel.iter_mut().enumerate() {
    let vertical = (row as f32 - 0.5).max(0.0);
    for (column, distance) in distances.iter_mut().enumerate() {
      let horizontal = (column as f32 - 0.5).max(0.0);
      *distance = (vertical * vertical + horizontal * horizontal).sqrt();
    }
  }
  let mut nearest = vec![FIELD_SPREAD as f32; pixels.len()];
  // The one-texel ring around the mask supplies its adjacent empty cells.
  // All cells beyond that ring are farther away and cannot improve it.
  for row in RADIUS - 1..=height - RADIUS {
    for column in RADIUS - 1..=width - RADIUS {
      let index = row * width + column;
      let sample = pixels[index];
      let coverage = f32::from(sample) / 255.0;
      if sample != 0 && sample != 255 {
        nearest[index] = (coverage - 0.5).abs();
      } else if [index - width, index, index + width].iter().all(|center| {
        return pixels[center - 1..=center + 1]
          .iter()
          .all(|neighbor| *neighbor == sample);
      }) {
        continue;
      }

      let left = column.saturating_sub(RADIUS);
      let right = (column + RADIUS + 1).min(width);
      for target_row in
        row.saturating_sub(RADIUS)..=(row + RADIUS).min(height - 1)
      {
        let distances = &kernel[row.abs_diff(target_row)];
        let start = target_row * width;
        for target_column in left..right {
          let target = start + target_column;
          let inside = pixels[target] >= 128;
          if (inside && sample == 255) || (!inside && sample == 0) {
            continue;
          }
          let inset = if inside { coverage } else { 1.0 - coverage };
          let distance = distances[column.abs_diff(target_column)] + inset;
          nearest[target] = nearest[target].min(distance);
        }
      }
    }
  }
  for (sample, distance) in pixels.iter_mut().zip(nearest) {
    let signed = if *sample >= 128 { distance } else { -distance };
    let linear = 0.5 + signed / (2 * FIELD_SPREAD) as f32;
    *sample = (linear.clamp(0.0, 1.0) * 255.0).round() as u8;
  }
  return GlyphImage { bounds, pixels };
}

#[cfg(test)]
mod tests;
