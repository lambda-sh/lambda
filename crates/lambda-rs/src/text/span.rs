//! Literal styled input and independent shaping and paint boundaries.

use super::{
  FaceStyle,
  FontFamily,
  TextError,
};

/// Opaque white leaves the draw tint unchanged.
pub(super) const WHITE: [f32; 4] = [1.0; 4];

/// One literal piece of text with optional overrides for its layout.
#[derive(Clone)]
pub struct TextSpan {
  /// Visible UTF-8 bytes owned independently of the caller.
  pub(super) text: String,
  /// Primary family, or the builder's family when omitted.
  family: Option<FontFamily>,
  /// Requested face, defaulting to regular for each new span.
  style: FaceStyle,
  /// Logical pixels per em, or the builder's size when omitted.
  size: Option<f32>,
  /// Straight linear red, green, blue and alpha components.
  color: [f32; 4],
}

impl TextSpan {
  /// Copies literal text with the builder defaults and opaque white paint.
  ///
  /// # Arguments
  /// - `text` - Visible content, including any brackets or whitespace.
  ///
  /// # Returns
  /// A span independent of preceding or following styles.
  pub fn new(text: &str) -> Self {
    return Self {
      text: text.to_owned(),
      family: None,
      style: FaceStyle::Regular,
      size: None,
      color: WHITE,
    };
  }

  /// Replaces the primary family while preserving builder fallbacks.
  ///
  /// # Arguments
  /// - `family` - Family whose font handles the span retains.
  ///
  /// # Returns
  /// The updated span.
  #[must_use]
  pub fn with_family(mut self, family: &FontFamily) -> Self {
    self.family = Some(family.clone());
    return self;
  }

  /// Selects a face to try before the regular face in each family.
  ///
  /// # Arguments
  /// - `style` - Requested face for this span only.
  ///
  /// # Returns
  /// The updated span.
  #[must_use]
  pub fn with_style(mut self, style: FaceStyle) -> Self {
    self.style = style;
    return self;
  }

  /// Replaces the builder size for this span.
  ///
  /// # Arguments
  /// - `size` - Positive finite logical pixels per em, checked at build time.
  ///
  /// # Returns
  /// The updated span.
  #[must_use]
  pub fn with_size(mut self, size: f32) -> Self {
    self.size = Some(size);
    return self;
  }

  /// Replaces the span's paint without introducing a shaping boundary.
  ///
  /// # Arguments
  /// - `color` - Straight linear red, green, blue and alpha in `[0, 1]`.
  ///
  /// # Returns
  /// The updated span with color validation deferred to layout.
  #[must_use]
  pub fn with_color(mut self, color: [f32; 4]) -> Self {
    self.color = color;
    return self;
  }
}

/// Rejects nonfinite or out-of-range straight color components.
///
/// # Arguments
/// - `color` - Linear red, green, blue and alpha.
/// - `span` - Input index or `None` when repainting a finished layout.
///
/// # Returns
/// Success if every component lies within the inclusive unit interval.
///
/// # Errors
/// Returns the offending color with its span index when available.
pub(super) fn validate_color(
  color: [f32; 4],
  span: Option<usize>,
) -> Result<(), TextError> {
  if !color.iter().all(|value| (0.0..=1.0).contains(value)) {
    return Err(TextError::InvalidStyle {
      field: "color",
      value: format!("{color:?}"),
      span,
      reason: "expected finite linear components in [0, 1]".into(),
    });
  }
  return Ok(());
}

/// A contiguous range whose graphemes can shape together across paint changes.
pub(super) struct StyleRun<'a> {
  /// Exclusive visible byte offset, increasing in logical order.
  pub end: usize,
  /// Family to try before builder fallbacks.
  pub family: &'a FontFamily,
  /// Face requested in every candidate family.
  pub style: FaceStyle,
  /// Logical pixels per em.
  pub size: f32,
}

/// One validated color interval for each nonempty input span.
pub(super) struct PaintRun {
  /// Exclusive visible byte offset, including hard breaks.
  pub end: usize,
  /// Straight linear color for glyphs starting within this range.
  pub color: [f32; 4],
}

/// Borrowed style runs and source joins used only during layout.
pub(super) struct SpanRuns<'a> {
  /// Adjacent intervals with equal shaping attributes are combined.
  pub styles: Vec<StyleRun<'a>>,
  /// All input joins survive until grapheme validation and glyph coloring.
  pub paints: Vec<PaintRun>,
}

impl<'a> SpanRuns<'a> {
  /// Resolves span overrides without splitting color-only changes.
  ///
  /// # Arguments
  /// - `spans` - Typed input or an empty slice for literal text.
  /// - `length` - Total byte length of the visible string.
  /// - `family` - Builder's default primary family.
  /// - `size` - Builder's validated logical pixels per em.
  ///
  /// # Returns
  /// Ordered runs covering the visible string.
  ///
  /// # Errors
  /// Reports the first invalid span size or color with its input index.
  pub fn new(
    spans: &'a [TextSpan],
    length: usize,
    family: &'a FontFamily,
    size: f32,
  ) -> Result<Self, TextError> {
    let mut styles: Vec<StyleRun<'a>> = Vec::new();
    let mut paints = Vec::new();
    if spans.is_empty() && length > 0 {
      styles.push(StyleRun {
        end: length,
        family,
        style: FaceStyle::Regular,
        size,
      });
      paints.push(PaintRun {
        end: length,
        color: WHITE,
      });
    }

    let mut end = 0;
    for (index, span) in spans.iter().enumerate() {
      let size = span.size.unwrap_or(size);
      if !size.is_finite() || size <= 0.0 {
        return Err(TextError::InvalidStyle {
          field: "size",
          value: size.to_string(),
          span: Some(index),
          reason: "expected a positive finite number of logical pixels".into(),
        });
      }
      validate_color(span.color, Some(index))?;
      if span.text.is_empty() {
        continue;
      }

      end += span.text.len();
      paints.push(PaintRun {
        end,
        color: span.color,
      });
      let family = span.family.as_ref().unwrap_or(family);
      if let Some(previous) = styles.last_mut() {
        if previous.size == size
          && previous.style == span.style
          && previous
            .family
            .candidates(span.style)
            .map(|font| font.identity)
            .eq(family.candidates(span.style).map(|font| font.identity))
        {
          previous.end = end;
          continue;
        }
      }
      styles.push(StyleRun {
        end,
        family,
        style: span.style,
        size,
      });
    }
    return Ok(Self { styles, paints });
  }
}
