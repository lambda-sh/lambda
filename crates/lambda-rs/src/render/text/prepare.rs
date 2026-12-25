//! Validate all views and cull glyphs before changing any device resources.

use std::ops::Range;

use lambda_platform::text::bitmap::{
  GlyphImage,
  RasterGlyph,
  MAX_IMAGE_EDGE,
};

use super::{
  atlas::{
    Atlas,
    Generation,
    ImageKey,
    Outcome,
  },
  batch::Resources,
  Placement,
  Projection,
  TextBatch,
  TextDraw,
  TextTechnique,
};
use crate::{
  render::{
    camera::Camera,
    viewport::Viewport,
  },
  text::shaping::{
    Glyph,
    GlyphSource,
  },
};

/// A linear page stores one byte per texel, including the outer gutters.
const PAGE_EDGE: u32 = MAX_IMAGE_EDGE + 2;
/// Total device storage charged for each allocated page.
pub(super) const PAGE_BYTES: u64 = PAGE_EDGE as u64 * PAGE_EDGE as u64;

/// Five three-float vertex attributes, using the existing instance format.
///
/// Rows zero and one store clip-space origin, right and down for each axis.
/// Row two stores the texture origin and width in normalized coordinates.
/// Row three holds normalized image height, straight alpha and field mode.
/// Row four contains straight linear red, green and blue.
pub(super) type Instance = [[f32; 3]; 5];

/// Requested limits and per-device scratch, allocated on first text use.
pub(in crate::render) struct State {
  /// Shared bitmap and distance-field budget in bytes.
  atlas_bytes: u64,
  /// Maximum number of visible instances across an entire command list.
  max_instances: u32,
  /// Reused CPU data after device limits pass validation.
  pub(super) storage: Option<Box<Preparation>>,
}

impl Default for State {
  /// Chooses sixteen lazy pages and up to 65,536 instances per list.
  ///
  /// # Returns
  /// An uninitialized renderer with the default budgets.
  fn default() -> Self {
    return Self::new(16 * PAGE_BYTES, 65_536);
  }
}

impl State {
  /// Records application limits without touching a graphics device.
  ///
  /// # Arguments
  /// - `atlas_bytes` - Shared atlas budget in bytes.
  /// - `max_instances` - Cap on visible glyphs across every pass.
  ///
  /// # Returns
  /// Unvalidated configuration with no atlas or instance allocation.
  pub(in crate::render) fn new(atlas_bytes: u64, max_instances: u32) -> Self {
    return Self {
      atlas_bytes,
      max_instances,
      storage: None,
    };
  }

  /// Checks hardware and host limits before creating any text scratch.
  ///
  /// # Arguments
  /// - `device` - Maximum texture edge in texels and buffer size in bytes.
  ///
  /// # Returns
  /// Mutable storage reused for each list on this context's device.
  ///
  /// # Errors
  /// Rejects insufficient budgets, impossible sizes or unsupported devices.
  pub(in crate::render) fn prepare(
    &mut self,
    device: (u32, u64),
  ) -> Result<&mut Preparation, String> {
    if let Some(ref mut storage) = self.storage {
      return Ok(storage);
    }
    let (maximum_edge, maximum_buffer) = device;
    let pages = self.atlas_bytes / PAGE_BYTES;
    let capacity = u64::from(self.max_instances);
    let stride = size_of::<Instance>() as u64;
    let buffer = capacity
      .checked_mul(stride)
      .ok_or("text instance buffer size overflow")?;
    let host_limit = isize::MAX as u64;
    let scratch_stride = size_of::<Visible>().max(size_of::<Run>()) as u64;
    if pages == 0
      || pages > u64::from(u32::MAX)
      || pages > host_limit / PAGE_BYTES
      || maximum_edge < PAGE_EDGE
    {
      return Err(format!(
        "text atlas budget {} bytes requires {pages} pages, expected at least \
         one representable {PAGE_EDGE}-texel page, device edge limit {maximum_edge}",
        self.atlas_bytes
      ));
    }
    if capacity == 0
      || buffer > maximum_buffer
      || buffer > host_limit
      || capacity > host_limit / scratch_stride
    {
      return Err(format!(
        "text limit {capacity} instances needs {buffer} buffer bytes, expected \
         positive capacity within device limit {maximum_buffer} and host limit {host_limit}"
      ));
    }
    return Ok(self.storage.insert(Box::new(Preparation {
      limit: self.max_instances,
      atlas: Atlas::new(pages as usize),
      visible: Vec::new(),
      instances: Vec::new(),
      runs: Vec::new(),
      resources: None,
      #[cfg(feature = "profiling-render")]
      work: Default::default(),
      attempted_writes: 0,
      list_length: 0,
      active: false,
    })));
  }
}

/// An ordered text command and the exact graphics state at that command.
pub(in crate::render) struct BatchInput<'list> {
  /// Zero-based command index, unique across the whole list.
  pub command: usize,
  /// Physical width and height of the selected color destination.
  pub target: [u32; 2],
  /// Active physical viewport, including its target-relative origin.
  pub viewport: &'list Viewport,
  /// Most recent explicit scissor or the current viewport after a reset.
  pub scissor: &'list Viewport,
  /// Immutable command snapshot.
  pub batch: &'list TextBatch,
}

/// Half-open physical target bounds after all clipping operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Clip {
  /// Inclusive top-left texel.
  pub start: [u32; 2],
  /// Exclusive bottom-right texel.
  pub end: [u32; 2],
}

impl Clip {
  /// Intersects with a target-relative viewport while ignoring its depths.
  ///
  /// # Arguments
  /// - `rectangle` - Half-open clip or scissor, possibly outside the target.
  fn intersect(&mut self, rectangle: &Viewport) {
    self.start[0] = self.start[0].max(rectangle.x);
    self.start[1] = self.start[1].max(rectangle.y);
    self.end[0] = self.end[0].min(rectangle.x.saturating_add(rectangle.width));
    self.end[1] = self.end[1].min(rectangle.y.saturating_add(rectangle.height));
  }

  /// Tests the two target axes and both normals of the projected quad.
  ///
  /// # Arguments
  /// - `quad` - Top left, top right and bottom left in target pixels.
  ///
  /// # Returns
  /// True for a positive-area intersection. Edge contact alone is outside.
  fn overlaps(self, quad: [[f64; 2]; 3]) -> bool {
    let [origin, right, down] = quad;
    let across = [right[0] - origin[0], right[1] - origin[1]];
    let along = [down[0] - origin[0], down[1] - origin[1]];
    let center = [
      (f64::from(self.start[0]) + f64::from(self.end[0])) * 0.5,
      (f64::from(self.start[1]) + f64::from(self.end[1])) * 0.5,
    ];
    let offset = [
      (right[0] + down[0]) * 0.5 - center[0],
      (right[1] + down[1]) * 0.5 - center[1],
    ];
    let half = [
      f64::from(self.end[0] - self.start[0]) * 0.5,
      f64::from(self.end[1] - self.start[1]) * 0.5,
    ];
    for normal in [
      [1.0, 0.0],
      [0.0, 1.0],
      [-across[1], across[0]],
      [-along[1], along[0]],
    ] {
      let project = |vector: [f64; 2]| {
        return (vector[0] * normal[0] + vector[1] * normal[1]).abs();
      };
      let extent = (project(across) + project(along)) * 0.5
        + half[0] * normal[0].abs()
        + half[1] * normal[1].abs();
      if project(offset) >= extent {
        return false;
      }
    }
    return true;
  }
}

/// Source and grouping state for one visible glyph until submission.
pub(super) struct Visible {
  /// Command boundary prevents merging across intervening graphics work.
  pub(super) command: usize,
  /// Shaped source retained only for this list's possible raster jobs.
  source: GlyphSource,
  /// Stable identity without color, transform or clip.
  key: ImageKey,
  /// Unpadded image dimensions, including any distance spread.
  size: [u32; 2],
  /// Target-relative intersection used by both culling and encoding.
  clip: Clip,
}

impl Visible {
  /// Generates the reserved image from its retained shaped source.
  ///
  /// # Returns
  /// Linear coverage or distance samples, excluding the atlas gutter.
  ///
  /// # Errors
  /// Reports a spacing glyph, a raster failure or inconsistent dimensions.
  pub(super) fn generate(&self) -> Result<GlyphImage, String> {
    let source = match &self.source {
      GlyphSource::Face(font, index) => RasterGlyph::Face {
        face: &font.face,
        index: *index,
      },
      GlyphSource::MissingBox => RasterGlyph::MissingBox,
      GlyphSource::Tab => return Err("cannot rasterize a tab".into()),
    };
    let size = match self.key.generation {
      Generation::Bitmap(size) | Generation::Distance { size, .. } => size,
    };
    let mask = {
      #[cfg(feature = "profiling-render")]
      let _raster = crate::profiling::render::phase("render.text.rasterize");
      source
        .rasterize(size)?
        .ok_or("no pixels for a visible glyph")?
    };
    let image = match self.key.generation {
      Generation::Bitmap(_) => mask,
      Generation::Distance { .. } => {
        #[cfg(feature = "profiling-render")]
        let _field = crate::profiling::render::phase("render.text.distance");
        mask.to_distance_field()?
      }
    };
    if image.bounds.size != self.size {
      return Err(format!(
        "generated glyph {:?} differs from reservation {:?}",
        image.bounds.size, self.size
      ));
    }
    return Ok(image);
  }
}

/// A maximal compatible interval within one text command.
#[derive(Debug)]
pub(super) struct Run {
  /// Command that owns this run.
  pub command: usize,
  /// Device-local texture page.
  pub page: usize,
  /// Resolved technique, never automatic.
  pub technique: TextTechnique,
  /// Effective physical scissor.
  pub clip: Clip,
  /// Disjoint instance interval in the list's shared buffer.
  pub instances: Range<u32>,
  /// Attachment-specific pipeline selected before issuing any writes.
  pub pipeline: Option<usize>,
}

/// Reusable list scratch and the context's persistent residency model.
pub(in crate::render) struct Preparation {
  /// Maximum number of visible instances across all passes.
  pub(super) limit: u32,
  /// Persistent mappings plus the proposed reservations for this list.
  pub(super) atlas: Atlas,
  /// Sources in painter's order, discarded at the end of the list.
  pub(super) visible: Vec<Visible>,
  /// Vertex data in the same order as the visible source records.
  pub(super) instances: Vec<Instance>,
  /// Adjacent compatible ranges, preserving command boundaries.
  pub(super) runs: Vec<Run>,
  /// Device objects created only for lists that contain visible ink.
  pub(super) resources: Option<Box<Resources>>,
  /// Work accumulated until this list is submitted or dropped.
  #[cfg(feature = "profiling-render")]
  pub(super) work: crate::profiling::render::TextWork,
  /// Length of the ordered miss prefix whose padded writes could complete.
  pub(super) attempted_writes: usize,
  /// Original command count for matching consumed commands to ordered runs.
  pub(super) list_length: usize,
  /// A completed plan must be committed or discarded before reuse.
  active: bool,
}

impl Preparation {
  /// Validates every draw before reserving any atlas slot.
  ///
  /// # Arguments
  /// - `inputs` - Commands with their active pass state in submission order.
  ///
  /// # Returns
  /// Success with all visible instances and ranges ready for upload.
  ///
  /// # Errors
  /// Rejects overlapping plans, invalid draws, arithmetic or budget failures.
  /// Unsuccessful plans release all new reservations and retained sources.
  #[cfg(all(test, lambda_text_fixtures))]
  pub(in crate::render) fn plan<'list>(
    &mut self,
    inputs: impl IntoIterator<Item = BatchInput<'list>>,
  ) -> Result<(), String> {
    return self.try_plan(inputs.into_iter().map(Ok), 0);
  }

  /// Plans validated commands and rolls back any interrupted traversal.
  ///
  /// # Arguments
  /// - `inputs` - Ordered text commands or the first invalid pass.
  /// - `list_length` - Command count, or zero for isolated planning tests.
  ///
  /// # Returns
  /// Success when all visible instances have pinned or reserved slots.
  ///
  /// # Errors
  /// Propagates a pass, placement or reservation error before any upload.
  pub(super) fn try_plan<'list>(
    &mut self,
    inputs: impl IntoIterator<Item = Result<BatchInput<'list>, String>>,
    list_length: usize,
  ) -> Result<(), String> {
    if self.active {
      return Err("previous text submission has not finished".into());
    }
    self.list_length = list_length;
    let result = self.collect(inputs);
    if result.is_err() {
      self.complete(false);
    } else {
      self.active = true;
    }
    return result;
  }

  /// Projects the complete visible set and resolves all reserved coordinates.
  ///
  /// # Arguments
  /// - `inputs` - Text commands in caller order.
  ///
  /// # Returns
  /// Success after constructing the final ordered runs.
  ///
  /// # Errors
  /// Propagates the first invalid view, draw or atlas reservation.
  fn collect<'list>(
    &mut self,
    inputs: impl IntoIterator<Item = Result<BatchInput<'list>, String>>,
  ) -> Result<(), String> {
    for input in inputs {
      let input = input?;
      let viewport = input.viewport;
      if viewport.width == 0
        || viewport.height == 0
        || viewport
          .x
          .checked_add(viewport.width)
          .is_none_or(|end| end > input.target[0])
        || viewport
          .y
          .checked_add(viewport.height)
          .is_none_or(|end| end > input.target[1])
        || !(0.0..=1.0).contains(&viewport.min_depth)
        || !(viewport.min_depth..=1.0).contains(&viewport.max_depth)
      {
        return Err(format!(
          "text command {} has invalid viewport {viewport:?} for target {:?}",
          input.command, input.target
        ));
      }
      let mut clip = Clip {
        start: [0; 2],
        end: input.target,
      };
      clip.intersect(viewport);
      clip.intersect(input.scissor);
      for (index, draw) in input.batch.draws.iter().enumerate() {
        self
          .draw(input.command, viewport, clip, draw)
          .map_err(|cause| {
            return format!(
              "text command {}, draw {index}: {cause}",
              input.command
            );
          })?;
      }
    }

    {
      #[cfg(feature = "profiling-render")]
      let _placement = crate::profiling::render::phase("render.text.place");
      self
        .atlas
        .reserve(self.visible.iter().map(|image| (image.key, image.size)))?;
    }
    for (index, (image, instance)) in
      self.visible.iter().zip(&mut self.instances).enumerate()
    {
      let slot = self
        .atlas
        .slot(image.key)
        .ok_or("missing text reservation")?;
      let [left, top] = slot.origin();
      let edge = PAGE_EDGE as f32;
      instance[2] = [
        (left + 1) as f32 / edge,
        (top + 1) as f32 / edge,
        image.size[0] as f32 / edge,
      ];
      instance[3][0] = image.size[1] as f32 / edge;
      let technique = match image.key.generation {
        Generation::Bitmap(_) => TextTechnique::Bitmap,
        Generation::Distance { .. } => TextTechnique::Sdf,
      };
      let end = index as u32 + 1;
      if let Some(last) = self.runs.last_mut() {
        if last.command == image.command
          && last.page == slot.page
          && last.clip == image.clip
          && last.technique == technique
        {
          last.instances.end = end;
          continue;
        }
      }
      self.runs.push(Run {
        command: image.command,
        page: slot.page,
        technique,
        clip: image.clip,
        instances: index as u32..end,
        pipeline: None,
      });
    }
    return Ok(());
  }

  /// Validates placement and appends one instance per intersecting image.
  ///
  /// # Arguments
  /// - `command` - Command index delimiting compatible runs.
  /// - `viewport` - Active physical projection rectangle.
  /// - `clip` - Target, viewport and scissor intersection.
  /// - `draw` - Immutable draw snapshot, including retained layout and paint.
  ///
  /// # Returns
  /// Success after culling and assembling the draw's visible instances.
  ///
  /// # Errors
  /// Rejects invalid transforms, camera mismatch, bad tint or excess work.
  fn draw(
    &mut self,
    command: usize,
    viewport: &Viewport,
    mut clip: Clip,
    draw: &TextDraw,
  ) -> Result<(), String> {
    let projection = draw.projection().map_err(|error| error.to_string())?;
    if !draw.tint.iter().all(|value| (0.0..=1.0).contains(value)) {
      return Err("tint requires finite linear components in [0, 1]".into());
    }
    if let Placement::Anchored(camera) | Placement::World(camera) =
      &draw.placement
    {
      if camera.viewport() != viewport {
        return Err("camera viewport differs from the active viewport".into());
      }
    }
    if let Some(rectangle) = &draw.clip {
      clip.intersect(rectangle);
    }
    if clip.start[0] >= clip.end[0] || clip.start[1] >= clip.end[1] {
      return Ok(());
    }
    for (glyph, paint) in draw.layout.painted_glyphs() {
      let (source, identity) = match &glyph.source {
        GlyphSource::Tab => continue,
        GlyphSource::MissingBox => (RasterGlyph::MissingBox, None),
        GlyphSource::Face(font, index) => {
          if glyph.outline.is_none() {
            continue;
          }
          (
            RasterGlyph::Face {
              face: &font.face,
              index: *index,
            },
            Some((font.identity, *index)),
          )
        }
      };
      let key = ImageKey::new(&projection, identity, glyph.size)?;
      let (resolution, spread) = match key.generation {
        Generation::Bitmap(size) => (size, 0),
        Generation::Distance { size, spread } => (size, i64::from(spread)),
      };
      let Some([left, top, right, bottom]) =
        source.texel_edges(glyph.outline, resolution)
      else {
        continue;
      };
      let edges =
        [left - spread, top - spread, right + spread, bottom + spread];
      let quad = project(&projection, glyph, resolution, edges)?;
      if !clip.overlaps(quad) {
        continue;
      }

      if self.visible.len() >= self.limit as usize {
        return Err(format!(
          "requires at least {} visible instances, limit {}",
          self.visible.len() + 1,
          self.limit
        ));
      }
      let width = edges[2] - edges[0];
      let height = edges[3] - edges[1];
      if width.max(height) > i64::from(MAX_IMAGE_EDGE) {
        return Err(format!(
          "padded image {} by {} exceeds page edge {PAGE_EDGE}",
          width + 2,
          height + 2
        ));
      }
      let color = std::array::from_fn::<_, 4, _>(|channel| {
        paint[channel] * draw.tint[channel]
      });
      let distance = if spread > 0 { 1.0 } else { 0.0 };
      let horizontal = axis(quad, 0, viewport.x, viewport.width, 1.0)?;
      let vertical = axis(quad, 1, viewport.y, viewport.height, -1.0)?;
      self.instances.push([
        horizontal,
        vertical,
        [0.0; 3],
        [0.0, color[3], distance],
        [color[0], color[1], color[2]],
      ]);
      self.visible.push(Visible {
        command,
        source: glyph.source.clone(),
        key,
        size: [width as u32, height as u32],
        clip,
      });
    }
    return Ok(());
  }

  /// Ends the outstanding list and drops retained font handles.
  ///
  /// # Arguments
  /// - `outcome` - Whether the queue accepted, skipped or may have applied writes.
  pub(super) fn finish(&mut self, outcome: Outcome) {
    #[cfg(feature = "profiling-render")]
    let previous = self.atlas.resident_count();
    #[cfg(feature = "profiling-render")]
    let added = if outcome == Outcome::Accepted {
      self.atlas.misses().len()
    } else {
      0
    };
    self.atlas.finish(outcome);
    #[cfg(feature = "profiling-render")]
    if self.list_length != 0 {
      self.work.scratch_bytes += self.atlas.last_scratch_bytes;
      self.work.evictions = previous + added - self.atlas.resident_count();
      std::mem::take(&mut self.work).record();
    }
    self.visible.clear();
    self.instances.clear();
    self.runs.clear();
    self.attempted_writes = 0;
    self.active = false;
    self.list_length = 0;
  }
}

/// Restores requested layout scale to both the bearing and image extent.
///
/// # Arguments
/// - `projection` - Captured transform, including camera zoom for world text.
/// - `glyph` - Fractional baseline position and requested logical em size.
/// - `resolution` - Integer raster or fixed field texels per em.
/// - `edges` - Baseline-relative image edges including any field spread.
///
/// # Returns
/// Top left, top right and bottom left in physical target pixels.
///
/// # Errors
/// Rejects coordinates that exceed layout or camera precision.
fn project(
  projection: &Projection,
  glyph: &Glyph,
  resolution: u32,
  edges: [i64; 4],
) -> Result<[[f64; 2]; 3], String> {
  let units = f64::from(glyph.size) / f64::from(resolution);
  let position = |horizontal: i64, vertical: i64| {
    let local = [
      f64::from(glyph.origin[0]) + horizontal as f64 * units,
      f64::from(glyph.origin[1]) + vertical as f64 * units,
    ];
    return projection.project(local).map_err(|error| error.to_string());
  };
  let [left, top, right, bottom] = edges;
  return Ok([
    position(left, top)?,
    position(right, top)?,
    position(left, bottom)?,
  ]);
}

/// Converts a projected axis to normalized device coordinates exactly once.
///
/// # Arguments
/// - `quad` - Physical target origin and adjacent corners.
/// - `dimension` - Zero for horizontal or one for vertical.
/// - `start` - Physical viewport offset for the axis.
/// - `length` - Positive viewport size along that axis.
/// - `sign` - Positive one for horizontal and negative one for vertical.
///
/// # Returns
/// Origin and two displacement components for the vertex shader.
///
/// # Errors
/// Reports an unrepresentable graphics transform before any uploads.
fn axis(
  quad: [[f64; 2]; 3],
  dimension: usize,
  start: u32,
  length: u32,
  sign: f64,
) -> Result<[f32; 3], String> {
  let scale = 2.0 * sign / f64::from(length);
  let origin = quad[0][dimension];
  let values = [
    (origin - f64::from(start)) * scale - sign,
    (quad[1][dimension] - origin) * scale,
    (quad[2][dimension] - origin) * scale,
  ]
  .map(|value| value as f32);
  if !values.iter().all(|value| value.is_finite()) {
    return Err("text quad exceeds shader precision".into());
  }
  return Ok(values);
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
