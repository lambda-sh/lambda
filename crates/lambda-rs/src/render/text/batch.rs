//! Transfer one prepared list, then draw its ordered runs in their passes.

use super::{
  atlas::{
    Outcome,
    Slot,
  },
  pipeline::{
    Pipelines,
    Target,
  },
  prepare::{
    Instance,
    Preparation,
    Run,
  },
};
use crate::render::{
  bind::BindGroup,
  buffer::Buffer,
  encoder::{
    RenderPassEncoder,
    RenderPassError,
  },
  gpu::Gpu,
  render_pass::RenderPass,
  texture::Texture,
  viewport::Viewport,
};

/// Per-device storage reused across submissions, independent of public handles.
pub(super) struct Resources {
  /// Pages and stable bindings indexed by atlas page number.
  pages: Vec<(Texture, BindGroup)>,
  /// A single replaceable stream shared by all passes in the list.
  instances: Option<Buffer>,
  /// Padded bytes for one dirty rectangle at a time.
  staging: Vec<u8>,
  /// Pipeline cache shared between coverage and distance fields.
  pipelines: Pipelines,
}

impl Resources {
  /// Creates the shader layout before any writes can affect the atlas.
  ///
  /// # Arguments
  /// - `graphics` - Owning device.
  ///
  /// # Returns
  /// An empty set of page and instance bindings.
  ///
  /// # Errors
  /// Reports shader compilation or device capability failures.
  fn new(graphics: &Gpu) -> Result<Self, String> {
    return Ok(Self {
      pages: Vec::new(),
      instances: None,
      staging: Vec::new(),
      pipelines: Pipelines::new(graphics)?,
    });
  }

  /// Writes one contiguous range so every pass reads distinct instances.
  ///
  /// # Arguments
  /// - `graphics` - Device and queue that own the stream.
  /// - `instances` - Nonempty validated list in painter's order.
  /// - `limit` - Maximum instance count validated for this device.
  ///
  /// # Returns
  /// Success after initializing or updating the stream.
  ///
  /// # Errors
  /// Reports a buffer creation or transfer failure.
  fn stream(
    &mut self,
    graphics: &Gpu,
    instances: &[Instance],
    limit: u32,
  ) -> Result<(), String> {
    if instances.len() > limit as usize {
      return Err("Text stream exceeds the configured instance limit.".into());
    }
    let bytes = std::mem::size_of_val(instances) as u64;
    let buffer = match &self.instances {
      Some(buffer) if buffer.raw().size() >= bytes => buffer,
      _ => {
        // A typewriter effect can reveal one more glyph every frame.
        let capacity = instances.len().next_power_of_two().min(limit as usize);
        self.instances.insert(Buffer::vertex_stream::<Instance>(
          graphics,
          "Lambda text instances",
          capacity,
        )?)
      }
    };
    buffer.write_slice(graphics, 0, instances)?;
    return Ok(());
  }

  /// Overwrites the full padded rectangle to remove any previous occupant.
  ///
  /// # Arguments
  /// - `graphics` - Device and queue owning the page.
  /// - `slot` - Validated destination including a one-texel gutter.
  /// - `pixels` - Tightly packed image, excluding the gutter.
  ///
  /// # Returns
  /// Success after queuing one dirty region.
  ///
  /// # Errors
  /// Reports an invalid reservation, inconsistent size or rejected upload.
  fn write(
    &mut self,
    graphics: &Gpu,
    slot: Slot,
    pixels: &[u8],
  ) -> Result<(), String> {
    let (page, _) = self.pages.get(slot.page).ok_or("missing atlas page")?;
    // The reservation is bounded by a single 1024 by 1024 page.
    let [width, height] = slot.size().map(|value| value as usize);
    if width < 3 || height < 3 || pixels.len() != (width - 2) * (height - 2) {
      return Err("image dimensions do not match the padded slot".into());
    }

    self.staging.clear();
    self.staging.resize(width * height, 0);
    let rows = self.staging.chunks_exact_mut(width).skip(1);
    for (row, source) in rows.zip(pixels.chunks_exact(width - 2)) {
      row[1..width - 1].copy_from_slice(source);
    }
    return page.platform_texture().write_text_region(
      graphics.platform(),
      slot.origin(),
      slot.size(),
      &self.staging,
    );
  }

  /// Binds one pipeline and emits one instanced draw per adjacent run.
  ///
  /// # Arguments
  /// - `encoder` - Active color pass with the original viewport.
  /// - `runs` - Ordered runs from exactly one command.
  ///
  /// # Returns
  /// Number of successfully encoded draws, zero for an empty slice.
  ///
  /// # Errors
  /// Reports missing resources or a pass validation failure.
  fn draw(
    &self,
    encoder: &mut RenderPassEncoder<'_>,
    runs: &[Run],
  ) -> Result<usize, RenderPassError> {
    let Some(first) = runs.first() else {
      return Ok(0);
    };
    let pipeline = first
      .pipeline
      .and_then(|index| self.pipelines.get(index))
      .ok_or_else(|| {
      RenderPassError::Validation("missing text pipeline".into())
    })?;
    let buffer = self.instances.as_ref().ok_or_else(|| {
      RenderPassError::Validation("missing text stream".into())
    })?;
    encoder.set_pipeline(pipeline)?;
    encoder.set_vertex_buffer(0, buffer);

    let mut previous_page = None;
    let mut previous_clip = None;
    let mut draws = 0;
    for run in runs {
      if previous_page != Some(run.page) {
        let (_, binding) = self.pages.get(run.page).ok_or_else(|| {
          RenderPassError::Validation(format!("missing text page {}", run.page))
        })?;
        // Page bindings contain no dynamic offsets.
        encoder.set_bind_group(0, binding, &[], 1)?;
        previous_page = Some(run.page);
      }
      if previous_clip != Some(run.clip) {
        let [left, top] = run.clip.start;
        encoder.set_scissor(&Viewport {
          x: left,
          y: top,
          width: run.clip.end[0] - left,
          height: run.clip.end[1] - top,
          min_depth: 0.0,
          max_depth: 1.0,
        });
        previous_clip = Some(run.clip);
      }
      encoder.draw(0..6, run.instances.clone())?;
      draws += 1;
    }
    return Ok(draws);
  }
}

impl Preparation {
  /// Resolves pipelines and uploads a complete validated list before encoding.
  ///
  /// # Arguments
  /// - `graphics` - Device used during limit validation.
  /// - `destination` - Supplies the active pass and formats for each visible
  ///   command in ascending list order.
  ///
  /// # Returns
  /// Success when every visible run is ready to encode.
  ///
  /// # Errors
  /// Reports pipeline, image generation and upload failures. The caller
  /// must still call `complete(false)` to release reservations on failure.
  pub(super) fn upload<'list>(
    &mut self,
    graphics: &Gpu,
    mut destination: impl FnMut(
      usize,
    ) -> Result<(&'list RenderPass, Target), String>,
  ) -> Result<(), String> {
    #[cfg(feature = "profiling-render")]
    {
      self.work.misses = self.atlas.misses().len();
    }
    let Some(first) = self.runs.first() else {
      return Ok(());
    };
    #[cfg(feature = "profiling-render")]
    let setup = crate::profiling::render::phase("render.text.resources");
    let command = first.command;
    #[cfg(all(test, lambda_text_fixtures))]
    if super::recovery::take(super::recovery::Fault::Pipeline) {
      return Err(format!(
        "text command {command} pipeline: injected shader failure"
      ));
    }
    let resources = match &mut self.resources {
      Some(resources) => resources,
      None => {
        self
          .resources
          .insert(Box::new(Resources::new(graphics).map_err(|cause| {
            format!("text command {command} shaders: {cause}")
          })?))
      }
    };
    for group in self
      .runs
      .chunk_by_mut(|left, right| left.command == right.command)
    {
      let Some(run) = group.first() else { continue };
      let (pass, target) = destination(run.command)?;
      let index = resources.pipelines.ensure(graphics, pass, target);
      for run in group {
        run.pipeline = Some(index);
      }
    }

    while resources.pages.len() < self.atlas.page_count() {
      let page = resources.pipelines.page(graphics).map_err(|cause| {
        format!("text command {command} atlas page: {cause}")
      })?;
      resources.pages.push(page);
    }
    #[cfg(feature = "profiling-render")]
    drop(setup);
    for miss in self.atlas.misses() {
      let glyph = self
        .visible
        .get(miss.instance)
        .ok_or("missing text source")?;
      let slot = self.atlas.slot(miss.key).ok_or("missing text slot")?;
      #[cfg(all(test, lambda_text_fixtures))]
      if super::recovery::take(super::recovery::Fault::Raster) {
        return Err(format!(
          "text command {} raster: injected outline failure",
          glyph.command
        ));
      }
      let image = glyph.generate().map_err(|cause| {
        format!("text command {} raster: {cause}", glyph.command)
      })?;
      #[cfg(feature = "profiling-render")]
      {
        self.work.rasterizations += 1;
        if matches!(
          miss.key.generation,
          super::atlas::Generation::Distance { .. }
        ) {
          self.work.fields += 1;
        }
      }
      #[cfg(feature = "profiling-render")]
      let _transfer = crate::profiling::render::phase("render.text.transfer");
      // Include the current rectangle even if the transfer reports an
      // error after queuing it. The queue processes misses in this order.
      self.attempted_writes += 1;
      resources
        .write(graphics, slot, &image.pixels)
        .map_err(|cause| {
          format!("text command {} upload: {cause}", glyph.command)
        })?;
      #[cfg(feature = "profiling-render")]
      {
        self.work.glyph_bytes += resources.staging.len();
      }
      #[cfg(all(test, lambda_text_fixtures))]
      if super::recovery::take(super::recovery::Fault::Upload(
        self.attempted_writes,
      )) {
        return Err(format!(
          "text command {} upload: injected write failure",
          glyph.command
        ));
      }
    }
    #[cfg(feature = "profiling-render")]
    let _transfer = crate::profiling::render::phase("render.text.transfer");
    resources
      .stream(graphics, &self.instances, self.limit)
      .map_err(|cause| format!("text command {command} instances: {cause}"))?;
    #[cfg(feature = "profiling-render")]
    {
      self.work.instance_bytes =
        std::mem::size_of_val(self.instances.as_slice());
    }
    return Ok(());
  }

  /// Encodes the visible portion of one text command at its original position.
  ///
  /// # Arguments
  /// - `encoder` - Active pass for this command.
  /// - `command` - Zero-based list index used during preparation.
  /// - `scissor` - Rectangle to restore after the last visible run.
  ///
  /// # Returns
  /// Actual draw count. An empty batch preserves all graphics bindings.
  ///
  /// # Errors
  /// Reports unavailable resources or an invalid pass configuration.
  pub(in crate::render) fn encode(
    &self,
    encoder: &mut RenderPassEncoder<'_>,
    command: usize,
    scissor: &Viewport,
  ) -> Result<usize, RenderPassError> {
    let start = self.runs.partition_point(|run| run.command < command);
    let remaining = &self.runs[start..];
    let count = remaining.partition_point(|run| run.command == command);
    if count == 0 {
      return Ok(0);
    }

    let resources = self.resources.as_ref().ok_or_else(|| {
      RenderPassError::Validation("missing text resources".into())
    })?;
    let result = resources.draw(encoder, &remaining[..count]);
    encoder.finish_text(scissor);
    return result;
  }

  /// Releases pins and commits new mappings only on queue acceptance.
  ///
  /// # Arguments
  /// - `accepted` - True for an accepted list, including offscreen-only work.
  pub(in crate::render) fn complete(&mut self, accepted: bool) {
    let outcome = if accepted {
      Outcome::Accepted
    } else if self.attempted_writes != 0 {
      Outcome::Uncertain {
        attempted: self.attempted_writes,
      }
    } else {
      Outcome::Unwritten
    };
    #[cfg(feature = "profiling-render")]
    {
      self.work.atlas_bytes = self.resources.as_ref().map_or(0, |resources| {
        resources.pages.len() * super::prepare::PAGE_BYTES as usize
      });
      self.work.scratch_bytes = self.visible.capacity()
        * size_of::<super::prepare::Visible>()
        + self.instances.capacity() * size_of::<Instance>()
        + self.runs.capacity() * size_of::<Run>()
        + self
          .resources
          .as_ref()
          .map_or(0, |resources| resources.staging.capacity());
    }
    self.finish(outcome);
  }
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
