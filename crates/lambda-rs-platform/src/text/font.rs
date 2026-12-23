//! Owned outline faces and measurements independent of a render device.

use std::{
  fmt,
  sync::Arc,
};

use harfrust::font::{
  Blob,
  Font,
};
use owned_ttf_parser::{
  AsFaceRef,
  GlyphId,
  OutlineBuilder,
  OwnedFace,
};

/// Shares a single allocation between the outline parser and shaping tables.
struct FontData {
  /// Parsed tables and their original immutable bytes.
  face: OwnedFace,
}

impl AsRef<[u8]> for FontData {
  /// Borrows the same byte buffer for shaping.
  ///
  /// # Returns
  /// The entire standalone font file for the lifetime of the borrow.
  fn as_ref(&self) -> &[u8] {
    return self.face.as_slice();
  }
}

/// A validated standalone font with immutable bytes and default variation axes.
pub struct FontFace {
  /// Owner of the shared storage and outline tables.
  data: Arc<FontData>,
  /// Cached shaping tables referencing the same bytes at the default axes.
  pub(super) shaping: Font,
}

impl fmt::Debug for FontFace {
  /// Omits private parser data and the original font file.
  ///
  /// # Arguments
  /// - `formatter` - Diagnostic destination.
  ///
  /// # Returns
  /// Success after writing the type name.
  ///
  /// # Errors
  /// Propagates formatting failures.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return formatter.debug_struct("FontFace").finish_non_exhaustive();
  }
}

/// Horizontal writing metrics in logical pixels at a single font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
  /// Distance from the top of the line to the baseline.
  pub ascent: f32,
  /// Positive distance below the baseline.
  pub descent: f32,
  /// Nonnegative leading below the descent.
  pub line_gap: f32,
  /// Logical pixels per font design unit for advances and outlines.
  pub scale: f32,
}

/// Extents in font design units, relative to the pen with positive Y up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutlineBounds {
  /// Leftmost and lowest coordinates.
  pub minimum: [i16; 2],
  /// Rightmost and highest coordinates.
  pub maximum: [i16; 2],
}

/// An outline operation in absolute design units with positive Y up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutlineCommand {
  /// Begin a contour at the given point.
  Move([f32; 2]),
  /// Draw a straight segment to the given endpoint.
  Line([f32; 2]),
  /// Draw a quadratic curve using one control point and an endpoint.
  Quadratic([f32; 2], [f32; 2]),
  /// Draw a cubic curve using two ordered control points and an endpoint.
  Cubic([f32; 2], [f32; 2], [f32; 2]),
  /// Connect the current point back to the start of its contour.
  Close,
}

impl FontFace {
  /// Reads the denominator for converting design units into physical pixels.
  ///
  /// # Returns
  /// The validated, nonzero number of design units per em.
  #[cfg(feature = "text-rasterization")]
  pub(super) fn units_per_em(&self) -> u16 {
    return self.data.face.as_face_ref().units_per_em();
  }

  /// Parses a single face without copying its bytes or loading system fonts.
  ///
  /// # Arguments
  /// - `bytes` - Owned contents of a standalone TrueType or OpenType file.
  ///
  /// # Returns
  /// The parsed face at the default instance on success.
  ///
  /// # Errors
  /// Rejects collections, malformed tables, missing horizontal metrics or
  /// character maps, and faces without supported outlines.
  pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
    // The parser would otherwise silently select the first face.
    if bytes.starts_with(b"ttcf") {
      return Err("font collections require a face index".into());
    }

    let face = OwnedFace::from_vec(bytes, 0)
      .map_err(|error| format!("cannot parse font header: {error}"))?;
    let tables = face.as_face_ref().tables();

    if tables.glyf.is_none() && tables.cff.is_none() && tables.cff2.is_none() {
      return Err("missing or invalid TrueType or CFF outlines".into());
    }
    if tables.cmap.is_none() {
      return Err("missing or invalid character map".into());
    }
    if tables.hmtx.is_none() {
      return Err("missing or invalid horizontal metrics".into());
    }

    let data = Arc::new(FontData { face });
    let shaping = Font::new(Blob::Shared(data.clone()), 0)
      .ok_or_else(|| "cannot read shaping tables for this face".to_owned())?;
    return Ok(Self { data, shaping });
  }

  /// Scales the face metrics without rounding to integral pixels.
  ///
  /// # Arguments
  /// - `size` - Positive, finite logical pixels per em.
  ///
  /// # Returns
  /// The scaled metrics, or `None` for an invalid size or unrepresentable
  /// scale or line height.
  pub fn metrics(&self, size: f32) -> Option<FontMetrics> {
    let face = self.data.face.as_face_ref();
    let scale = size / f32::from(face.units_per_em());
    if !scale.is_finite() || scale <= 0.0 {
      return None;
    }

    let ascent = f32::from(face.ascender()).max(0.0) * scale;
    let descent = (-f32::from(face.descender())).max(0.0) * scale;
    let line_gap = f32::from(face.line_gap()).max(0.0) * scale;
    if !(ascent + descent + line_gap).is_finite() {
      return None;
    }

    return Some(FontMetrics {
      ascent,
      descent,
      line_gap,
      scale,
    });
  }

  /// Looks up a nominal glyph before contextual shaping.
  ///
  /// # Arguments
  /// - `character` - Unicode scalar value to look up.
  ///
  /// # Returns
  /// A face-local glyph index, or `None` for missing or invalid mappings.
  pub fn glyph_index(&self, character: char) -> Option<u16> {
    let face = self.data.face.as_face_ref();
    let index = face.glyph_index(character)?.0;
    return (index != 0 && index < face.number_of_glyphs()).then_some(index);
  }

  /// Reads the horizontal pen advance before kerning or shaping.
  ///
  /// # Arguments
  /// - `glyph` - Glyph index belonging to this face.
  ///
  /// # Returns
  /// The advance in design units, or `None` for an invalid glyph or metric.
  pub fn advance(&self, glyph: u16) -> Option<u16> {
    let face = self.data.face.as_face_ref();
    if glyph >= face.number_of_glyphs() {
      return None;
    }

    return face.glyph_hor_advance(GlyphId(glyph));
  }

  /// Measures outline extents without retaining a path.
  ///
  /// # Arguments
  /// - `glyph` - Glyph index in this face.
  ///
  /// # Returns
  /// Design-unit extents, or `None` for an unavailable or empty outline.
  pub fn bounds(&self, glyph: u16) -> Option<OutlineBounds> {
    let face = self.data.face.as_face_ref();
    let bounds = face.glyph_bounding_box(GlyphId(glyph))?;
    return Some(OutlineBounds {
      minimum: [bounds.x_min, bounds.y_min],
      maximum: [bounds.x_max, bounds.y_max],
    });
  }

  /// Replaces the caller's path with a glyph outline at the default axes.
  ///
  /// # Arguments
  /// - `glyph` - Glyph index belonging to this face.
  /// - `output` - Reusable contour storage. Empty on failure or absent ink.
  ///
  /// # Returns
  /// The outline bounds, or `None` for empty, missing or invalid outlines.
  pub fn outline(
    &self,
    glyph: u16,
    output: &mut Vec<OutlineCommand>,
  ) -> Option<OutlineBounds> {
    output.clear();
    let face = self.data.face.as_face_ref();
    if glyph >= face.number_of_glyphs() {
      return None;
    }

    let Some(bounds) = face.outline_glyph(GlyphId(glyph), &mut Path(output))
    else {
      // A malformed contour may fail after emitting some segments.
      output.clear();
      return None;
    };

    return Some(OutlineBounds {
      minimum: [bounds.x_min, bounds.y_min],
      maximum: [bounds.x_max, bounds.y_max],
    });
  }
}

/// Translates parser callbacks into reusable platform commands.
struct Path<'a>(
  /// Borrowed destination for one outline.
  &'a mut Vec<OutlineCommand>,
);

impl OutlineBuilder for Path<'_> {
  /// Starts a contour.
  ///
  /// # Arguments
  /// - `horizontal` - Start X in design units.
  /// - `vertical` - Start Y in design units.
  fn move_to(&mut self, horizontal: f32, vertical: f32) {
    self.0.push(OutlineCommand::Move([horizontal, vertical]));
  }

  /// Extends the contour with a line.
  ///
  /// # Arguments
  /// - `horizontal` - End X in design units.
  /// - `vertical` - End Y in design units.
  fn line_to(&mut self, horizontal: f32, vertical: f32) {
    self.0.push(OutlineCommand::Line([horizontal, vertical]));
  }

  /// Preserves a TrueType quadratic segment.
  ///
  /// # Arguments
  /// - `control_x` - Control X in design units.
  /// - `control_y` - Control Y in design units.
  /// - `end_x` - End X in design units.
  /// - `end_y` - End Y in design units.
  fn quad_to(
    &mut self,
    control_x: f32,
    control_y: f32,
    end_x: f32,
    end_y: f32,
  ) {
    self.0.push(OutlineCommand::Quadratic(
      [control_x, control_y],
      [end_x, end_y],
    ));
  }

  /// Preserves a Compact Font Format cubic segment.
  ///
  /// # Arguments
  /// - `first_x` - First control X in design units.
  /// - `first_y` - First control Y in design units.
  /// - `second_x` - Second control X in design units.
  /// - `second_y` - Second control Y in design units.
  /// - `end_x` - End X in design units.
  /// - `end_y` - End Y in design units.
  fn curve_to(
    &mut self,
    first_x: f32,
    first_y: f32,
    second_x: f32,
    second_y: f32,
    end_x: f32,
    end_y: f32,
  ) {
    self.0.push(OutlineCommand::Cubic(
      [first_x, first_y],
      [second_x, second_y],
      [end_x, end_y],
    ));
  }

  /// Closes the current contour.
  fn close(&mut self) {
    self.0.push(OutlineCommand::Close);
  }
}

#[cfg(test)]
mod tests;
