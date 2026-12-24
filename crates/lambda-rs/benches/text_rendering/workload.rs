//! Fixed display inputs shared by release runs and pixel checks.

use std::{
  hint::black_box,
  time::Instant,
};

use super::engine::{
  render::{
    camera::Camera2DBuilder,
    text::{
      TextBatch,
      TextDraw,
      TextTechnique,
    },
    viewport::{
      Viewport,
      ViewportBuilder,
    },
  },
  text::{
    Font,
    FontFamily,
    TextLayout,
    TextLayoutBuilder,
    TextRect,
  },
};

/// Constant physical viewport on both standard and high-density displays.
pub const EXTENT: [u32; 2] = [1080, 760];

/// One operation per process keeps cold and steady distributions separate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Workload {
  /// First visible Arabic and Latin subtitle.
  Subtitle,
  /// Wrap the same long conversation at alternating widths.
  Resize,
  /// Hit testing and dragging over an unchanged conversation.
  Select,
  /// Change one digit of a 1,000-glyph display.
  Score,
  /// Recolor one range of the same display.
  Recolor,
  /// Change the display tint without replacing its layout.
  Tint,
  /// Replay one compatible run with all glyphs resident.
  #[default]
  Redraw,
  /// Move a clip through additional lines of multilingual text.
  Scroll,
  /// Pan, turn and zoom a fixed set of world labels.
  Camera,
  /// Change forced bitmap resolution with only A resident.
  Bitmap,
  /// Repeat the same scale changes with both keys resident.
  Prewarmed,
  /// Cycle three page-sized keys through two slots.
  Pressure,
}

/// Stable command-line names in suite execution order.
pub const CASES: [(&str, Workload); 12] = [
  ("subtitle", Workload::Subtitle),
  ("resize", Workload::Resize),
  ("select", Workload::Select),
  ("score", Workload::Score),
  ("recolor", Workload::Recolor),
  ("tint", Workload::Tint),
  ("redraw", Workload::Redraw),
  ("scroll", Workload::Scroll),
  ("camera", Workload::Camera),
  ("bitmap", Workload::Bitmap),
  ("prewarmed", Workload::Prewarmed),
  ("pressure", Workload::Pressure),
];

impl Workload {
  /// Counts ink-bearing glyphs after shaping for the pinned fixtures.
  ///
  /// # Returns
  /// Expected visible instances per successful draw, verified by readback
  /// tests against the actual preparation path.
  pub fn visible(self) -> usize {
    return match self {
      // The Arabic face emits two ink glyphs for bytes 6..8, including
      // a zero-advance mark. The space advances without emitting ink.
      Self::Subtitle => 10,
      Self::Score | Self::Recolor | Self::Tint | Self::Camera => 1_000,
      Self::Pressure | Self::Bitmap | Self::Prewarmed => 1,
      _ => 10_000,
    };
  }

  /// Determines the number of layout builds expected inside an interval.
  ///
  /// # Returns
  /// One for a measured build, zero when the layout must be retained.
  pub fn builds(self) -> usize {
    return usize::from(matches!(
      self,
      Self::Subtitle | Self::Resize | Self::Score
    ));
  }
}

/// Independent clock readings for one visible frame in nanoseconds.
#[derive(Default)]
#[cfg_attr(test, allow(dead_code))]
pub struct Timings {
  /// Cold font loading only.
  pub fonts: Option<u128>,
  /// Initial layout or active reflow.
  pub layout: Option<u128>,
  /// Pointer lookup without selection geometry.
  pub hit: Option<u128>,
  /// Highlight interval generation from the current drag.
  pub selection: Option<u128>,
  /// Range painting or draw tint.
  pub paint: Option<u128>,
  /// From the beginning of text work through presentation.
  pub active: u128,
  /// Time spent in the deliberate oversized submission.
  pub rejection: Option<u128>,
  /// Valid redraw duration immediately after rejection.
  pub retry: Option<u128>,
}

/// Scene retained across updates outside the measured command list.
pub struct Fixture {
  /// Operation selected for this run.
  workload: Workload,
  /// Full pass bounds in physical pixels.
  viewport: Viewport,
  /// Builder sharing the original fixture font identities.
  builder: TextLayoutBuilder,
  /// Primary label or conversation.
  layout: TextLayout,
  /// Original batch for replay without rebuilding its draw storage.
  retained: TextBatch,
  /// Three distinct page-sized labels for the pressure test.
  large: Vec<TextDraw>,
  /// Fixed counter retained for the two paint-only cases.
  digit: Option<TextLayout>,
  /// Reused storage for visual highlight geometry.
  rectangles: Vec<TextRect>,
}

/// Pinned two-script input with a digit identifying every row.
///
/// # Arguments
/// - `rows`: Number of hard lines.
/// - `pairs`: Number of Latin and Japanese pairs per line.
///
/// # Returns
/// The visible source with no trailing newline.
fn conversation(rows: usize, pairs: usize) -> String {
  let line = "A日".repeat(pairs);
  return (0..rows)
    .map(|index| format!("{line}{}", index % 10))
    .collect::<Vec<_>>()
    .join("\n");
}

/// Creates a batch containing one snapshot.
///
/// # Arguments
/// - `draw`: Positioned label.
///
/// # Returns
/// A replayable batch.
fn single(draw: TextDraw) -> TextBatch {
  let mut batch = TextBatch::new();
  batch.push(draw);
  return batch;
}

impl Fixture {
  /// Builds the measured subtitle or prepares a steady workload before warmup.
  ///
  /// # Arguments
  /// - `workload`: Operation selected for the run.
  /// - `timing`: Setup durations retained for cold runs.
  ///
  /// # Returns
  /// A fixture ready for the first frame.
  ///
  /// # Errors
  /// Reports invalid font data, missing coverage or layout failure.
  pub fn new(workload: Workload, timing: &mut Timings) -> Result<Self, String> {
    let start = Instant::now();
    let load = |bytes: &[u8]| {
      return Font::from_bytes(bytes)
        .map(|font| FontFamily::new(&font))
        .map_err(|error| error.to_string());
    };
    let latin = load(include_bytes!("../../assets/fonts/latin-variable.ttf"))?;
    let builder = match workload {
      Workload::Subtitle => {
        let arabic = load(include_bytes!("../../assets/fonts/arabic.ttf"))?;
        TextLayoutBuilder::new(&arabic, 32.0)
          .with_language("ar")
          .with_fallback(&latin)
      }
      Workload::Redraw
      | Workload::Scroll
      | Workload::Resize
      | Workload::Select => {
        let japanese = load(include_bytes!("../../assets/fonts/japanese.ttf"))?;
        TextLayoutBuilder::new(&latin, 6.0)
          .with_language("ja")
          .with_fallback(&japanese)
      }
      Workload::Camera => TextLayoutBuilder::new(&latin, 3.0),
      _ => TextLayoutBuilder::new(&latin, 16.0),
    };
    timing.fonts = Some(start.elapsed().as_nanos());

    let source = match workload {
      Workload::Subtitle => "مرحبا Alex".to_owned(),
      Workload::Resize => conversation(16, 312), // 16 × 625
      Workload::Select | Workload::Redraw => conversation(80, 62),
      Workload::Scroll => conversation(97, 62),
      Workload::Score | Workload::Recolor | Workload::Tint => (0..27)
        .map(|_| "A".repeat(37))
        .collect::<Vec<_>>()
        .join("\n"),
      _ => "A".to_owned(),
    };
    let start = Instant::now();
    let layout = builder.build(&source).map_err(|error| error.to_string())?;
    timing.layout = Some(start.elapsed().as_nanos());
    if !layout.missing_ranges().is_empty() || layout.ink_bounds().is_none() {
      return Err(format!("invalid {workload:?} font coverage"));
    }
    let retained = single(TextDraw::screen(&layout, [12.0, 12.0]));
    let mut large = Vec::new();
    if workload == Workload::Pressure {
      for size in [920.0, 950.0, 980.0] {
        let letter = TextLayoutBuilder::new(&latin, size)
          .build("A")
          .map_err(|error| error.to_string())?;
        let ink = letter.ink_bounds().ok_or("missing pressure outline")?;
        large.push(TextDraw::screen(
          &letter,
          [20.0 - ink.origin[0], 20.0 - ink.origin[1]],
        ));
      }
    }
    let digit = if matches!(workload, Workload::Recolor | Workload::Tint) {
      Some(builder.build("0").map_err(|error| error.to_string())?)
    } else {
      None
    };
    return Ok(Self {
      digit,
      workload,
      viewport: ViewportBuilder::new().build(EXTENT[0], EXTENT[1]),
      builder,
      layout,
      retained,
      large,
      rectangles: Vec::new(),
    });
  }

  /// Attempts all three unique page-sized images before replaying one hit.
  ///
  /// # Arguments
  /// - `frame`: Zero-based frame within the phase.
  ///
  /// # Returns
  /// A batch that must fail reservation or `None` for ordinary frames.
  pub fn oversized(&self, frame: usize) -> Option<TextBatch> {
    if self.workload != Workload::Pressure || frame % 32 != 3 {
      return None;
    }
    let mut batch = TextBatch::new();
    for draw in &self.large {
      batch.push(draw.clone());
    }
    return Some(batch);
  }

  /// Performs exactly the selected operation before the visible submission.
  ///
  /// # Arguments
  /// - `frame`: Zero-based frame in the current phase.
  /// - `warmup`: True while priming caches before recording.
  /// - `timing`: Destination for individual operation times.
  ///
  /// # Returns
  /// One visible, compatible batch for the named pass.
  ///
  /// # Errors
  /// Propagates layout, interaction or camera failures.
  ///
  /// # Panics
  /// Panics if the private fixture lacks its required lines or large labels.
  pub fn batch(
    &mut self,
    frame: usize,
    warmup: bool,
    timing: &mut Timings,
  ) -> Result<TextBatch, String> {
    let origin = [12.0, 12.0];
    let mut batch = self.retained.clone();
    match self.workload {
      Workload::Subtitle | Workload::Redraw => {}
      Workload::Resize => {
        let width = if frame.is_multiple_of(2) {
          690.0
        } else {
          920.0
        };
        let builder = self.builder.clone().with_width(width);
        let start = Instant::now();
        let layout = builder
          .build(self.layout.text())
          .map_err(|error| error.to_string())?;
        timing.layout = Some(start.elapsed().as_nanos());
        batch = single(TextDraw::screen(&layout, origin));
      }
      Workload::Select => {
        let start = Instant::now();
        let caret = self
          .layout
          .hit_test(black_box([350.0, 452.0]))
          .map_err(|error| error.to_string())?;
        timing.hit = Some(start.elapsed().as_nanos());
        let start = Instant::now();
        self
          .layout
          .selection_rects(0..caret.byte, &mut self.rectangles)
          .map_err(|error| error.to_string())?;
        timing.selection = Some(start.elapsed().as_nanos());
        if black_box(&self.rectangles).is_empty() {
          return Err("drag selected no text".into());
        }
      }
      Workload::Score | Workload::Recolor | Workload::Tint => {
        let color = if frame.is_multiple_of(2) {
          [0.2, 0.8, 1.0, 1.0]
        } else {
          [1.0, 0.8, 0.2, 1.0]
        };
        let digit = if self.workload == Workload::Score {
          let source = (frame % 10).to_string();
          let start = Instant::now();
          let label = self
            .builder
            .build(&source)
            .map_err(|error| error.to_string())?;
          timing.layout = Some(start.elapsed().as_nanos());
          label
        } else {
          let start = Instant::now();
          let draw = if self.workload == Workload::Recolor {
            let painted = self
              .layout
              .recolored(0..20, color)
              .map_err(|error| error.to_string())?;
            TextDraw::screen(&painted, origin)
          } else {
            TextDraw::screen(&self.layout, origin).with_tint(color)
          };
          timing.paint = Some(start.elapsed().as_nanos());
          batch = single(draw);
          self.digit.clone().ok_or("missing fixed counter")?
        };
        batch.push(TextDraw::screen(&digit, [500.0, 12.0]));
      }
      Workload::Scroll => {
        let row = frame % 17;
        let lines = self.layout.lines();
        let shift = lines[row].bounds.origin[1];
        let height = lines[row + 80].bounds.origin[1] - shift;
        let clip = ViewportBuilder::new()
          .with_coordinates(12, 12)
          .build(1000, height.round() as u32);
        batch = single(
          TextDraw::screen(&self.layout, [12.0, 12.0 - shift]).with_clip(&clip),
        );
      }
      Workload::Camera => {
        let progress = (frame % 256) as f32 / 255.0;
        let camera = Camera2DBuilder::new()
          .with_position(4.0 * progress, 2.0 * progress)
          .with_rotation_in_turns(0.125 * progress)
          .with_zoom(0.5 + 3.5 * progress)
          .build(&self.viewport)
          .map_err(|error| error.to_string())?;
        batch = TextBatch::new();
        for row in 0..25 {
          for column in 0..40 {
            let point =
              [(column as f32 - 20.0) * 3.3, (row as f32 - 12.0) * 4.0];
            batch.push(TextDraw::world(&self.layout, &camera, point));
          }
        }
      }
      Workload::Bitmap | Workload::Prewarmed => {
        let second =
          frame % 4 == 2 && (!warmup || self.workload == Workload::Prewarmed);
        batch = single(
          TextDraw::screen(&self.layout, origin)
            .with_scale(if second { 2.0 } else { 1.0 })
            .with_technique(TextTechnique::Bitmap),
        );
      }
      Workload::Pressure => {
        let index = if frame % 32 == 3 { frame - 1 } else { frame };
        batch = single(self.large[index % 3].clone());
      }
    }
    return Ok(batch);
  }
}
