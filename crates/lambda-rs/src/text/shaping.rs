//! Resolve whole-grapheme font fallback before retaining positioned glyphs.

use std::ops::Range;

use lambda_platform::text::{
  analysis::{
    DirectionalRun,
    Grapheme,
    Paragraph,
  },
  shape::{
    writing_system,
    ShapeRun,
    ShapedGlyph,
    WritingSystem,
  },
};

use super::{
  span::StyleRun,
  Font,
  FontFamily,
  TextError,
};

/// Source of an image or spacing operation in a retained layout.
#[derive(Clone)]
pub(crate) enum GlyphSource {
  /// Retained face and shaped glyph index, independent of atlas residency.
  Face(Font, u16),
  /// Built-in outline used when no face supplies the replacement character.
  MissingBox,
  /// Horizontal tab whose advance depends on the pen position.
  Tab,
}

/// One visual glyph with source mapping and logical-pixel measurements.
#[derive(Clone)]
pub(crate) struct Glyph {
  /// Unscaled outline envelope retained at final placement for culling.
  /// Blank glyphs and the synthetic box have no font outline.
  #[cfg(feature = "text-rendering")]
  pub outline: Option<lambda_platform::text::font::OutlineBounds>,
  /// Image source or spacing operation.
  pub source: GlyphSource,
  /// Absolute input byte range, including the original bytes of replacements.
  pub bytes: Range<usize>,
  /// Requested logical pixels per em.
  pub size: f32,
  /// Horizontal pen motion in logical pixels, including kerning.
  pub advance: f32,
  /// Offset from the pen until placement, then the absolute layout origin.
  pub origin: [f32; 2],
  /// Whether the source lacked a usable glyph in every requested family.
  pub replaced: bool,
}

/// Shaping inputs shared by all runs of the same line.
pub(super) struct LineShaper<'a> {
  /// Complete visible input for absolute byte indexing.
  pub text: &'a str,
  /// Context limits for joining at this line's edges.
  pub bytes: Range<usize>,
  /// Contiguous font and size ranges in logical order.
  pub styles: &'a [StyleRun<'a>],
  /// Families to try after the span's primary family.
  pub fallbacks: &'a [FontFamily],
  /// Language tag validated by paragraph analysis.
  pub language: &'a str,
}

impl LineShaper<'_> {
  /// Shapes graphemes in visual run order, retaining logical ranges.
  ///
  /// # Arguments
  /// - `paragraph` - Direction and boundaries for the containing paragraph.
  /// - `runs` - Resolved visual runs within the current line.
  ///
  /// # Returns
  /// Visual glyphs ready for placement. Empty lines produce no glyphs.
  ///
  /// # Errors
  /// Reports shaping failures or unrepresentable metrics.
  pub fn shape(
    &self,
    paragraph: &Paragraph<'_>,
    runs: &[DirectionalRun],
  ) -> Result<Vec<Glyph>, TextError> {
    let mut output = Vec::new();
    for run in runs {
      let clusters = &paragraph.graphemes()[run.graphemes.clone()];
      let reversed = run.level % 2 == 1;
      let mut previous = None;
      let mut scripts = Vec::with_capacity(clusters.len());
      for cluster in clusters {
        let content = &self.text[cluster.bytes.clone()];
        previous = writing_system(content).or(previous);
        scripts.push((previous, content == "\t"));
      }

      // Leading punctuation adopts the first specific script in this run.
      let leading = scripts.iter().find_map(|(script, _)| *script);
      let mut groups = Vec::new();
      let mut start = 0;
      while start < clusters.len() {
        let (script, tab) = scripts[start];
        let script = script.or(leading);
        let index = self
          .styles
          .partition_point(|style| style.end <= clusters[start].bytes.start);
        let style = &self.styles[index];
        let mut end = start + 1;
        while !tab
          && end < clusters.len()
          && clusters[end].bytes.start < style.end
          && !scripts[end].1
          && scripts[end].0.or(leading) == script
        {
          end += 1;
        }
        groups.push((start..end, script, tab, style));
        start = end;
      }
      if reversed {
        groups.reverse();
      }

      // Only a change in actual face, size, script or direction should
      // interrupt kerning. Resolve requested styles before joining them.
      let mut resolved = Vec::new();
      for sequence in groups.chunk_by(|left, right| {
        !left.2 && !right.2 && left.1 == right.1 && left.3.size == right.3.size
      }) {
        let destination = if sequence.len() == 1 {
          &mut output
        } else {
          &mut resolved
        };
        for (range, script, tab, style) in sequence {
          if *tab {
            destination.push(Glyph {
              #[cfg(feature = "text-rendering")]
              outline: None,
              source: GlyphSource::Tab,
              bytes: clusters[range.start].bytes.clone(),
              size: style.size,
              advance: 0.0,
              origin: [0.0; 2],
              replaced: false,
            });
          } else {
            self.shape_group(
              &clusters[range.clone()],
              style,
              *script,
              reversed,
              destination,
            )?;
          }
        }

        if sequence.len() > 1 {
          self.join_faces(&resolved, sequence[0].1, reversed, &mut output)?;
          resolved.clear();
        }
      }
    }
    return Ok(output);
  }

  /// Tries complete contextual runs before retrying uncovered graphemes.
  ///
  /// # Arguments
  /// - `clusters` - Nonempty logical slice sharing a script and direction.
  /// - `style` - Primary family, requested face and logical size.
  /// - `script` - Resolved writing system, if the run has one.
  /// - `reversed` - True for right-to-left visual order.
  /// - `output` - Destination for fully resolved glyphs in visual order.
  ///
  /// # Errors
  /// Returns the affected range and cause if shaping or scaling fails.
  fn shape_group(
    &self,
    clusters: &[Grapheme],
    style: &StyleRun<'_>,
    script: Option<WritingSystem>,
    reversed: bool,
    output: &mut Vec<Glyph>,
  ) -> Result<(), TextError> {
    let faces: Vec<_> = std::iter::once(style.family)
      .chain(self.fallbacks)
      .flat_map(|family| family.candidates(style.style))
      .collect();

    // Re-shape both sides of each fallback boundary. Context outside a
    // group is available to joining rules but cannot form a ligature in it.
    let mut pending = vec![(clusters, 0)];
    while let Some((group, candidate)) = pending.pop() {
      let Some(font) = faces.get(candidate) else {
        let start = output.len();
        for cluster in group {
          output.push(Self::replacement(
            cluster.bytes.clone(),
            &faces,
            style.size,
          )?);
        }
        if reversed {
          output[start..].reverse();
        }
        continue;
      };

      let bytes = group[0].bytes.start..group[group.len() - 1].bytes.end;
      let glyphs = self.shape_face(font, bytes.clone(), script, reversed)?;

      if glyphs.iter().any(|glyph| glyph.index == 0) {
        let mut retry = vec![false; group.len()];
        for missing in glyphs.iter().filter(|glyph| glyph.index == 0) {
          let start = bytes.start + missing.bytes.start;
          let end = bytes.start + missing.bytes.end;
          let first = group.partition_point(|item| item.bytes.end <= start);
          let last = group.partition_point(|item| item.bytes.start < end);
          retry[first..last].fill(true);
        }

        let previous = pending.len();
        let mut first = 0;
        while first < group.len() {
          let mut last = first + 1;
          while last < group.len() && retry[last] == retry[first] {
            last += 1;
          }
          pending
            .push((&group[first..last], candidate + usize::from(retry[first])));
          first = last;
        }
        if !reversed {
          pending[previous..].reverse();
        }
        continue;
      }

      Self::append(output, font, style.size, bytes, glyphs)?;
    }
    return Ok(());
  }

  /// Reshapes adjacent styled pieces that selected the same physical face.
  ///
  /// # Arguments
  /// - `resolved` - Visual glyphs sharing a script, size and direction.
  /// - `script` - Script selected for this sequence.
  /// - `reversed` - True for right-to-left shaping.
  /// - `output` - Destination for final glyphs in visual order.
  ///
  /// # Errors
  /// Reports invalid shaping results or metrics for a joined run.
  fn join_faces(
    &self,
    resolved: &[Glyph],
    script: Option<WritingSystem>,
    reversed: bool,
    output: &mut Vec<Glyph>,
  ) -> Result<(), TextError> {
    for group in resolved.chunk_by(|left, right| {
      !left.replaced
        && !right.replaced
        && matches!(
          (&left.source, &right.source),
          (GlyphSource::Face(first, _), GlyphSource::Face(second, _))
            if first.identity == second.identity
        )
    }) {
      let first = &group[0];
      let last = &group[group.len() - 1];
      let bytes = first.bytes.start.min(last.bytes.start)
        ..first.bytes.end.max(last.bytes.end);
      let style = self.styles.partition_point(|item| item.end <= bytes.start);
      if bytes.end > self.styles[style].end {
        if let GlyphSource::Face(font, _) = &first.source {
          let joined =
            self.shape_face(font, bytes.clone(), script, reversed)?;
          if joined.iter().all(|glyph| glyph.index != 0) {
            Self::append(output, font, first.size, bytes, joined)?;
            continue;
          }
        }
      }
      output.extend_from_slice(group);
    }
    return Ok(());
  }

  /// Shapes one candidate face with context limited to this visual line.
  ///
  /// # Arguments
  /// - `font` - Face selected for the range.
  /// - `bytes` - Logical source range within the line.
  /// - `script` - Resolved script if available.
  /// - `reversed` - True for right-to-left shaping.
  ///
  /// # Returns
  /// Glyphs with byte offsets relative to the requested range.
  ///
  /// # Errors
  /// Reports shaping failures with their absolute source range.
  fn shape_face(
    &self,
    font: &Font,
    bytes: Range<usize>,
    script: Option<WritingSystem>,
    reversed: bool,
  ) -> Result<Vec<ShapedGlyph>, TextError> {
    return font
      .face
      .shape(ShapeRun {
        text: &self.text[bytes.clone()],
        before: &self.text[self.bytes.start..bytes.start],
        after: &self.text[bytes.end..self.bytes.end],
        language: self.language,
        script,
        right_to_left: reversed,
      })
      .map_err(|reason| TextError::LayoutFailed {
        bytes: bytes.clone(),
        reason,
      });
  }

  /// Scales resolved glyphs and restores absolute source offsets.
  ///
  /// # Arguments
  /// - `output` - Destination in visual order.
  /// - `font` - Face retained by every glyph.
  /// - `size` - Requested logical pixels per em.
  /// - `bytes` - Absolute source range of the run.
  /// - `glyphs` - Shaped glyphs in design units.
  ///
  /// # Errors
  /// Reports unrepresentable scaling for the selected face.
  fn append(
    output: &mut Vec<Glyph>,
    font: &Font,
    size: f32,
    bytes: Range<usize>,
    glyphs: Vec<ShapedGlyph>,
  ) -> Result<(), TextError> {
    let scale = font
      .face
      .metrics(size)
      .ok_or_else(|| TextError::LayoutFailed {
        bytes: bytes.clone(),
        reason: "font scale exceeds layout precision".into(),
      })?
      .scale;
    for glyph in glyphs {
      let start = bytes.start + glyph.bytes.start;
      let end = bytes.start + glyph.bytes.end;
      output.push(Glyph {
        #[cfg(feature = "text-rendering")]
        outline: None,
        source: GlyphSource::Face(font.clone(), glyph.index),
        bytes: start..end,
        size,
        advance: glyph.advance as f32 * scale,
        origin: [
          glyph.offset[0] as f32 * scale,
          -((glyph.offset[1] as f32) * scale),
        ],
        replaced: false,
      });
    }

    return Ok(());
  }

  /// Substitutes a replacement glyph while preserving the original range.
  ///
  /// # Arguments
  /// - `bytes` - One uncovered extended grapheme in the original input.
  /// - `faces` - Font candidates in style and fallback order.
  /// - `size` - Logical pixels per em for this span.
  ///
  /// # Returns
  /// The first available replacement face, or a one-em built-in box.
  ///
  /// # Errors
  /// Reports an unrepresentable scale for the selected replacement face.
  fn replacement(
    bytes: Range<usize>,
    faces: &[&Font],
    size: f32,
  ) -> Result<Glyph, TextError> {
    let mut glyph = Glyph {
      #[cfg(feature = "text-rendering")]
      outline: None,
      source: GlyphSource::MissingBox,
      bytes,
      size,
      advance: size,
      origin: [0.0; 2],
      replaced: true,
    };
    for font in faces {
      if let Some(index) = font.face.glyph_index('\u{fffd}') {
        let metrics =
          font
            .face
            .metrics(size)
            .ok_or_else(|| TextError::LayoutFailed {
              bytes: glyph.bytes.clone(),
              reason: "replacement metrics exceed layout precision".into(),
            })?;
        if let Some(advance) = font.face.advance(index) {
          glyph.source = GlyphSource::Face((*font).clone(), index);
          glyph.advance = f32::from(advance) * metrics.scale;
          break;
        }
      }
    }
    return Ok(glyph);
  }
}
