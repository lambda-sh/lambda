//! Immutable layout geometry measured without a window or graphics context.

use std::{
  fmt,
  ops::Range,
  sync::Arc,
};

use lambda_platform::text::{
  analysis::{
    analyze,
    Direction,
  },
  font::FontMetrics,
};

use super::{
  shaping::{
    Glyph,
    GlyphSource,
    LineShaper,
  },
  FaceStyle,
  FontFamily,
  TextError,
};

/// A layout-space rectangle in logical pixels with positive Y downward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRect {
  /// Top-left point relative to the layout origin.
  pub origin: [f32; 2],
  /// Nonnegative width and height.
  pub size: [f32; 2],
}

impl TextRect {
  /// Encloses the ink of both rectangles.
  ///
  /// # Arguments
  /// - `other` - Additional rectangle in the same layout coordinates.
  ///
  /// # Returns
  /// Smallest axis-aligned enclosing rectangle.
  fn union(mut self, other: Self) -> Self {
    for axis in 0..2 {
      let end = (self.origin[axis] + self.size[axis])
        .max(other.origin[axis] + other.size[axis]);
      self.origin[axis] = self.origin[axis].min(other.origin[axis]);
      self.size[axis] = end - self.origin[axis];
    }
    return self;
  }
}

/// A horizontal line including advances for ordinary whitespace.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
  /// Original UTF-8 range excluding mandatory line-break bytes.
  pub bytes: Range<usize>,
  /// Aligned advance rectangle in logical pixels.
  pub bounds: TextRect,
  /// Baseline Y relative to the layout origin, in logical pixels.
  pub baseline: f32,
}

/// A reusable configuration for shaping literal text and measuring its lines.
#[derive(Clone)]
pub struct TextLayoutBuilder {
  /// Default family and minimum line metrics.
  family: FontFamily,
  /// Additional families in selection order.
  fallbacks: Vec<FontFamily>,
  /// Unvalidated logical pixels per em, checked at build time.
  size: f32,
}

/// Shared content retained even after the caller releases its fonts and text.
#[derive(Default)]
struct LayoutData {
  /// Visible UTF-8 input with original spelling and controls preserved.
  text: String,
  /// Aligned lines in vertical order.
  lines: Vec<TextLine>,
  /// Positioned images and spacing operations in visual order.
  glyphs: Vec<Glyph>,
  /// Logical bytes replaced due to missing coverage.
  missing: Vec<Range<usize>>,
  /// Maximum advance and sum of line heights in logical pixels.
  size: [f32; 2],
  /// Union of positioned outlines, absent when the layout has no ink.
  ink: Option<TextRect>,
}

/// A cheap, immutable snapshot of shaped content and its measurements.
#[derive(Clone)]
pub struct TextLayout {
  /// Shared geometry, font handles and visible source bytes.
  data: Arc<LayoutData>,
}

impl fmt::Debug for TextLayout {
  /// Reports dimensions and counts without including text or font bytes.
  ///
  /// # Arguments
  /// - `formatter` - Diagnostic destination.
  ///
  /// # Returns
  /// Success after writing the layout summary.
  ///
  /// # Errors
  /// Propagates failures from the diagnostic destination.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return formatter
      .debug_struct("TextLayout")
      .field("size", &self.size())
      .field("lines", &self.lines().len())
      .field("glyphs", &self.data.glyphs.len())
      .finish_non_exhaustive();
  }
}

impl TextLayout {
  /// Borrows the visible string used for all source offsets.
  ///
  /// # Returns
  /// The original UTF-8 spelling, including whitespace and line breaks.
  pub fn text(&self) -> &str {
    return &self.data.text;
  }

  /// Measures the content before alignment.
  ///
  /// # Returns
  /// Maximum line advance and total height in logical pixels, both zero
  /// for empty input.
  pub fn size(&self) -> [f32; 2] {
    return self.data.size;
  }

  /// Returns the positioned ink extents, including overhanging outlines.
  ///
  /// # Returns
  /// The union in logical pixels, or `None` for content without ink.
  pub fn ink_bounds(&self) -> Option<TextRect> {
    return self.data.ink;
  }

  /// Borrows measured lines from top to bottom.
  ///
  /// # Returns
  /// Aligned line records, empty when the source is empty.
  pub fn lines(&self) -> &[TextLine] {
    return &self.data.lines;
  }

  /// Identifies graphemes that required visible replacement.
  ///
  /// # Returns
  /// One range per uncovered grapheme in logical source order.
  pub fn missing_ranges(&self) -> &[Range<usize>] {
    return &self.data.missing;
  }
}

impl TextLayoutBuilder {
  /// Starts a plain text configuration.
  ///
  /// # Arguments
  /// - `family` - Regular font and styles to retain.
  /// - `size` - Positive, finite logical pixels per em.
  ///
  /// # Returns
  /// A reusable builder with unconstrained dimensions.
  pub fn new(family: &FontFamily, size: f32) -> Self {
    return Self {
      family: family.clone(),
      fallbacks: Vec::new(),
      size,
    };
  }

  /// Appends another family to try when a complete grapheme cannot be shaped.
  ///
  /// # Arguments
  /// - `family` - Fallback family retained through shared font handles.
  ///
  /// # Returns
  /// The builder with the new family after all previously supplied families.
  #[must_use]
  pub fn with_fallback(mut self, family: &FontFamily) -> Self {
    self.fallbacks.push(family.clone());
    return self;
  }

  /// Shapes literal text without interpreting any markup.
  ///
  /// # Arguments
  /// - `text` - Visible text, copied into the resulting layout.
  ///
  /// # Returns
  /// A complete, immutable layout retaining the fonts used by its glyphs.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidStyle`] for an invalid size and
  /// [`TextError::LayoutFailed`] for failed shaping or metric overflow.
  pub fn build(&self, text: &str) -> Result<TextLayout, TextError> {
    if !self.size.is_finite() || self.size <= 0.0 {
      return Err(TextError::InvalidStyle {
        field: "size",
        value: self.size.to_string(),
        span: None,
        reason: "expected a positive finite number of logical pixels".into(),
      });
    }
    let base = self
      .family
      .regular
      .face
      .metrics(self.size)
      .ok_or_else(|| invalid_metrics(0..text.len()))?;
    let faces: Vec<_> = std::iter::once(&self.family)
      .chain(&self.fallbacks)
      .flat_map(|family| family.candidates(FaceStyle::Regular))
      .collect();
    let paragraphs =
      analyze(text, "und", Direction::Auto).map_err(|reason| {
        TextError::LayoutFailed {
          bytes: 0..text.len(),
          reason,
        }
      })?;

    let mut data = LayoutData {
      text: text.to_owned(),
      ..LayoutData::default()
    };
    let mut ranges = Vec::new();
    for paragraph in &paragraphs {
      for line in paragraph.lines() {
        let shaper = LineShaper {
          text,
          bytes: line.bytes.clone(),
          faces: &faces,
          size: self.size,
          language: "und",
        };
        let glyphs = shaper.shape(paragraph, line.graphemes.clone())?;
        let start = data.glyphs.len();
        data.place_line(line.bytes.clone(), glyphs, base, &self.family)?;
        ranges.push((start..data.glyphs.len(), paragraph.base_level() == 1));
      }
    }
    data.align(ranges)?;
    data.missing.sort_unstable_by_key(|range| range.start);
    return Ok(TextLayout {
      data: Arc::new(data),
    });
  }
}

/// Produces a recoverable error for invalid font or accumulated metrics.
///
/// # Arguments
/// - `bytes` - Original range whose geometry could not be represented.
///
/// # Returns
/// A layout failure without the original user text.
fn invalid_metrics(bytes: Range<usize>) -> TextError {
  return TextError::LayoutFailed {
    bytes,
    reason: "line or glyph metrics exceed layout precision".into(),
  };
}

impl LayoutData {
  /// Computes the baseline, advances and initial placement of one line.
  ///
  /// # Arguments
  /// - `bytes` - Original line range excluding hard breaks.
  /// - `glyphs` - Shaped visual glyphs to retain.
  /// - `base` - Minimum line metrics from the regular face.
  /// - `family` - Base family used for four-space tab stops.
  ///
  /// # Errors
  /// Reports a missing tab metric or overflow before publishing a layout.
  fn place_line(
    &mut self,
    bytes: Range<usize>,
    mut glyphs: Vec<Glyph>,
    base: FontMetrics,
    family: &FontFamily,
  ) -> Result<(), TextError> {
    let mut metrics = base;
    let mut advance = 0.0;
    for glyph in &mut glyphs {
      match &glyph.source {
        GlyphSource::Face(font, _) => {
          let current = font
            .face
            .metrics(glyph.size)
            .ok_or_else(|| invalid_metrics(glyph.bytes.clone()))?;
          metrics.ascent = metrics.ascent.max(current.ascent);
          metrics.descent = metrics.descent.max(current.descent);
          metrics.line_gap = metrics.line_gap.max(current.line_gap);
        }
        GlyphSource::Tab => {
          let face = &family.regular.face;
          let space = face
            .glyph_index(' ')
            .and_then(|index| face.advance(index))
            .filter(|width| *width > 0)
            .ok_or_else(|| TextError::LayoutFailed {
              bytes: glyph.bytes.clone(),
              reason: "base font has no positive space advance for tabs".into(),
            })?;
          let interval = 4.0 * f32::from(space) * base.scale;
          glyph.advance = interval - advance % interval;
        }
        GlyphSource::MissingBox => {}
      }
      if glyph.replaced {
        self.missing.push(glyph.bytes.clone());
      }
      glyph.origin[0] += advance;
      advance += glyph.advance;
    }

    let height = metrics.ascent + metrics.descent + metrics.line_gap;
    let top = self.size[1];
    self.size[0] = self.size[0].max(advance);
    self.size[1] += height;
    if !advance.is_finite() || !self.size[1].is_finite() {
      return Err(invalid_metrics(bytes));
    }
    self.lines.push(TextLine {
      bytes,
      bounds: TextRect {
        origin: [0.0, top],
        size: [advance, height],
      },
      baseline: top + metrics.ascent,
    });
    self.glyphs.extend(glyphs);
    return Ok(());
  }

  /// Aligns each line at its logical start and computes positioned ink.
  ///
  /// # Arguments
  /// - `ranges` - Visual glyph range and right-to-left base flag per line.
  ///
  /// # Errors
  /// Rejects any nonfinite glyph position or union of ink bounds.
  fn align(
    &mut self,
    ranges: Vec<(Range<usize>, bool)>,
  ) -> Result<(), TextError> {
    for (line, (range, reversed)) in self.lines.iter_mut().zip(ranges) {
      if reversed {
        line.bounds.origin[0] = self.size[0] - line.bounds.size[0];
      }
      for glyph in &mut self.glyphs[range] {
        glyph.origin[0] += line.bounds.origin[0];
        glyph.origin[1] += line.baseline;
        if !glyph.origin.iter().all(|coordinate| coordinate.is_finite()) {
          return Err(invalid_metrics(glyph.bytes.clone()));
        }

        if let Some(bounds) = glyph.ink_bounds()? {
          let union = self.ink.map_or(bounds, |old| old.union(bounds));
          if !(0..2)
            .all(|axis| (union.origin[axis] + union.size[axis]).is_finite())
          {
            return Err(invalid_metrics(glyph.bytes.clone()));
          }
          self.ink = Some(union);
        }
      }
    }
    return Ok(());
  }
}

impl Glyph {
  /// Converts design-unit bounds into downward-positive layout coordinates.
  ///
  /// # Returns
  /// The positioned outline rectangle, or `None` for nonprinting glyphs.
  ///
  /// # Errors
  /// Reports a scale outside the range of representable measurements.
  fn ink_bounds(&self) -> Result<Option<TextRect>, TextError> {
    let [horizontal, baseline] = self.origin;
    match &self.source {
      GlyphSource::Tab => return Ok(None),
      GlyphSource::MissingBox => {
        return Ok(Some(TextRect {
          origin: [horizontal, baseline - self.size],
          size: [self.size; 2],
        }))
      }
      GlyphSource::Face(font, index) => {
        let Some(bounds) = font.face.bounds(*index) else {
          return Ok(None);
        };
        let scale = font
          .face
          .metrics(self.size)
          .ok_or_else(|| invalid_metrics(self.bytes.clone()))?
          .scale;
        let [left, bottom] = bounds.minimum.map(f32::from);
        let [right, top] = bounds.maximum.map(f32::from);
        return Ok(Some(TextRect {
          origin: [horizontal + left * scale, baseline - top * scale],
          size: [(right - left) * scale, (top - bottom) * scale],
        }));
      }
    }
  }
}
