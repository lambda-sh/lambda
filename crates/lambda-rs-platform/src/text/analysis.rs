//! Unicode boundaries and reading order in original UTF-8 byte coordinates.
//!
//! The pinned ICU segmenter uses the stable UAX 14 line rules (15.1)
//! and its compiled dictionary for Thai. Resolve levels on whole paragraphs
//! before applying line-specific whitespace resets and visual ordering.

use std::{
  collections::HashSet,
  ops::Range,
};

use icu_segmenter::{
  options::{
    LineBreakOptions,
    LineBreakStrictness,
  },
  GraphemeClusterSegmenter,
  LineSegmenter,
};
use language_tags::LanguageTag;
use unicode_bidi::{
  Level,
  ParagraphBidiInfo,
};

/// Unicode version of the extended grapheme cluster data.
pub const GRAPHEME_VERSION: &str = icu_segmenter_data::unicode_tag!();
/// Common Locale Data Repository release used to bake the segmentation data.
pub const SEGMENTATION_DATA_VERSION: &str = icu_segmenter_data::cldr_tag!();
/// Unicode version of the bidirectional character classes.
pub const DIRECTION_VERSION: (u64, u64, u64) = unicode_bidi::UNICODE_VERSION;

/// Base reading direction for resolving embedded runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
  /// Use each paragraph's first strong character, defaulting to left to right.
  Auto,
  /// Force an even base level without overriding embedded runs.
  LeftToRight,
  /// Force an odd base level without overriding embedded runs.
  RightToLeft,
}

/// A source cluster that cannot be divided by wrapping or fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grapheme {
  /// Half-open byte range in the full, unnormalized input.
  pub bytes: Range<usize>,
  /// Whether word wrapping can end a line after this cluster.
  pub can_break_after: bool,
}

/// A line delimited by a mandatory break or the end of the input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardLine {
  /// Source bytes excluding the terminating control or CRLF pair.
  pub bytes: Range<usize>,
  /// Indices into the enclosing paragraph's graphemes, excluding the break.
  pub graphemes: Range<usize>,
  /// Original control bytes, empty at end of input.
  pub terminator: Range<usize>,
}

/// A contiguous range with one resolved embedding level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectionalRun {
  /// Logical indices into the paragraph's graphemes, even for reversed runs.
  pub graphemes: Range<usize>,
  /// Even levels read left to right. Odd levels read right to left.
  pub level: u8,
}

/// Directional analysis shared by all hard and wrapped lines in a paragraph.
#[derive(Debug)]
pub struct Paragraph<'text> {
  /// Absolute byte offset corresponding to offset zero in `direction`.
  start: usize,
  /// Per-byte levels and original classes, borrowing the paragraph text.
  direction: ParagraphBidiInfo<'text>,
  /// All clusters in source order, including mandatory breaks.
  graphemes: Vec<Grapheme>,
  /// Mandatory lines in source order, including empty lines.
  lines: Vec<HardLine>,
}

impl Paragraph<'_> {
  /// Reads the resolved paragraph direction for alignment.
  ///
  /// # Returns
  /// Zero for left to right or one for right to left.
  pub fn base_level(&self) -> u8 {
    return self.direction.paragraph_level.number();
  }

  /// Borrows the original source clusters.
  ///
  /// # Returns
  /// The ordered graphemes including any terminating paragraph separator.
  pub fn graphemes(&self) -> &[Grapheme] {
    return &self.graphemes;
  }

  /// Borrows the paragraph's mandatory line divisions.
  ///
  /// # Returns
  /// Each unwrapped line, including those with no printable characters.
  pub fn lines(&self) -> &[HardLine] {
    return &self.lines;
  }

  /// Reorders a final line without re-resolving neutral characters in isolation.
  ///
  /// # Arguments
  /// - `range` - Logical grapheme indices in one hard line, excluding breaks.
  ///
  /// # Returns
  /// Runs in visual order, an empty vector for an empty line, or `None`
  /// for invalid indices or a range containing a mandatory separator.
  pub fn visual_runs(
    &self,
    range: Range<usize>,
  ) -> Option<Vec<DirectionalRun>> {
    let clusters = self.graphemes.get(range.clone())?;
    if clusters.is_empty() {
      return Some(Vec::new());
    }

    let first = clusters.first()?.bytes.start;
    let bytes = first - self.start..clusters.last()?.bytes.end - self.start;
    let source = self.direction.text.get(bytes.clone())?;
    if source.contains(is_hard_break) {
      return None;
    }

    // Limit the library's level copy to this line. Cloning a whole paragraph
    // per line would become quadratic for narrow columns.
    let line = ParagraphBidiInfo {
      text: source,
      original_classes: self.direction.original_classes[bytes.clone()].to_vec(),
      levels: self.direction.levels[bytes].to_vec(),
      paragraph_level: self.direction.paragraph_level,
      is_pure_ltr: self.direction.is_pure_ltr,
    };
    let levels = line.reordered_levels(0..source.len());

    // Use the leading scalar's level for the entire grapheme. Reorder runs
    // instead of bytes so a combining mark never separates from its base.
    let mut runs: Vec<DirectionalRun> = Vec::new();
    let mut run_levels = Vec::new();
    for (index, cluster) in range.zip(clusters) {
      let level = levels[cluster.bytes.start - first];
      if let Some(previous) = runs.last_mut() {
        if previous.level == level.number() {
          previous.graphemes.end = index + 1;
          continue;
        }
      }

      runs.push(DirectionalRun {
        graphemes: index..index + 1,
        level: level.number(),
      });
      run_levels.push(level);
    }

    let order = ParagraphBidiInfo::reorder_visual(&run_levels);
    return Some(order.into_iter().map(|index| runs[index].clone()).collect());
  }
}

/// Validates tag syntax without rejecting unknown languages by registry age.
///
/// # Arguments
/// - `language` - BCP 47 language tag, including optional private-use subtags.
///
/// # Returns
/// The parsed tag for locale selection.
///
/// # Errors
/// Reports malformed syntax or duplicate variants or extension singletons.
fn parse_language(language: &str) -> Result<LanguageTag, String> {
  if language
    .split('-')
    .any(|part| !(1..=8).contains(&part.len()))
  {
    return Err("language subtags must contain one to eight characters".into());
  }
  let tag = LanguageTag::parse(language).map_err(|error| error.to_string())?;

  let mut variants = HashSet::new();
  let mut extensions = HashSet::new();
  if tag.variant_subtags().any(|part| !variants.insert(part))
    || tag
      .extension_subtags()
      .any(|(key, _)| !extensions.insert(key))
  {
    return Err("duplicate language variant or extension".into());
  }

  return Ok(tag);
}

/// Identifies the controls that start a fresh direction calculation.
///
/// # Arguments
/// - `character` - Input scalar at a grapheme boundary.
///
/// # Returns
/// True for paragraph breaks, false for other characters and line-only breaks.
fn is_paragraph_break(character: char) -> bool {
  return matches!(character, '\r' | '\n' | '\u{85}' | '\u{2029}');
}

/// Identifies hard breaks, including those that preserve the paragraph.
///
/// # Arguments
/// - `character` - Original input scalar.
///
/// # Returns
/// True when this scalar forces a line break, false otherwise.
fn is_hard_break(character: char) -> bool {
  return is_paragraph_break(character)
    || matches!(character, '\u{b}' | '\u{c}' | '\u{2028}');
}

/// Resolves source ranges, break opportunities and direction before shaping.
///
/// # Arguments
/// - `text` - Visible UTF-8 input borrowed by the returned paragraphs.
/// - `language` - BCP 47 tag. Use `und` for default line-breaking rules.
/// - `direction` - Base direction applied independently to every paragraph.
///
/// # Returns
/// Paragraphs in source order. Empty input yields no paragraphs. A trailing
/// break creates an empty final line.
///
/// # Errors
/// Returns a reason if the language tag is malformed.
pub fn analyze<'text>(
  text: &'text str,
  language: &str,
  direction: Direction,
) -> Result<Vec<Paragraph<'text>>, String> {
  let tag = parse_language(language)?;
  if text.is_empty() {
    return Ok(Vec::new());
  }

  let base = match direction {
    Direction::Auto => None,
    Direction::LeftToRight => Some(Level::ltr()),
    Direction::RightToLeft => Some(Level::rtl()),
  };
  let locale = tag.primary_language().parse().ok();
  let mut options = LineBreakOptions::default();
  options.content_locale = locale.as_ref();
  if matches!(tag.primary_language(), "ja" | "zh") {
    options.strictness = Some(LineBreakStrictness::Normal);
  }

  let segmenter = LineSegmenter::new_dictionary(options);
  let mut opportunities = segmenter.segment_str(text).peekable();
  let mut paragraphs = Vec::new();
  let mut graphemes = Vec::new();
  let mut lines = Vec::new();
  let mut paragraph_start = 0;
  let mut line_start = 0;
  let mut first_cluster = 0;
  let mut start = 0;

  // Merge ordered boundary streams in one pass. UAX 29 keeps CRLF together.
  for end in GraphemeClusterSegmenter::new().segment_str(text).skip(1) {
    while opportunities.next_if(|offset| *offset < end).is_some() {}
    let index = graphemes.len();
    graphemes.push(Grapheme {
      bytes: start..end,
      can_break_after: opportunities.peek() == Some(&end),
    });

    let cluster = &text[start..end];
    if cluster.starts_with(is_hard_break) {
      lines.push(HardLine {
        bytes: line_start..start,
        graphemes: first_cluster..index,
        terminator: start..end,
      });
      line_start = end;
      first_cluster = index + 1;
    }
    if cluster.starts_with(is_paragraph_break) {
      paragraphs.push(Paragraph {
        start: paragraph_start,
        direction: ParagraphBidiInfo::new(&text[paragraph_start..start], base),
        graphemes: std::mem::take(&mut graphemes),
        lines: std::mem::take(&mut lines),
      });
      paragraph_start = end;
      first_cluster = 0;
    }
    start = end;
  }

  lines.push(HardLine {
    bytes: line_start..text.len(),
    graphemes: first_cluster..graphemes.len(),
    terminator: text.len()..text.len(),
  });
  paragraphs.push(Paragraph {
    start: paragraph_start,
    direction: ParagraphBidiInfo::new(&text[paragraph_start..], base),
    graphemes,
    lines,
  });

  return Ok(paragraphs);
}

#[cfg(test)]
mod tests;
