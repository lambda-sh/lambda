//! Script-aware OpenType shaping with logical UTF-8 clusters and visual glyphs.

use std::ops::Range;

use harfrust::{
  Buffer,
  Direction,
  Language,
  Script,
  ShapeOptions,
  ShaperFont,
};
use read_fonts::{
  tables::{
    gdef::CaretValue,
    glyf::Glyph,
  },
  types::GlyphId,
  TableProvider,
};

use super::font::FontFace;

/// Outside the index range of a standalone face with a 16-bit glyph count.
/// Keep invisible clusters until their neighboring byte ranges are finalized.
const INVISIBLE_GLYPH: u16 = u16::MAX;

/// A writing system chosen for a run, with the backend identifier kept private.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WritingSystem(
  /// Script used to select OpenType shaping features.
  Script,
);

/// Identifies the first specific script within a grapheme.
///
/// # Arguments
/// - `grapheme` - Original text of an extended grapheme cluster.
///
/// # Returns
/// Its writing system, or `None` for common, inherited or unknown text that
/// may share the script of a neighboring grapheme.
pub fn writing_system(grapheme: &str) -> Option<WritingSystem> {
  return grapheme
    .chars()
    .map(|character| harfrust::unicode::script(u32::from(character)))
    .find(|script| {
      !matches!(
        *script,
        Script::COMMON | Script::INHERITED | Script::UNKNOWN
      )
    })
    .map(WritingSystem);
}

/// Context for one uninterrupted span of the same script, level and face.
#[derive(Clone, Copy)]
pub struct ShapeRun<'text> {
  /// Slice to shape. Returned cluster offsets are relative to this slice.
  pub text: &'text str,
  /// Preceding text on the same line for contextual forms across font changes.
  pub before: &'text str,
  /// Following text on the same line, excluded at a line break.
  pub after: &'text str,
  /// Script resolved across neutral clusters, if known.
  pub script: Option<WritingSystem>,
  /// Validated language tag, or `und` for the default.
  pub language: &'text str,
  /// True for an odd bidirectional embedding level.
  pub right_to_left: bool,
}

/// One output glyph in visual order at the default font instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapedGlyph {
  /// Face-local index. Zero signals that the cluster needs fallback.
  pub index: u16,
  /// Half-open original UTF-8 range relative to the shaped run.
  pub bytes: Range<usize>,
  /// Horizontal pen motion in design units, including kerning.
  pub advance: i32,
  /// Position relative to the pen in design units, with positive Y up.
  pub offset: [i32; 2],
}

impl FontFace {
  /// Shapes a single directional run with contextual forms and ligatures.
  ///
  /// # Arguments
  /// - `run` - Text and shaping properties including adjacent line context.
  ///
  /// # Returns
  /// Glyphs in display order. Multiple glyphs may share a logical cluster.
  /// An all-ignorable run can produce an empty result.
  ///
  /// # Errors
  /// Rejects unrepresentable input lengths, failed shaping and invalid
  /// output indices. Glyph zero is recoverable by choosing another font.
  pub fn shape(&self, run: ShapeRun<'_>) -> Result<Vec<ShapedGlyph>, String> {
    if run.text.len() > u32::MAX as usize {
      return Err("run exceeds the shaping cluster index limit".into());
    }

    let mut buffer = Buffer::new();
    buffer.push_str(run.text);
    buffer.set_pre_context(run.before);
    buffer.set_post_context(run.after);
    buffer.set_direction(if run.right_to_left {
      Direction::RightToLeft
    } else {
      Direction::LeftToRight
    });
    buffer.set_script(run.script.map(|script| script.0));
    buffer.set_language(Language::new(run.language));
    buffer.set_invisible_glyph(Some(GlyphId::new(u32::from(INVISIBLE_GLYPH))));
    buffer.guess_segment_properties();

    let font = ShaperFont::new(self.font());
    harfrust::shape(&font, &mut buffer, ShapeOptions::default())
      .map_err(|error| error.to_string())?;
    if !buffer.allocation_successful() {
      return Err("insufficient space for the shaped run".into());
    }

    let mut glyphs = Vec::with_capacity(buffer.len());
    for (info, position) in
      buffer.glyph_infos().iter().zip(buffer.glyph_positions())
    {
      let index = u16::try_from(info.glyph_id)
        .map_err(|_| "glyph index exceeds the outline format")?;
      let start = info.cluster as usize;
      if (index != INVISIBLE_GLYPH && info.glyph_id >= self.font().num_glyphs())
        || start >= run.text.len()
        || !run.text.is_char_boundary(start)
      {
        return Err(
          "invalid glyph or input cluster returned by shaping".into(),
        );
      }
      glyphs.push(ShapedGlyph {
        index,
        bytes: start..run.text.len(),
        advance: position.x_advance,
        offset: [position.x_offset, position.y_offset],
      });
    }

    // Walk from the logical end. All marks in a cluster receive the same
    // exclusive end, even when the buffer is in reverse reading order.
    let mut next = run.text.len();
    let mut end = next;
    let mut finish = |glyph: &mut ShapedGlyph| {
      if glyph.bytes.start != next {
        end = next;
        next = glyph.bytes.start;
      }
      glyph.bytes.end = end;
    };
    if run.right_to_left {
      glyphs.iter_mut().for_each(&mut finish);
    } else {
      glyphs.iter_mut().rev().for_each(finish);
    }

    glyphs.retain(|glyph| glyph.index != INVISIBLE_GLYPH);
    return Ok(glyphs);
  }

  /// Reads horizontal ligature carets at the font's default instance.
  ///
  /// # Arguments
  /// - `glyph` - Shaped glyph index in this face.
  ///
  /// # Returns
  /// Design-unit positions from the glyph origin, or `None` for absent,
  /// invalid or unresolvable data. Layout can then subdivide the advance.
  pub fn ligature_carets(&self, glyph: u16) -> Option<Vec<i16>> {
    let tables = self.font().tables();
    let definitions = tables.gdef().ok()?;
    let list = definitions.lig_caret_list()?.ok()?;
    let identifier = GlyphId::new(u32::from(glyph));
    let position = list.coverage().ok()?.get(identifier)?;
    let ligature = list.lig_glyphs().get(position as usize).ok()?;
    let mut carets = Vec::new();

    for value in ligature.caret_values().iter() {
      let coordinate = match value.ok()? {
        CaretValue::Format1(entry) => entry.coordinate(),
        CaretValue::Format2(entry) => {
          let locations = tables.loca(None).ok()?;
          let outlines = tables.glyf().ok()?;
          let Glyph::Simple(outline) =
            locations.get(identifier, &outlines)?.into_glyph()?
          else {
            return None;
          };
          let index = usize::from(entry.caret_value_point_index());
          outline.points().nth(index)?.x
        }
        // Device adjustments are for hinted output. Layout is unhinted
        // and the default instance uses the base design coordinate.
        CaretValue::Format3(entry) => entry.coordinate(),
      };
      carets.push(coordinate);
    }

    return (!carets.is_empty()).then_some(carets);
  }
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
