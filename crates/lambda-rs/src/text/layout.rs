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
  geometry::Geometry,
  shaping::{
    Glyph,
    GlyphSource,
    LineShaper,
  },
  span::{
    validate_color,
    SpanRuns,
  },
  FontFamily,
  TextError,
  TextSpan,
};

/// Base direction used for alignment and embedded reading order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextDirection {
  /// Use the first strong character in each paragraph, otherwise left to right.
  #[default]
  Auto,
  /// Resolve every paragraph from a left-to-right base.
  LeftToRight,
  /// Resolve every paragraph from a right-to-left base.
  RightToLeft,
}

/// Wrapping policy for text with a finite width constraint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextWrap {
  /// Honor only explicit hard breaks, allowing overflowing lines.
  None,
  /// Prefer legal word breaks and split an overlong word by grapheme.
  #[default]
  Word,
  /// Allow every extended grapheme boundary as a break.
  Grapheme,
}

/// Horizontal placement of each line within the layout box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
  /// Left for left-to-right paragraphs and right for right-to-left ones.
  #[default]
  Start,
  /// Half of the remaining space on each side.
  Center,
  /// Right for left-to-right paragraphs and left for right-to-left ones.
  End,
  /// Physical left edge regardless of reading direction.
  Left,
  /// Physical right edge regardless of reading direction.
  Right,
}

/// Vertical placement of the complete group of lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VerticalAlign {
  /// Align the top of the first line to the layout origin.
  #[default]
  Top,
  /// Share remaining height equally above and below the lines.
  Middle,
  /// Align the last line's bottom edge to the box bottom.
  Bottom,
}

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
  /// BCP 47 tag for line breaking and contextual shaping.
  language: String,
  /// Requested base direction of each paragraph.
  direction: TextDirection,
  /// Available logical pixels per line, or no constraint.
  width: Option<f32>,
  /// Logical alignment height, or the content height when unconstrained.
  height: Option<f32>,
  /// Placement policy for individual line advances.
  align: TextAlign,
  /// Placement policy for the entire group of lines.
  vertical_align: VerticalAlign,
  /// Preferred break opportunities within a hard line.
  wrap: TextWrap,
}

/// Shared content retained even after the caller releases its fonts and text.
#[derive(Default)]
struct LayoutData {
  /// Query indices computed once from the final shaped lines.
  geometry: Geometry,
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
  /// One straight linear color per glyph in visual order.
  paint: Arc<[[f32; 4]]>,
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
  /// Borrows positioned glyphs and straight linear paint in visual order.
  ///
  /// # Returns
  /// An iterator over the immutable snapshot, including spacing operations.
  #[cfg(feature = "text-rendering")]
  pub(crate) fn painted_glyphs(
    &self,
  ) -> impl Iterator<Item = (&Glyph, [f32; 4])> {
    return self.data.glyphs.iter().zip(self.paint.iter().copied());
  }

  /// Borrows the immutable interaction indices shared by layout clones.
  ///
  /// # Returns
  /// Source boundaries and caret stops aligned with the stored lines.
  pub(super) fn geometry(&self) -> &Geometry {
    return &self.data.geometry;
  }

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

  /// Replaces paint while sharing the text, positioned glyphs and geometry.
  ///
  /// A ligature takes its first logical grapheme's color. An empty range
  /// returns a clone that also shares the paint storage.
  ///
  /// # Arguments
  /// - `bytes` - Half-open visible byte range on grapheme boundaries.
  /// - `color` - Straight linear red, green, blue and alpha in `[0, 1]`.
  ///
  /// # Returns
  /// A new layout with the requested paint and unchanged measurements.
  ///
  /// # Errors
  /// Rejects invalid offsets, reversed ranges and invalid color components.
  pub fn recolored(
    &self,
    bytes: Range<usize>,
    color: [f32; 4],
  ) -> Result<Self, TextError> {
    self.validate_range(&bytes)?;
    validate_color(color, None)?;
    let mut result = self.clone();
    if !bytes.is_empty() {
      let paint = Arc::make_mut(&mut result.paint);
      for (glyph, current) in self.data.glyphs.iter().zip(paint) {
        if bytes.contains(&glyph.bytes.start) {
          *current = color;
        }
      }
    }
    return Ok(result);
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
      language: "und".into(),
      direction: TextDirection::Auto,
      width: None,
      height: None,
      align: TextAlign::Start,
      vertical_align: VerticalAlign::Top,
      wrap: TextWrap::Word,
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

  /// Sets the language used for breaking and shaping text.
  ///
  /// # Arguments
  /// - `language` - BCP 47 language tag copied into the builder.
  ///
  /// # Returns
  /// The updated builder. Unknown well-formed tags use default rules.
  #[must_use]
  pub fn with_language(mut self, language: &str) -> Self {
    self.language = language.to_owned();
    return self;
  }

  /// Sets the base direction without disabling embedded directional runs.
  ///
  /// # Arguments
  /// - `direction` - Direction to apply independently to each paragraph.
  ///
  /// # Returns
  /// The builder with the selected reading direction.
  #[must_use]
  pub fn with_direction(mut self, direction: TextDirection) -> Self {
    self.direction = direction;
    return self;
  }

  /// Constrains wrapping and horizontal alignment.
  ///
  /// # Arguments
  /// - `width` - Positive finite width in logical pixels.
  ///
  /// # Returns
  /// The builder using the new width, checked when building a layout.
  #[must_use]
  pub fn with_width(mut self, width: f32) -> Self {
    self.width = Some(width);
    return self;
  }

  /// Sets the height used for vertical alignment without clipping content.
  ///
  /// # Arguments
  /// - `height` - Positive finite height in logical pixels.
  ///
  /// # Returns
  /// The builder with the new height, checked when building a layout.
  #[must_use]
  pub fn with_height(mut self, height: f32) -> Self {
    self.height = Some(height);
    return self;
  }

  /// Aligns lines within the supplied width or the widest line's advance.
  ///
  /// # Arguments
  /// - `align` - Horizontal alignment applied independently to each line.
  ///
  /// # Returns
  /// The builder with the selected horizontal alignment.
  #[must_use]
  pub fn with_align(mut self, align: TextAlign) -> Self {
    self.align = align;
    return self;
  }

  /// Aligns the line group within the supplied height or content height.
  ///
  /// # Arguments
  /// - `align` - Vertical alignment applied to all baselines and ink.
  ///
  /// # Returns
  /// The builder with the selected vertical alignment.
  #[must_use]
  pub fn with_vertical_align(mut self, align: VerticalAlign) -> Self {
    self.vertical_align = align;
    return self;
  }

  /// Selects how to break lines when a width is available.
  ///
  /// # Arguments
  /// - `wrap` - Soft wrapping policy. Hard breaks always apply.
  ///
  /// # Returns
  /// The builder with the selected policy.
  #[must_use]
  pub fn with_wrap(mut self, wrap: TextWrap) -> Self {
    self.wrap = wrap;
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
  /// Returns [`TextError::InvalidStyle`] for invalid sizes or language and
  /// [`TextError::LayoutFailed`] for failed shaping or metric overflow.
  pub fn build(&self, text: &str) -> Result<TextLayout, TextError> {
    return self.layout(text.to_owned(), &[]);
  }

  /// Shapes literal spans together with paragraph-wide wrapping and direction.
  ///
  /// # Arguments
  /// - `spans` - Ordered runs joined without inserting separators.
  ///
  /// # Returns
  /// A self-contained layout indexed by the concatenated visible bytes.
  ///
  /// # Errors
  /// Reports invalid styles, joins inside graphemes or shaping failures.
  pub fn build_spans(
    &self,
    spans: &[TextSpan],
  ) -> Result<TextLayout, TextError> {
    let text = spans.iter().map(|span| span.text.as_str()).collect();
    return self.layout(text, spans);
  }

  /// Resolves paragraph geometry before assigning paint in visual order.
  ///
  /// # Arguments
  /// - `text` - Owned visible string retained by the finished layout.
  /// - `spans` - Source styles, empty for literal input.
  ///
  /// # Returns
  /// The immutable layout with paint indexed by positioned glyph.
  ///
  /// # Errors
  /// Reports invalid builder settings, span styles, boundaries or metrics
  /// and propagates shaping failures with visible byte ranges.
  fn layout(
    &self,
    text: String,
    spans: &[TextSpan],
  ) -> Result<TextLayout, TextError> {
    #[cfg(all(feature = "text-rendering", feature = "profiling-render"))]
    let _layout = crate::profiling::render::phase("text.layout");
    for (field, value) in [
      ("size", Some(self.size)),
      ("width", self.width),
      ("height", self.height),
    ] {
      if let Some(value) =
        value.filter(|value| !value.is_finite() || *value <= 0.0)
      {
        return Err(TextError::InvalidStyle {
          field,
          value: value.to_string(),
          span: None,
          reason: "expected a positive finite number of logical pixels".into(),
        });
      }
    }
    let base = self
      .family
      .regular
      .face
      .metrics(self.size)
      .ok_or_else(|| invalid_metrics(0..text.len()))?;
    let runs = SpanRuns::new(spans, text.len(), &self.family, self.size)?;
    let direction = match self.direction {
      TextDirection::Auto => Direction::Auto,
      TextDirection::LeftToRight => Direction::LeftToRight,
      TextDirection::RightToLeft => Direction::RightToLeft,
    };
    let paragraphs =
      analyze(&text, &self.language, direction).map_err(|reason| {
        TextError::InvalidStyle {
          field: "language",
          value: self.language.clone(),
          span: None,
          reason,
        }
      })?;

    // Check joins even when both sides have identical styles. Graphemes
    // include hard breaks, so splitting a CRLF pair is also rejected.
    let mut clusters = paragraphs
      .iter()
      .flat_map(|paragraph| paragraph.graphemes());
    for paint in &runs.paints {
      if paint.end < text.len()
        && !clusters
          .find(|cluster| cluster.bytes.end >= paint.end)
          .is_some_and(|cluster| cluster.bytes.end == paint.end)
      {
        return Err(TextError::InvalidBoundary { byte: paint.end });
      }
    }

    let mut data = LayoutData {
      geometry: Geometry::new(base.ascent + base.descent + base.line_gap),
      ..LayoutData::default()
    };
    let mut ranges = Vec::new();
    for paragraph in &paragraphs {
      for line in paragraph.lines() {
        let shaper = LineShaper {
          text: &text,
          bytes: line.bytes.clone(),
          styles: &runs.styles,
          fallbacks: &self.fallbacks,
          language: &self.language,
        };
        let font = &self.family.regular.face;
        let tab = font
          .glyph_index(' ')
          .and_then(|index| font.advance(index))
          .map(|space| 4.0 * f32::from(space) * base.scale);
        for result in
          shaper.wrap_line(paragraph, line, self.wrap, self.width, tab)?
        {
          let start = data.glyphs.len();
          data.geometry.push(paragraph, &result);
          data.place_line(result.bytes, result.glyphs, base)?;
          ranges.push((start..data.glyphs.len(), paragraph.base_level() == 1));
        }
      }
    }
    data.align(ranges, self)?;
    data.missing.sort_unstable_by_key(|range| range.start);
    data.text = text;
    let paint = data
      .glyphs
      .iter()
      .map(|glyph| {
        let index = runs
          .paints
          .partition_point(|run| run.end <= glyph.bytes.start);
        return runs.paints[index].color;
      })
      .collect();
    #[cfg(all(feature = "text-rendering", feature = "profiling-render"))]
    crate::profiling::render::text_layout();
    return Ok(TextLayout {
      data: Arc::new(data),
      paint,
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
  ///
  /// # Errors
  /// Reports metric overflow before publishing a layout.
  fn place_line(
    &mut self,
    bytes: Range<usize>,
    mut glyphs: Vec<Glyph>,
    base: FontMetrics,
  ) -> Result<(), TextError> {
    let mut metrics = base;
    let mut advance = 0.0;
    for glyph in &mut glyphs {
      if let GlyphSource::Face(font, _) = &glyph.source {
        let current = font
          .face
          .metrics(glyph.size)
          .ok_or_else(|| invalid_metrics(glyph.bytes.clone()))?;
        metrics.ascent = metrics.ascent.max(current.ascent);
        metrics.descent = metrics.descent.max(current.descent);
        metrics.line_gap = metrics.line_gap.max(current.line_gap);
      } else if matches!(glyph.source, GlyphSource::MissingBox) {
        // The synthetic square extends exactly one em above the baseline.
        metrics.ascent = metrics.ascent.max(glyph.size);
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

  /// Aligns lines within the requested box and computes positioned ink.
  ///
  /// # Arguments
  /// - `ranges` - Visual glyph range and right-to-left base flag per line.
  /// - `builder` - Validated constraints and alignment policies.
  ///
  /// # Errors
  /// Rejects any nonfinite glyph position or union of ink bounds.
  fn align(
    &mut self,
    ranges: Vec<(Range<usize>, bool)>,
    builder: &TextLayoutBuilder,
  ) -> Result<(), TextError> {
    let width = builder.width.unwrap_or(self.size[0]);
    let remaining = builder.height.unwrap_or(self.size[1]) - self.size[1];
    let vertical = match builder.vertical_align {
      VerticalAlign::Top => 0.0,
      VerticalAlign::Middle => remaining * 0.5,
      VerticalAlign::Bottom => remaining,
    };
    for (line, (range, reversed)) in self.lines.iter_mut().zip(ranges) {
      let remaining = width - line.bounds.size[0];
      line.bounds.origin[0] = match builder.align {
        TextAlign::Start if reversed => remaining,
        TextAlign::End if !reversed => remaining,
        TextAlign::Right => remaining,
        TextAlign::Center => remaining * 0.5,
        TextAlign::Left | TextAlign::Start | TextAlign::End => 0.0,
      };
      line.bounds.origin[1] += vertical;
      line.baseline += vertical;
      if !line.baseline.is_finite() || !line.bounds.origin[1].is_finite() {
        return Err(invalid_metrics(line.bytes.clone()));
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
  /// Computes positioned ink and retains design bounds for rendering.
  ///
  /// # Returns
  /// The positioned outline rectangle, or `None` for nonprinting glyphs.
  ///
  /// # Errors
  /// Reports a scale outside the range of representable measurements.
  fn ink_bounds(&mut self) -> Result<Option<TextRect>, TextError> {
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
        #[cfg(feature = "text-rendering")]
        {
          self.outline = Some(bounds);
        }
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

#[cfg(all(test, lambda_text_fixtures))]
mod tests {
  use super::*;

  /// Verifies color conversion and restoration against linear typed input.
  ///
  /// # Panics
  /// Panics on wrong alpha, transfer function, nesting or default paint.
  #[cfg(feature = "text-markup")]
  #[test]
  fn markup_preserves_linear_alpha_and_restores_outer_paint() {
    let font =
      crate::text::Font::from_bytes(font_fixture!("latin-variable.ttf"))
        .unwrap();
    let builder = TextLayoutBuilder::new(&FontFamily::new(&font), 16.0);
    let parsed = builder
      .build_markup("[color=#800aff40]A[color=#FF0000]B[/color]C[/color]D")
      .unwrap();
    let outer = [0.2158605, 0.00303527, 1.0, 64.0 / 255.0];
    let typed = builder
      .build_spans(&[
        TextSpan::new("A").with_color(outer),
        TextSpan::new("B").with_color([1.0, 0.0, 0.0, 1.0]),
        TextSpan::new("C").with_color(outer),
        TextSpan::new("D"),
      ])
      .unwrap();
    assert_eq!(parsed.paint.len(), 4);
    for (actual, expected) in parsed.paint.iter().zip(typed.paint.iter()) {
      for (component, reference) in actual.iter().zip(expected) {
        assert!((component - reference).abs() < 0.000001);
      }
    }
  }

  /// Confirms that repainting never detaches immutable layout storage.
  ///
  /// # Panics
  /// Panics on a lost ligature, a changed original or incorrect paint.
  #[test]
  fn shares_geometry_and_colors_each_glyph_by_its_first_grapheme() {
    let font =
      crate::text::Font::from_bytes(font_fixture!("latin-variable.ttf"))
        .unwrap();
    let red = [1.0, 0.0, 0.0, 1.0];
    let green = [0.0, 1.0, 0.0, 0.5];
    let white = [1.0; 4];
    let original = TextLayoutBuilder::new(&FontFamily::new(&font), 16.0)
      .build_spans(&[
        TextSpan::new("f").with_color(green).with_color(red),
        TextSpan::new("fi").with_color(green),
        TextSpan::new("AB"),
      ])
      .unwrap();
    let empty = original.recolored(1..1, green).unwrap();
    assert!(Arc::ptr_eq(&original.paint, &empty.paint));
    let first = original.recolored(1..5, green).unwrap();
    let second = first.recolored(0..4, red).unwrap();
    assert!(Arc::ptr_eq(&original.data, &second.data));
    assert_eq!(&*original.paint, &[red, white, white]);
    assert_eq!(&*first.paint, &[red, green, green]);
    assert_eq!(&*second.paint, &[red, red, green]);
  }
}
