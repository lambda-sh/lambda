//! Width-constrained line shaping with final contextual edge measurements.

use std::ops::Range;

use lambda_platform::text::analysis::{
  DirectionalRun,
  Grapheme,
  HardLine,
  Paragraph,
};

use super::{
  shaping::{
    Glyph,
    GlyphSource,
    LineShaper,
  },
  TextError,
  TextWrap,
};

/// Shaped content of one measured line before alignment.
pub(super) struct ShapedLine {
  /// Original grapheme indices in the containing paragraph.
  pub graphemes: Range<usize>,
  /// Final directional runs in visual order for interaction geometry.
  pub runs: Vec<DirectionalRun>,
  /// Original visible bytes, excluding the hard break.
  pub bytes: Range<usize>,
  /// Glyphs with final joining forms, spacing and directional ordering.
  pub glyphs: Vec<Glyph>,
  /// Advance in logical pixels including spaces and tab stops.
  width: f32,
}

/// Advances a tab to the next stop relative to the current line's start.
///
/// # Arguments
/// - `pen` - Distance already advanced in logical pixels.
/// - `tab` - Four base spaces in logical pixels, if available.
/// - `bytes` - Input range of the tab for diagnostics.
///
/// # Returns
/// The positive distance to the next tab stop.
///
/// # Errors
/// Reports an unusable base font space metric.
fn tab_advance(
  pen: f32,
  tab: Option<f32>,
  bytes: Range<usize>,
) -> Result<f32, TextError> {
  let interval = tab
    .filter(|value| value.is_finite() && *value > 0.0)
    .ok_or_else(|| TextError::LayoutFailed {
      bytes,
      reason: "base font needs a positive space advance for tabs".into(),
    })?;
  return Ok(interval - pen.rem_euclid(interval));
}

impl LineShaper<'_> {
  /// Shapes a candidate with exactly the context that survives a break.
  ///
  /// # Arguments
  /// - `paragraph` - Original levels and cluster mapping.
  /// - `range` - Logical graphemes within the current hard line.
  /// - `tab` - Base tab interval in logical pixels, if available.
  ///
  /// # Returns
  /// Visual glyphs and the measured advance with line-relative tabs.
  ///
  /// # Errors
  /// Reports invalid shaping results, unrepresentable metrics or tab stops.
  fn measure_line(
    &self,
    paragraph: &Paragraph<'_>,
    range: Range<usize>,
    tab: Option<f32>,
  ) -> Result<ShapedLine, TextError> {
    let clusters = &paragraph.graphemes()[range.clone()];
    let bytes = match (clusters.first(), clusters.last()) {
      (Some(first), Some(last)) => first.bytes.start..last.bytes.end,
      _ => self.bytes.clone(),
    };
    let runs = paragraph.visual_runs(range.clone()).ok_or_else(|| {
      TextError::LayoutFailed {
        bytes: bytes.clone(),
        reason: "invalid line boundaries".into(),
      }
    })?;
    let mut glyphs = Self {
      bytes: bytes.clone(),
      ..*self
    }
    .shape(paragraph, &runs)?;
    let mut width = 0.0;
    let mut advance = |glyph: &mut Glyph| -> Result<(), TextError> {
      if matches!(glyph.source, GlyphSource::Tab) {
        glyph.advance = tab_advance(width, tab, glyph.bytes.clone())?;
      }
      width += glyph.advance;
      return Ok(());
    };

    if paragraph.base_level() == 1 {
      glyphs.iter_mut().rev().try_for_each(&mut advance)?;
    } else {
      glyphs.iter_mut().try_for_each(advance)?;
    }

    if !width.is_finite() {
      return Err(TextError::LayoutFailed {
        bytes,
        reason: "line advance exceeds layout precision".into(),
      });
    }
    return Ok(ShapedLine {
      graphemes: range,
      runs,
      bytes,
      glyphs,
      width,
    });
  }

  /// Wraps a hard line at legal breaks while guaranteeing forward progress.
  ///
  /// # Arguments
  /// - `paragraph` - Source paragraph with its resolved base level.
  /// - `line` - Mandatory line before applying width constraints.
  /// - `wrap` - Policy for choosing interior break opportunities.
  /// - `width` - Maximum logical width, or `None` for an unconstrained line.
  /// - `tab` - Base tab interval in logical pixels, if available.
  ///
  /// # Returns
  /// At least one measured line, including for empty hard lines.
  ///
  /// # Errors
  /// Returns a shaping or measurement error before any layout is published.
  pub fn wrap_line(
    &self,
    paragraph: &Paragraph<'_>,
    line: &HardLine,
    wrap: TextWrap,
    width: Option<f32>,
    tab: Option<f32>,
  ) -> Result<Vec<ShapedLine>, TextError> {
    let complete = self.measure_line(paragraph, line.graphemes.clone(), tab)?;
    let Some(limit) = width.filter(|limit| {
      wrap != TextWrap::None
        && complete.width > *limit
        && line.graphemes.len() > 1
    }) else {
      return Ok(vec![complete]);
    };

    // Estimate cuts from one full shaping pass. Reusing these widths avoids
    // repeatedly shaping the entire remaining suffix in narrow columns.
    let clusters = &paragraph.graphemes()[line.graphemes.clone()];
    let hints = width_hints(clusters, &complete.glyphs);
    let mut lines = Vec::new();
    let mut start = 0;
    while start < clusters.len() {
      let mut pen = 0.0;
      let mut end = start;
      while end < clusters.len() {
        let bytes = clusters[end].bytes.clone();
        let advance = if &self.text[bytes.clone()] == "\t" {
          tab_advance(pen, tab, bytes)?
        } else {
          hints[end]
        };
        if pen + advance > limit {
          break;
        }
        pen += advance;
        end += 1;
      }

      // A single overwide cluster always occupies a line of its own.
      end = end.max(start + 1);
      let measure = |last| {
        let first = line.graphemes.start + start;
        return self.measure_line(
          paragraph,
          first..line.graphemes.start + last,
          tab,
        );
      };
      let mut candidate = measure(end)?;
      while candidate.width > limit && end > start + 1 {
        end -= 1;
        candidate = measure(end)?;
      }
      while candidate.width <= limit && end < clusters.len() {
        let extended = measure(end + 1)?;
        if extended.width > limit {
          break;
        }
        candidate = extended;
        end += 1;
      }

      if wrap == TextWrap::Word && end < clusters.len() {
        // No fitting word boundary means the first word itself is too
        // wide. Keep the largest fitting grapheme prefix in that case.
        let mut boundary = end;
        while boundary > start && !clusters[boundary - 1].can_break_after {
          boundary -= 1;
        }
        while boundary > start && boundary < end {
          let word = measure(boundary)?;
          if word.width <= limit {
            candidate = word;
            end = boundary;
            break;
          }
          boundary -= 1;
          while boundary > start && !clusters[boundary - 1].can_break_after {
            boundary -= 1;
          }
        }
      }

      lines.push(candidate);
      start = end;
    }
    return Ok(lines);
  }
}

/// Distributes cluster advances across their source graphemes for estimation.
///
/// # Arguments
/// - `clusters` - Logical graphemes of the hard line.
/// - `glyphs` - Visual glyphs before soft wrapping.
///
/// # Returns
/// Estimated advances in logical pixels. Final shaping verifies each cut.
fn width_hints(clusters: &[Grapheme], glyphs: &[Glyph]) -> Vec<f32> {
  let mut widths = vec![0.0; clusters.len()];
  for glyph in glyphs {
    let first =
      clusters.partition_point(|item| item.bytes.end <= glyph.bytes.start);
    let last =
      clusters.partition_point(|item| item.bytes.start < glyph.bytes.end);
    let share = glyph.advance / (last - first).max(1) as f32;
    for width in &mut widths[first..last] {
      *width += share;
    }
  }
  return widths;
}
