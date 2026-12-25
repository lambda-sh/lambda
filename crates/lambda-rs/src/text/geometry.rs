//! Grapheme-indexed interaction geometry shared by all draws of a layout.

use std::ops::Range;

use lambda_platform::text::analysis::Paragraph;

use super::{
  shaping::{
    Glyph,
    GlyphSource,
  },
  wrapping::ShapedLine,
  TextError,
  TextLayout,
  TextRect,
};

/// Which side of a logical boundary supplies the caret position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affinity {
  /// Attach to the end of the preceding logical grapheme.
  Upstream,
  /// Attach to the start of the following logical grapheme.
  Downstream,
}

/// A visible UTF-8 boundary and its preferred visual representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPosition {
  /// Byte offset at an extended grapheme boundary in [`TextLayout::text`].
  pub byte: usize,
  /// Chooses a side at wraps and bidirectional boundaries.
  pub affinity: Affinity,
}

/// One grapheme's line-relative advance interval in logical reading order.
struct Cell {
  /// Absolute UTF-8 bytes occupied by the original cluster.
  bytes: Range<usize>,
  /// Logical start X, greater than the end X for right-to-left text.
  start: f32,
  /// Logical end X, in layout pixels from the physical left of this line.
  end: f32,
}

/// One unambiguous hit-test choice for a visual coordinate.
#[derive(Clone, Copy)]
struct Stop {
  /// Horizontal line-relative offset in logical pixels.
  horizontal: f32,
  /// Preferred logical position at this coordinate.
  position: TextPosition,
}

/// Indices addressing the same line in logical and visual order.
struct LineIndex {
  /// Graphemes in increasing byte order, excluding hard breaks.
  cells: Vec<Cell>,
  /// Cell ranges in physical left-to-right order.
  runs: Vec<Range<usize>>,
  /// Distinct caret coordinates sorted by X for binary search.
  stops: Vec<Stop>,
}

/// Retained layout query data independent of the graphics context.
#[derive(Default)]
pub(super) struct Geometry {
  /// One index per final text line.
  lines: Vec<LineIndex>,
  /// Regular face height for the single caret of an empty layout.
  empty_height: f32,
}

impl Geometry {
  /// Starts an interaction index for a new layout.
  ///
  /// # Arguments
  /// - `empty_height` - Regular face line height in logical pixels.
  ///
  /// # Returns
  /// An index ready to receive final lines in vertical order.
  pub fn new(empty_height: f32) -> Self {
    return Self {
      lines: Vec::new(),
      empty_height,
    };
  }

  /// Indexes one final line using the shaping pass's original cluster mapping.
  ///
  /// # Arguments
  /// - `paragraph` - Paragraph that owns the line's grapheme ranges.
  /// - `line` - Measured glyphs and visual runs before alignment.
  pub fn push(&mut self, paragraph: &Paragraph<'_>, line: &ShapedLine) {
    let clusters = &paragraph.graphemes()[line.graphemes.clone()];
    let mut cells: Vec<_> = clusters
      .iter()
      .map(|cluster| Cell {
        bytes: cluster.bytes.clone(),
        start: 0.0,
        end: 0.0,
      })
      .collect();
    let mut runs = Vec::with_capacity(line.runs.len());
    let mut reversed = vec![false; cells.len()];
    for run in &line.runs {
      let start = run.graphemes.start - line.graphemes.start;
      let end = run.graphemes.end - line.graphemes.start;
      reversed[start..end].fill(run.level % 2 == 1);
      runs.push(start..end);
    }

    // Several marks can contribute to the same cell. A ligature can
    // contribute to several cells. Accumulate widths before positioning.
    for glyph in &line.glyphs {
      let first =
        cells.partition_point(|cell| cell.bytes.end <= glyph.bytes.start);
      let last =
        cells.partition_point(|cell| cell.bytes.start < glyph.bytes.end);
      if first < last {
        distribute(glyph, reversed[first], &mut cells[first..last]);
      }
    }

    let mut pen = 0.0;
    for run in &runs {
      let right_to_left = reversed[run.start];
      let mut place = |cell: &mut Cell| {
        let next = pen + cell.end;
        (cell.start, cell.end) = if right_to_left {
          (next, pen)
        } else {
          (pen, next)
        };
        pen = next;
      };
      if right_to_left {
        cells[run.clone()].iter_mut().rev().for_each(&mut place);
      } else {
        cells[run.clone()].iter_mut().for_each(place);
      }
    }

    let mut stops = Vec::with_capacity(cells.len() * 2);
    for cell in &cells {
      stops.push(Stop {
        horizontal: cell.start,
        position: TextPosition {
          byte: cell.bytes.start,
          affinity: Affinity::Downstream,
        },
      });
      stops.push(Stop {
        horizontal: cell.end,
        position: TextPosition {
          byte: cell.bytes.end,
          affinity: Affinity::Upstream,
        },
      });
    }
    if stops.is_empty() {
      stops.push(Stop {
        horizontal: 0.0,
        position: TextPosition {
          byte: line.bytes.start,
          affinity: Affinity::Downstream,
        },
      });
    }
    stops.sort_unstable_by(|left, right| {
      return left
        .horizontal
        .total_cmp(&right.horizontal)
        .then_with(|| {
          (left.position.affinity == Affinity::Upstream)
            .cmp(&(right.position.affinity == Affinity::Upstream))
        })
        .then_with(|| left.position.byte.cmp(&right.position.byte));
    });
    stops.dedup_by(|left, right| left.horizontal == right.horizontal);
    self.lines.push(LineIndex { cells, runs, stops });
  }
}

/// Assigns one glyph advance to logical cells using available ligature carets.
///
/// # Arguments
/// - `glyph` - Measured glyph in the final line.
/// - `reversed` - Whether logical order proceeds from right to left.
/// - `cells` - Nonempty covered graphemes with widths accumulated in `end`.
fn distribute(glyph: &Glyph, reversed: bool, cells: &mut [Cell]) {
  if cells.len() == 1 {
    cells[0].end += glyph.advance;
    return;
  }

  let carets = match &glyph.source {
    GlyphSource::Face(font, index) => font
      .face
      .ligature_carets(*index)
      .zip(font.face.metrics(glyph.size)),
    _ => None,
  };
  if let Some((positions, metrics)) = carets {
    let cuts: Vec<_> = positions
      .iter()
      .map(|coordinate| {
        glyph.origin[0] + f32::from(*coordinate) * metrics.scale
      })
      .collect();
    if cuts.len() + 1 == cells.len()
      && cuts
        .iter()
        .all(|value| *value > 0.0 && *value < glyph.advance)
      && cuts.windows(2).all(|pair| pair[0] < pair[1])
    {
      let mut previous = 0.0;
      for (index, next) in cuts.into_iter().chain([glyph.advance]).enumerate() {
        let logical = if reversed {
          cells.len() - index - 1
        } else {
          index
        };
        cells[logical].end += next - previous;
        previous = next;
      }
      return;
    }
  }

  let width = glyph.advance / cells.len() as f32;
  for cell in cells {
    cell.end += width;
  }
}

impl TextLayout {
  /// Finds the nearest visual caret to a layout-space point.
  ///
  /// Points outside the layout clamp to the nearest line and visual edge.
  /// Ties prefer the lower line, smaller X, downstream affinity, then byte.
  ///
  /// # Arguments
  /// - `point` - Finite horizontal and vertical coordinates in logical pixels.
  ///
  /// # Returns
  /// The selected logical position, or byte zero downstream for empty text.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidGeometry`] for a nonfinite coordinate.
  pub fn hit_test(&self, point: [f32; 2]) -> Result<TextPosition, TextError> {
    if !point.iter().all(|value| value.is_finite()) {
      return Err(TextError::InvalidGeometry {
        field: "point",
        reason: "expected finite layout coordinates".into(),
      });
    }
    if self.lines().is_empty() {
      return Ok(TextPosition {
        byte: 0,
        affinity: Affinity::Downstream,
      });
    }

    let index = self
      .lines()
      .partition_point(|line| line.bounds.origin[1] <= point[1])
      .saturating_sub(1);
    let origin = self.lines()[index].bounds.origin[0];
    let stops = &self.geometry().lines[index].stops;
    let right =
      stops.partition_point(|stop| origin + stop.horizontal < point[0]);
    let left = right.saturating_sub(1);
    if right == stops.len() {
      return Ok(stops[left].position);
    }
    let before = point[0] - (origin + stops[left].horizontal);
    let after = (origin + stops[right].horizontal) - point[0];
    if before <= after {
      return Ok(stops[left].position);
    }
    return Ok(stops[right].position);
  }

  /// Locates a logical position on the requested side of a visual boundary.
  ///
  /// # Arguments
  /// - `position` - Original visible grapheme boundary and preferred affinity.
  ///
  /// # Returns
  /// A zero-width line-height rectangle in logical pixels. Empty input
  /// returns a caret at the origin using the builder's regular font.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidRange`] for an offset beyond the input
  /// or [`TextError::InvalidBoundary`] for a split grapheme or CRLF pair.
  pub fn caret(&self, position: TextPosition) -> Result<TextRect, TextError> {
    let byte = position.byte;
    self.validate_range(&(byte..byte))?;
    if self.lines().is_empty() {
      return Ok(TextRect {
        origin: [0.0; 2],
        size: [0.0, self.geometry().empty_height],
      });
    }

    let mut index = self.line_for_byte(byte);
    if position.affinity == Affinity::Upstream
      && index > 0
      && self.lines()[index - 1].bytes.end == byte
    {
      index -= 1;
    }
    let bounds = self.lines()[index].bounds;
    let cells = &self.geometry().lines[index].cells;
    let next = cells.partition_point(|cell| cell.bytes.start < byte);
    let preceding = next.checked_sub(1).map(|previous| cells[previous].end);
    let following = cells.get(next).map(|cell| cell.start);
    let offset = match position.affinity {
      Affinity::Upstream => preceding.or(following),
      Affinity::Downstream => following.or(preceding),
    }
    .unwrap_or(0.0);
    return Ok(TextRect {
      origin: [bounds.origin[0] + offset, bounds.origin[1]],
      size: [0.0, bounds.size[1]],
    });
  }

  /// Replaces the output with merged visual highlights for a logical range.
  ///
  /// # Arguments
  /// - `bytes` - Ordered half-open range of visible UTF-8 grapheme boundaries.
  /// - `output` - Reusable storage, cleared on success even for empty ranges.
  ///
  /// # Returns
  /// Success after writing rectangles in line order and then increasing X.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidRange`] or [`TextError::InvalidBoundary`]
  /// before modifying the caller's vector if either endpoint is invalid.
  pub fn selection_rects(
    &self,
    bytes: Range<usize>,
    output: &mut Vec<TextRect>,
  ) -> Result<(), TextError> {
    self.validate_range(&bytes)?;
    output.clear();
    if bytes.is_empty() {
      return Ok(());
    }

    let first = self.line_for_byte(bytes.start);
    for (index, line) in self.lines().iter().enumerate().skip(first) {
      if line.bytes.start >= bytes.end {
        break;
      }
      let mapping = &self.geometry().lines[index];
      let cells = &mapping.cells;
      let start = cells.partition_point(|cell| cell.bytes.end <= bytes.start);
      let end = cells.partition_point(|cell| cell.bytes.start < bytes.end);
      let mut previous_end = None;
      for run in &mapping.runs {
        let first = start.max(run.start);
        let last = end.min(run.end);
        if first >= last {
          continue;
        }
        let leading = cells[first].start;
        let trailing = cells[last - 1].end;
        let left = leading.min(trailing);
        let right = leading.max(trailing);
        if left == right {
          continue;
        }
        let horizontal = line.bounds.origin[0];
        if let Some(previous) =
          output.last_mut().filter(|_| previous_end == Some(left))
        {
          previous.size[0] = horizontal + right - previous.origin[0];
        } else {
          output.push(TextRect {
            origin: [horizontal + left, line.bounds.origin[1]],
            size: [right - left, line.bounds.size[1]],
          });
        }
        previous_end = Some(right);
      }
    }
    return Ok(());
  }

  /// Finds the final line starting at or before a visible offset.
  ///
  /// # Arguments
  /// - `byte` - Offset at or before the end of the visible source.
  ///
  /// # Returns
  /// The matching line index, preferring the later line at a soft wrap.
  /// Empty layouts use zero as a sentinel.
  fn line_for_byte(&self, byte: usize) -> usize {
    return self
      .lines()
      .partition_point(|line| line.bytes.start <= byte)
      .saturating_sub(1);
  }

  /// Checks a visible range without altering selection or paint storage.
  ///
  /// # Arguments
  /// - `bytes` - Half-open original source range.
  ///
  /// # Returns
  /// Success for ordered endpoints at extended grapheme boundaries.
  ///
  /// # Errors
  /// Returns the invalid range or first offending byte offset.
  pub(super) fn validate_range(
    &self,
    bytes: &Range<usize>,
  ) -> Result<(), TextError> {
    let length = self.text().len();
    if bytes.start > bytes.end || bytes.end > length {
      return Err(TextError::InvalidRange {
        bytes: bytes.clone(),
        length,
      });
    }
    for byte in [bytes.start, bytes.end] {
      if byte == 0 || byte == length {
        continue;
      }
      let index = self.line_for_byte(byte);
      let line = &self.lines()[index];
      if byte == line.bytes.start || byte == line.bytes.end {
        continue;
      }
      let cells = &self.geometry().lines[index].cells;
      if cells
        .binary_search_by_key(&byte, |cell| cell.bytes.start)
        .is_err()
      {
        return Err(TextError::InvalidBoundary { byte });
      }
    }
    return Ok(());
  }
}
