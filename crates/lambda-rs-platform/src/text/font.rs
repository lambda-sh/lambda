//! Owned outline faces and measurements independent of a render device.

use std::fmt;

use read_fonts::TableProvider;
use skrifa::{
  DrawMemory,
  Font,
  GlyphId,
  GlyphSourceOrder,
  PathSink,
  ScalerFont,
  ScalerSource,
};

/// A validated standalone font with immutable bytes and default variation axes.
pub struct FontFace {
  /// Owns the font shared by shaping and unhinted design-unit outlines.
  scaler: ScalerFont,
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
  /// Borrows the scaler's font for layout and shaping.
  ///
  /// # Returns
  /// The same default instance and cached tables used for drawing.
  pub(super) fn font(&self) -> &Font {
    return self.scaler.font();
  }

  /// Reads the denominator for converting design units into physical pixels.
  ///
  /// # Returns
  /// The validated, nonzero number of design units per em.
  #[cfg(feature = "text-rasterization")]
  pub(super) fn units_per_em(&self) -> u16 {
    return self.font().units_per_em();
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

    let font = Font::new(bytes, 0)
      .ok_or_else(|| "cannot parse font header".to_owned())?;
    // Check raw tables before the font model can supply fallback metrics.
    let tables = font.tables();
    let header = tables
      .head()
      .map_err(|error| format!("cannot parse font header: {error}"))?;
    if !(16..=16_384).contains(&header.units_per_em()) {
      return Err("font units per em must be between 16 and 16384".into());
    }
    let maximum = tables
      .maxp()
      .map_err(|error| format!("cannot parse glyph count: {error}"))?;
    if maximum.num_glyphs() == 0 {
      return Err("font must contain at least one glyph".into());
    }
    tables
      .cmap()
      .map_err(|error| format!("cannot parse character map: {error}"))?;
    let metrics = tables
      .hmtx()
      .map_err(|error| format!("cannot parse horizontal metrics: {error}"))?;
    if metrics.h_metrics().is_empty() {
      return Err("missing or truncated horizontal metrics".into());
    }

    // Use the same outline source for ink bounds and paths, even when a
    // font also provides embedded color or bitmap strikes.
    let source = ScalerSource::new(font, GlyphSourceOrder::OUTLINES);
    let scaler = ScalerFont::unhinted(source, None);
    if scaler.underlying_outline_source().is_none() {
      return Err("missing or invalid TrueType or CFF outlines".into());
    }
    return Ok(Self { scaler });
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
    let line = self.font().metrics().h_line()?;
    let scale = size / f32::from(self.font().units_per_em());
    if !scale.is_finite() || scale <= 0.0 {
      return None;
    }

    let ascent = line.ascender.to_f32().max(0.0) * scale;
    let descent = (-line.descender.to_f32()).max(0.0) * scale;
    let line_gap = line.line_gap.to_f32().max(0.0) * scale;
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
    let index = self.font().charmap().map_unicode(character)?.to_u32();
    if index == 0 || index >= self.font().num_glyphs() {
      return None;
    }
    return u16::try_from(index).ok();
  }

  /// Reads the horizontal pen advance before kerning or shaping.
  ///
  /// # Arguments
  /// - `glyph` - Glyph index belonging to this face.
  ///
  /// # Returns
  /// The advance in design units, or `None` for an invalid glyph or metric.
  pub fn advance(&self, glyph: u16) -> Option<u16> {
    if u32::from(glyph) >= self.font().num_glyphs() {
      return None;
    }

    return self
      .font()
      .tables()
      .hmtx()
      .ok()?
      .advance(GlyphId::from(glyph));
  }

  /// Measures outline extents without retaining a path.
  ///
  /// # Arguments
  /// - `glyph` - Glyph index in this face.
  ///
  /// # Returns
  /// Design-unit extents, or `None` for an unavailable, unrepresentable
  /// or empty outline.
  pub fn bounds(&self, glyph: u16) -> Option<OutlineBounds> {
    if u32::from(glyph) >= self.font().num_glyphs() {
      return None;
    }
    let bounds = self
      .scaler
      .linear_glyph_metrics()
      .extents(GlyphId::from(glyph))?;
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
      return None;
    }

    // Height extends down from the top bearing. Round fractional CFF
    // extents outward so a mask includes the entire contour.
    let left = bounds.x_bearing.floor();
    let bottom = (bounds.y_bearing - bounds.height).floor();
    let right = (bounds.x_bearing + bounds.width).ceil();
    let top = bounds.y_bearing.ceil();
    let range = f32::from(i16::MIN)..=f32::from(i16::MAX);
    if ![left, bottom, right, top]
      .iter()
      .all(|value| range.contains(value))
    {
      return None;
    }

    return Some(OutlineBounds {
      minimum: [left as i16, bottom as i16],
      maximum: [right as i16, top as i16],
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
    let Some(bounds) = self.bounds(glyph) else {
      output.clear();
      return None;
    };
    self.write_outline(glyph, output)?;
    return Some(bounds);
  }

  /// Emits an already measured outline without recomputing its extents.
  ///
  /// Measuring a CFF glyph can itself require walking the contour.
  ///
  /// # Arguments
  /// - `glyph` - Glyph index with nonempty bounds in this face.
  /// - `output` - Reusable contour storage. Empty on failure.
  ///
  /// # Returns
  /// `Some(())` after a complete path, or `None` for missing or invalid ink.
  pub(super) fn write_outline(
    &self,
    glyph: u16,
    output: &mut Vec<OutlineCommand>,
  ) -> Option<()> {
    output.clear();
    let outline = self.scaler.outline(GlyphId::from(glyph))?;
    let result = outline.draw(DrawMemory::Scratch, &mut Path(output));
    if result.is_err() || output.is_empty() {
      // A malformed contour can fail after emitting some segments.
      output.clear();
      return None;
    }

    return Some(());
  }
}

/// Translates parser callbacks into reusable platform commands.
struct Path<'a>(
  /// Borrowed destination for one outline.
  &'a mut Vec<OutlineCommand>,
);

impl PathSink for Path<'_> {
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

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
