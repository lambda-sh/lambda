//! High-level command encoding for GPU work submission.
//!
//! This module provides `CommandEncoder` for recording GPU commands and
//! `RenderPassEncoder` for recording render pass commands. These types wrap
//! the platform layer and provide validation, high-level type safety, and a
//! clean API for the engine.
//!
//! Command encoders are created per-frame and not reused across frames, which
//! matches wgpu best practices and avoids stale state issues.
//!
//! # Usage
//!
//! The encoder uses a callback-based API for render passes to ensure proper
//! lifetime management (wgpu's `RenderPass` borrows from the encoder):
//!
//! ```ignore
//! let mut encoder = CommandEncoder::new(&render_context, "frame-encoder");
//! encoder.with_render_pass(
//!   &pass,
//!   RenderPassDestinationInfo { size, color_format: None, depth_format: None },
//!   &mut attachments,
//!   depth,
//!   |rp_encoder| {
//!   rp_encoder.set_pipeline(&pipeline)?;
//!   rp_encoder.draw(0..3, 0..1)?;
//!   Ok(())
//! })?;
//! encoder.finish(&render_context);
//! ```

use std::{
  collections::{
    BTreeSet,
    HashSet,
  },
  ops::Range,
};

use lambda_platform::wgpu as platform;
use logging;

use super::{
  bind::BindGroup,
  buffer::{
    Buffer,
    BufferType,
  },
  color_attachments::RenderColorAttachments,
  command::IndexFormat,
  pipeline::RenderPipeline,
  render_pass::RenderPass,
  texture::{
    DepthFormat,
    DepthTexture,
    TextureFormat,
  },
  validation,
  viewport::{
    ScissorRect,
    Viewport,
    ViewportScissorUpdate,
  },
  RenderContext,
};
#[cfg(feature = "profiling-render")]
use crate::profiling::render::{
  Batch,
  CheckedPhase,
  Counts,
};
use crate::util;

// ---------------------------------------------------------------------------
// CommandEncoder
// ---------------------------------------------------------------------------

/// Destination metadata needed for render-target compatibility validation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderPassDestinationInfo {
  /// Physical attachment width and height, independent of sample count.
  pub(crate) size: [u32; 2],
  /// Color output format, absent in depth-only passes.
  pub(crate) color_format: Option<TextureFormat>,
  /// Depth format, absent without a depth attachment.
  pub(crate) depth_format: Option<DepthFormat>,
}

/// High-level command encoder for recording GPU work.
///
/// Created per-frame via `CommandEncoder::new()`. Commands are recorded by
/// beginning render passes (and in the future, compute passes and copy ops).
/// Call `finish()` to submit the recorded work.
///
/// The encoder owns the underlying platform encoder and manages its lifetime.
pub struct CommandEncoder {
  inner: platform::command::CommandEncoder,
  /// Timestamp queries associated with this encoder's commands.
  #[cfg(feature = "profiling-render")]
  batch: Option<Batch>,
  /// Profiler identity linking the encoded work to its source frame.
  #[cfg(feature = "profiling-gpu")]
  submission: Option<crate::profiling::gpu::Submission>,
}

impl CommandEncoder {
  /// Create a new command encoder for recording GPU work.
  ///
  /// The encoder is tied to the current frame and should not be reused across
  /// frames.
  pub fn new(render_context: &RenderContext, label: &str) -> Self {
    let inner = platform::command::CommandEncoder::new(
      render_context.gpu().platform(),
      Some(label),
    );
    #[cfg(feature = "profiling-gpu")]
    let mut inner = inner;
    #[cfg(feature = "profiling-gpu")]
    let submission = crate::profiling::gpu::Submission::begin(
      render_context.gpu().platform(),
      &mut inner,
    );
    return CommandEncoder {
      inner,
      #[cfg(feature = "profiling-gpu")]
      submission,
      #[cfg(feature = "profiling-render")]
      batch: Batch::begin(),
    };
  }

  /// Execute a render pass with the provided configuration.
  ///
  /// This method begins a render pass, executes the provided closure with a
  /// `RenderPassEncoder`, and automatically ends the pass when the closure
  /// returns. This ensures proper resource cleanup and lifetime management.
  ///
  /// # Arguments
  /// * `pass` - The high-level render pass configuration.
  /// * `color_attachments` - Color attachment views for the pass.
  /// * `depth_texture` - Optional depth texture for depth/stencil operations.
  /// * `func` - Closure that records commands to the render pass encoder.
  ///
  /// # Type Parameters
  /// * `'pass` - Lifetime of resources borrowed during the render pass.
  /// * `PassFn` - The closure type that records commands to the pass.
  /// * `Output` - The return type of the closure.
  ///
  /// # Returns
  /// The result of the closure, or any render pass error encountered.
  pub(crate) fn with_render_pass<'pass, PassFn, Output>(
    &'pass mut self,
    pass: &'pass RenderPass,
    destination_info: RenderPassDestinationInfo,
    color_attachments: &'pass mut RenderColorAttachments<'pass>,
    depth_texture: Option<&'pass DepthTexture>,
    func: PassFn,
  ) -> Result<Output, RenderPassError>
  where
    PassFn:
      FnOnce(&mut RenderPassEncoder<'_>) -> Result<Output, RenderPassError>,
  {
    #[cfg(feature = "profiling-render-detail")]
    let _pass = crate::profiling::render::pass(pass);
    #[cfg(feature = "profiling-gpu")]
    if let Some(submission) = &mut self.submission {
      submission.pass(pass.profiling_label());
    }
    let mut pass_encoder = RenderPassEncoder::new(
      &mut self.inner,
      pass,
      destination_info,
      color_attachments,
      depth_texture,
    );

    #[cfg(feature = "profiling-render")]
    {
      pass_encoder.counts = self.batch.as_mut().map(|batch| &mut batch.counts);
    }
    return func(&mut pass_encoder);
  }

  /// Finish recording and submit the command buffer to the GPU.
  ///
  /// # Arguments
  /// - `render_context` - Context owning the submission queue.
  ///
  /// # Returns
  /// No value. Explicitly requested backend diagnostics are logged.
  pub fn finish(self, render_context: &RenderContext) {
    if let Err(error) = self.prepare().submit(render_context) {
      logging::error!("Render submission failed: {:?}", error);
    }
  }

  /// Resolve device timestamps and finish encoding before timing submission.
  ///
  /// # Returns
  /// Finished commands and the optional measurements retained until queue
  /// submission.
  pub(super) fn prepare(self) -> Prepared {
    #[cfg(feature = "profiling-gpu")]
    let mut encoder = self.inner;
    #[cfg(feature = "profiling-gpu")]
    let readback = encoder.resolve_pass_timestamps();
    #[cfg(not(feature = "profiling-gpu"))]
    let encoder = self.inner;
    return Prepared {
      buffer: encoder.finish(),
      #[cfg(feature = "profiling-render")]
      batch: self.batch,
      #[cfg(feature = "profiling-gpu")]
      submission: self.submission,
      #[cfg(feature = "profiling-gpu")]
      readback,
    };
  }
}

/// Recorded commands awaiting one queue handoff. A failed encoding or
/// submission drops the batch without crediting its draws as submitted.
pub(super) struct Prepared {
  /// Finished commands awaiting submission to the device.
  buffer: platform::command::CommandBuffer,
  /// Query storage held until this command buffer is submitted or dropped.
  #[cfg(feature = "profiling-render")]
  batch: Option<Batch>,
  /// Session and frame identity retained through submission.
  #[cfg(feature = "profiling-gpu")]
  submission: Option<crate::profiling::gpu::Submission>,
  /// Staging data for asynchronous timestamp collection after submission.
  #[cfg(feature = "profiling-gpu")]
  readback: Option<platform::timestamps::Readback>,
}

impl Prepared {
  /// Publish host and device observations only after a normal handoff.
  ///
  /// # Arguments
  /// - `context` - Render context owning the queue that receives the command
  ///   buffer.
  ///
  /// # Returns
  /// Success after submission and the handoff of enabled measurements.
  ///
  /// # Errors
  /// Reports a backend error detected by the submission checks.
  pub(super) fn submit(
    self,
    context: &RenderContext,
  ) -> Result<(), super::RenderError> {
    let device = context.gpu().platform();
    #[cfg(feature = "profiling-render")]
    let phase = CheckedPhase::begin("render.submit", device);
    #[cfg(all(test, lambda_text_fixtures, feature = "text-rendering"))]
    let rejected =
      super::text::recovery::take(super::text::recovery::Fault::Submission);
    #[cfg(not(all(test, lambda_text_fixtures, feature = "text-rendering")))]
    let rejected = false;
    let accepted = !rejected && device.submit(std::iter::once(self.buffer));
    #[cfg(feature = "profiling-render")]
    phase.finish()?;
    if !accepted {
      return Err(super::RenderError::Configuration(
        "The graphics queue rejected the command buffers".into(),
      ));
    }

    #[cfg(feature = "profiling-render")]
    {
      if let Some(mut batch) = self.batch {
        batch.submitted = true;
      }
    }
    #[cfg(any(feature = "profiling-runtime", feature = "profiling-gpu"))]
    crate::profiling::RuntimeFrame::submitted();
    #[cfg(feature = "profiling-gpu")]
    if let Some(submission) = self.submission {
      submission.submit(self.readback);
    }
    return Ok(());
  }
}

impl std::fmt::Debug for CommandEncoder {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    return f.debug_struct("CommandEncoder").finish_non_exhaustive();
  }
}

// ---------------------------------------------------------------------------
// RenderPassEncoder
// ---------------------------------------------------------------------------

#[cfg(test)]
thread_local! {
  /// Ordered platform setter arguments on this test thread.
  pub(super) static SETTERS: std::cell::RefCell<Vec<(Option<Viewport>, Option<ScissorRect>)>> =
    const { std::cell::RefCell::new(Vec::new()) };
}

/// High-level render pass encoder for recording render commands.
///
/// Created by `CommandEncoder::with_render_pass()`. Records draw commands,
/// pipeline bindings, and resource bindings within the closure scope.
///
/// The encoder borrows the command encoder for the duration of the pass and
/// performs validation on all operations.
///
/// When instancing validation is enabled, the encoder caches which per-instance
/// vertex buffer slots are still missing for the active pipeline. This keeps
/// repeated `draw*` validation constant-time even when a pass issues many
/// draws.
///
/// # Type Parameters
/// * `'pass` - The lifetime of the render pass, tied to the borrowed encoder
///   and attachments.
pub struct RenderPassEncoder<'pass> {
  /// Platform render pass for issuing GPU commands.
  pass: platform::render_pass::RenderPass<'pass>,
  /// Borrow the parent encoder's draw totals for the duration of this pass.
  #[cfg(feature = "profiling-render")]
  counts: Option<&'pass mut Counts>,
  /// Whether the pass uses color attachments.
  uses_color: bool,
  /// Whether the pass has a depth attachment.
  has_depth_attachment: bool,
  /// Whether the pass has stencil operations.
  has_stencil: bool,
  /// Sample count for MSAA validation.
  sample_count: u32,
  /// Physical bounds for every rectangle update in this pass.
  size: [u32; 2],
  /// Destination color format when the pass has color output.
  destination_color_format: Option<TextureFormat>,
  /// Destination depth format when a depth attachment is present.
  destination_depth_format: Option<DepthFormat>,

  // Validation state (compiled out in release without features)
  #[cfg(any(
    debug_assertions,
    feature = "render-validation-encoder",
    feature = "render-validation-instancing"
  ))]
  current_pipeline: Option<CurrentPipeline>,
  #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
  bound_index_buffer: Option<BoundIndexBuffer>,
  #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
  bound_vertex_slots: HashSet<u32>,
  #[cfg(any(
    debug_assertions,
    feature = "render-validation-depth",
    feature = "render-validation-stencil"
  ))]
  warned_no_stencil_for_pipeline: HashSet<usize>,
  #[cfg(any(
    debug_assertions,
    feature = "render-validation-depth",
    feature = "render-validation-stencil"
  ))]
  warned_no_depth_for_pipeline: HashSet<usize>,
}

/// Tracks the currently bound pipeline for validation.
#[cfg(any(
  debug_assertions,
  feature = "render-validation-encoder",
  feature = "render-validation-instancing"
))]
struct CurrentPipeline {
  label: String,
  #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
  missing_instance_slots: BTreeSet<u32>,
}

/// Tracks the currently bound index buffer for validation.
#[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
struct BoundIndexBuffer {
  max_indices: u32,
}

impl<'pass> RenderPassEncoder<'pass> {
  /// Create a new render pass encoder (internal).
  fn new(
    encoder: &'pass mut platform::command::CommandEncoder,
    pass: &'pass RenderPass,
    destination_info: RenderPassDestinationInfo,
    color_attachments: &'pass mut RenderColorAttachments<'pass>,
    depth_texture: Option<&'pass DepthTexture>,
  ) -> Self {
    // Build the platform render pass
    let mut rp_builder = platform::render_pass::RenderPassBuilder::new();

    // Map color operations from the high-level RenderPass
    let (color_load_op, color_store_op) = pass.color_operations().to_platform();
    rp_builder = rp_builder
      .with_color_load_op(color_load_op)
      .with_store_op(color_store_op);

    // Map depth and stencil operations from the high-level RenderPass
    let platform_depth_ops =
      pass.depth_operations().map(|dop| dop.to_platform());
    let platform_stencil_ops =
      pass.stencil_operations().map(|sop| sop.to_platform());

    let depth_view = depth_texture.map(|dt| dt.platform_view_ref());
    let has_depth_attachment = depth_texture.is_some();
    let has_stencil = pass.stencil_operations().is_some();

    let platform_pass = rp_builder.build(
      encoder,
      color_attachments.as_platform_attachments_mut(),
      depth_view,
      platform_depth_ops,
      platform_stencil_ops,
      pass.label(),
    );

    return RenderPassEncoder {
      pass: platform_pass,
      #[cfg(feature = "profiling-render")]
      counts: None,
      uses_color: pass.uses_color(),
      has_depth_attachment,
      has_stencil,
      sample_count: pass.sample_count(),
      size: destination_info.size,
      destination_color_format: destination_info.color_format,
      destination_depth_format: destination_info.depth_format,
      #[cfg(any(
        debug_assertions,
        feature = "render-validation-encoder",
        feature = "render-validation-instancing"
      ))]
      current_pipeline: None,
      #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
      bound_index_buffer: None,
      #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
      bound_vertex_slots: HashSet::new(),
      #[cfg(any(
        debug_assertions,
        feature = "render-validation-depth",
        feature = "render-validation-stencil"
      ))]
      warned_no_stencil_for_pipeline: HashSet::new(),
      #[cfg(any(
        debug_assertions,
        feature = "render-validation-depth",
        feature = "render-validation-stencil"
      ))]
      warned_no_depth_for_pipeline: HashSet::new(),
    };
  }

  /// Set the active render pipeline.
  ///
  /// Returns an error if the pipeline is incompatible with the current pass
  /// configuration (e.g., color target mismatch).
  ///
  /// When instancing validation is enabled, this also computes the currently
  /// missing per-instance vertex buffer slots once so subsequent draw
  /// validation can reuse cached state.
  pub fn set_pipeline(
    &mut self,
    pipeline: &RenderPipeline,
  ) -> Result<(), RenderPassError> {
    #[cfg(feature = "profiling-render-detail")]
    let _command =
      crate::profiling::render::operation("render.command.set_pipeline");
    // Validation
    #[cfg(any(
      debug_assertions,
      feature = "render-validation-pass-compat",
      feature = "render-validation-encoder"
    ))]
    {
      let label = pipeline.pipeline().label().unwrap_or("unnamed");

      if !self.uses_color && pipeline.has_color_targets() {
        return Err(RenderPassError::PipelineIncompatible(format!(
          "Render pipeline '{}' declares color targets but the current pass \
           has no color attachments",
          label
        )));
      }
      if self.uses_color && !pipeline.has_color_targets() {
        return Err(RenderPassError::PipelineIncompatible(format!(
          "Render pipeline '{}' has no color targets but the current pass \
           declares color attachments",
          label
        )));
      }
      if !self.has_depth_attachment && pipeline.expects_depth_stencil() {
        return Err(RenderPassError::PipelineIncompatible(format!(
          "Render pipeline '{}' expects a depth/stencil attachment but the \
           current pass has none",
          label
        )));
      }
    }

    #[cfg(any(debug_assertions, feature = "render-validation-render-targets",))]
    {
      let label = pipeline.pipeline().label().unwrap_or("unnamed");

      if pipeline.sample_count() != self.sample_count {
        return Err(RenderPassError::PipelineIncompatible(format!(
          "Render pipeline '{}' has sample_count={} but pass sample_count={}",
          label,
          pipeline.sample_count(),
          self.sample_count
        )));
      }

      if self.uses_color {
        if let Some(dest_format) = self.destination_color_format {
          if pipeline.color_target_format() != Some(dest_format) {
            return Err(RenderPassError::PipelineIncompatible(format!(
              "Render pipeline '{}' color format {:?} does not match destination color format {:?}",
              label,
              pipeline.color_target_format(),
              dest_format
            )));
          }
        }
      }

      if self.has_depth_attachment && pipeline.expects_depth_stencil() {
        if let Some(dest_depth_format) = self.destination_depth_format {
          if pipeline.depth_format() != Some(dest_depth_format) {
            return Err(RenderPassError::PipelineIncompatible(format!(
              "Render pipeline '{}' depth format {:?} does not match destination depth format {:?}",
              label,
              pipeline.depth_format(),
              dest_depth_format
            )));
          }
        }
      }
    }

    // Track current pipeline for draw validation
    #[cfg(any(
      debug_assertions,
      feature = "render-validation-encoder",
      feature = "render-validation-instancing"
    ))]
    {
      let label = pipeline.pipeline().label().unwrap_or("unnamed").to_string();
      self.current_pipeline = Some(CurrentPipeline {
        label,
        #[cfg(any(
          debug_assertions,
          feature = "render-validation-instancing"
        ))]
        missing_instance_slots: pipeline
          .per_instance_slots()
          .iter()
          .enumerate()
          .filter_map(|(slot, is_instance)| {
            if !is_instance || self.bound_vertex_slots.contains(&(slot as u32))
            {
              return None;
            }
            Some(slot as u32)
          })
          .collect(),
      });
    }

    // Advisory warnings
    #[cfg(any(
      debug_assertions,
      feature = "render-validation-depth",
      feature = "render-validation-stencil"
    ))]
    {
      let label = pipeline.pipeline().label().unwrap_or("unnamed");
      let pipeline_id = pipeline as *const _ as usize;

      if self.has_stencil
        && !pipeline.uses_stencil()
        && self.warned_no_stencil_for_pipeline.insert(pipeline_id)
      {
        let key = format!("stencil:no_test:{}", label);
        let msg = format!(
          "Pass provides stencil ops but pipeline '{}' has no stencil test; \
           stencil will not affect rendering",
          label
        );
        util::warn_once(&key, &msg);
      }

      if !self.has_stencil && pipeline.uses_stencil() {
        let key = format!("stencil:pass_no_operations:{}", label);
        let msg = format!(
          "Pipeline '{}' enables stencil but pass has no stencil ops \
           configured; stencil reference/tests may be ineffective",
          label
        );
        util::warn_once(&key, &msg);
      }

      if self.has_depth_attachment
        && !pipeline.expects_depth_stencil()
        && self.warned_no_depth_for_pipeline.insert(pipeline_id)
      {
        let key = format!("depth:no_test:{}", label);
        let msg = format!(
          "Pass has depth attachment but pipeline '{}' does not enable depth \
           testing; depth values will not be tested/written",
          label
        );
        util::warn_once(&key, &msg);
      }
    }

    self.pass.set_pipeline(pipeline.pipeline());
    return Ok(());
  }

  /// Validates and applies changes to the viewport, scissor, or both.
  ///
  /// Render detail profiling records one event for the entire update.
  ///
  /// # Arguments
  /// - `update` - Requested state change in destination pixels.
  ///
  /// # Returns
  /// The replacement scissor, or `None` if the clip is unchanged.
  ///
  /// # Errors
  /// Rejects invalid bounds or depth before issuing any setter.
  pub(super) fn apply_viewport_scissor_update(
    &mut self,
    update: ViewportScissorUpdate<'_>,
  ) -> Result<Option<ScissorRect>, RenderPassError> {
    #[cfg(feature = "profiling-render-detail")]
    let _command = crate::profiling::render::operation(match update {
      ViewportScissorUpdate::Both(_) => {
        "render.command.set_viewport_and_scissor"
      }
      ViewportScissorUpdate::Scissor(_) => "render.command.set_scissor",
      _ => "render.command.set_viewport",
    });
    let (mapping, clip) = update.checked(self.size)?;

    if let Some(viewport) = mapping {
      let (x, y, width, height, min_depth, max_depth) = viewport.viewport_f32();
      self
        .pass
        .set_viewport(x, y, width, height, min_depth, max_depth);
      #[cfg(test)]
      SETTERS.with_borrow_mut(|log| log.push((Some(viewport.clone()), None)));
    }
    if let Some(rect) = clip {
      self.apply_clip(rect);
    }
    return Ok(clip);
  }

  /// Applies a checked scissor or a nonempty intersection prepared for text.
  ///
  /// # Arguments
  /// - `rect` - Absolute pixel bounds already checked against this pass.
  pub(super) fn apply_clip(&mut self, rect: ScissorRect) {
    self
      .pass
      .set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
    #[cfg(test)]
    SETTERS.with_borrow_mut(|log| log.push((None, Some(rect))));
  }

  /// Maps subsequent draws without changing the clip.
  ///
  /// # Arguments
  /// - `viewport` - Nonempty bounds in destination pixels.
  ///
  /// # Returns
  /// Success after applying the change to this pass.
  ///
  /// # Errors
  /// Rejects invalid bounds or depth without changing state.
  pub fn set_viewport(
    &mut self,
    viewport: &Viewport,
  ) -> Result<(), RenderPassError> {
    return self
      .apply_viewport_scissor_update(ViewportScissorUpdate::Viewport(viewport))
      .map(drop);
  }

  /// Replaces the clip without changing the pixel or depth mapping.
  ///
  /// # Arguments
  /// - `rect` - Nonempty bounds in destination pixels.
  ///
  /// # Returns
  /// Success after applying the change to this pass.
  ///
  /// # Errors
  /// Rejects invalid bounds without changing state.
  pub fn set_scissor(
    &mut self,
    rect: &ScissorRect,
  ) -> Result<(), RenderPassError> {
    return self
      .apply_viewport_scissor_update(ViewportScissorUpdate::Scissor(*rect))
      .map(drop);
  }

  /// Sets the mapping and resets the clip to its pixel bounds.
  ///
  /// # Arguments
  /// - `viewport` - Nonempty bounds in destination pixels.
  ///
  /// # Returns
  /// Success after applying the change to this pass.
  ///
  /// # Errors
  /// Rejects invalid bounds or depth without changing state.
  pub fn set_viewport_and_scissor(
    &mut self,
    viewport: &Viewport,
  ) -> Result<(), RenderPassError> {
    return self
      .apply_viewport_scissor_update(ViewportScissorUpdate::Both(viewport))
      .map(drop);
  }

  /// Restores the caller's scissor and forgets bindings replaced by text.
  ///
  /// The text pipeline never changes the viewport or stencil reference.
  /// Its empty immediate layout makes the next layout start from zero.
  ///
  /// # Arguments
  /// - `scissor` - Active target rectangle before the first text run.
  #[cfg(feature = "text-rendering")]
  pub(super) fn finish_text(&mut self, scissor: ScissorRect) {
    self.apply_clip(scissor);
    #[cfg(any(
      debug_assertions,
      feature = "render-validation-encoder",
      feature = "render-validation-instancing"
    ))]
    {
      self.current_pipeline = None;
    }
    #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
    self.bound_vertex_slots.clear();
    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      self.bound_index_buffer = None;
    }
  }

  /// Set the stencil reference value.
  pub fn set_stencil_reference(&mut self, reference: u32) {
    #[cfg(feature = "profiling-render-detail")]
    let _command = crate::profiling::render::operation(
      "render.command.set_stencil_reference",
    );
    self.pass.set_stencil_reference(reference);
  }

  /// Bind a bind group with optional dynamic offsets.
  pub fn set_bind_group(
    &mut self,
    set: u32,
    group: &BindGroup,
    dynamic_offsets: &[u32],
    min_uniform_buffer_offset_alignment: u32,
  ) -> Result<(), RenderPassError> {
    #[cfg(feature = "profiling-render-detail")]
    let _command =
      crate::profiling::render::operation("render.command.set_bind_group");
    validation::validate_dynamic_offsets(
      group.dynamic_binding_count(),
      dynamic_offsets,
      min_uniform_buffer_offset_alignment,
      set,
    )
    .map_err(RenderPassError::Validation)?;

    self
      .pass
      .set_bind_group(set, group.platform_group(), dynamic_offsets);
    return Ok(());
  }

  /// Bind a vertex buffer to a slot.
  ///
  /// When instancing validation is enabled, this updates the cached set of
  /// missing per-instance slots for the active pipeline.
  pub fn set_vertex_buffer(&mut self, slot: u32, buffer: &Buffer) {
    #[cfg(feature = "profiling-render-detail")]
    let _command =
      crate::profiling::render::operation("render.command.set_vertex_buffer");
    #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
    {
      self.bound_vertex_slots.insert(slot);
      if let Some(current_pipeline) = self.current_pipeline.as_mut() {
        current_pipeline.missing_instance_slots.remove(&slot);
      }
    }

    self.pass.set_vertex_buffer(slot, buffer.raw());
  }

  /// Bind an index buffer with the specified format.
  pub fn set_index_buffer(
    &mut self,
    buffer: &Buffer,
    format: IndexFormat,
  ) -> Result<(), RenderPassError> {
    #[cfg(feature = "profiling-render-detail")]
    let _command =
      crate::profiling::render::operation("render.command.set_index_buffer");
    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      if buffer.buffer_type() != BufferType::Index {
        return Err(RenderPassError::Validation(format!(
          "Binding buffer as index but logical type is {:?}; expected \
           BufferType::Index",
          buffer.buffer_type()
        )));
      }

      let element_size = match format {
        IndexFormat::Uint16 => 2u64,
        IndexFormat::Uint32 => 4u64,
      };
      let stride = buffer.stride();
      if stride != element_size {
        return Err(RenderPassError::Validation(format!(
          "Index buffer has element stride {} bytes but format {:?} requires \
           {} bytes",
          stride, format, element_size
        )));
      }

      let buffer_size = buffer.raw().size();
      if !buffer_size.is_multiple_of(element_size) {
        return Err(RenderPassError::Validation(format!(
          "Index buffer size {} bytes is not a multiple of element size {} \
           for format {:?}",
          buffer_size, element_size, format
        )));
      }

      let max_indices =
        (buffer_size / element_size).min(u32::MAX as u64) as u32;
      self.bound_index_buffer = Some(BoundIndexBuffer { max_indices });
    }

    self
      .pass
      .set_index_buffer(buffer.raw(), format.to_platform());
    return Ok(());
  }

  /// Issue a non-indexed draw call.
  pub fn draw(
    &mut self,
    vertices: Range<u32>,
    instances: Range<u32>,
  ) -> Result<(), RenderPassError> {
    #[cfg(feature = "profiling-render-detail")]
    let _command = crate::profiling::render::operation("render.command.draw");
    #[cfg(feature = "profiling-render")]
    if let Some(counts) = &mut self.counts {
      counts.attempt();
    }
    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      if self.current_pipeline.is_none() {
        return Err(RenderPassError::NoPipeline(
          "Draw command encountered before any pipeline was set".to_string(),
        ));
      }
    }

    #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
    {
      if let Some(ref pipeline) = self.current_pipeline {
        if let Some(slot) = pipeline.missing_instance_slots.iter().next() {
          return Err(RenderPassError::Validation(
            validation::missing_instance_binding_message(
              &pipeline.label,
              *slot,
            ),
          ));
        }
        validation::validate_instance_range("Draw", &instances)
          .map_err(RenderPassError::Validation)?;
      }

      if instances.start == instances.end {
        logging::debug!(
          "Skipping Draw with empty instance range {}..{}",
          instances.start,
          instances.end
        );
        #[cfg(feature = "profiling-render")]
        if let Some(counts) = &mut self.counts {
          counts.accepted(&vertices, &instances);
        }
        return Ok(());
      }
    }

    #[cfg(feature = "profiling-render")]
    if let Some(counts) = &mut self.counts {
      counts.accepted(&vertices, &instances);
    }
    self.pass.draw(vertices, instances);
    return Ok(());
  }

  /// Issue an indexed draw call.
  pub fn draw_indexed(
    &mut self,
    indices: Range<u32>,
    base_vertex: i32,
    instances: Range<u32>,
  ) -> Result<(), RenderPassError> {
    #[cfg(feature = "profiling-render-detail")]
    let _command =
      crate::profiling::render::operation("render.command.draw_indexed");
    #[cfg(feature = "profiling-render")]
    if let Some(counts) = &mut self.counts {
      counts.attempt();
    }
    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      if self.current_pipeline.is_none() {
        return Err(RenderPassError::NoPipeline(
          "DrawIndexed command encountered before any pipeline was set"
            .to_string(),
        ));
      }

      match &self.bound_index_buffer {
        None => {
          return Err(RenderPassError::NoIndexBuffer(
            "DrawIndexed command encountered without a bound index buffer"
              .to_string(),
          ));
        }
        Some(bound) => {
          if indices.start > indices.end {
            return Err(RenderPassError::Validation(format!(
              "DrawIndexed index range start {} is greater than end {}",
              indices.start, indices.end
            )));
          }
          if indices.end > bound.max_indices {
            return Err(RenderPassError::Validation(format!(
              "DrawIndexed index range {}..{} exceeds index buffer capacity {}",
              indices.start, indices.end, bound.max_indices
            )));
          }
        }
      }
    }

    #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
    {
      if let Some(ref pipeline) = self.current_pipeline {
        if let Some(slot) = pipeline.missing_instance_slots.iter().next() {
          return Err(RenderPassError::Validation(
            validation::missing_instance_binding_message(
              &pipeline.label,
              *slot,
            ),
          ));
        }
        validation::validate_instance_range("DrawIndexed", &instances)
          .map_err(RenderPassError::Validation)?;
      }

      if instances.start == instances.end {
        logging::debug!(
          "Skipping DrawIndexed with empty instance range {}..{}",
          instances.start,
          instances.end
        );
        #[cfg(feature = "profiling-render")]
        if let Some(counts) = &mut self.counts {
          counts.accepted(&indices, &instances);
        }
        return Ok(());
      }
    }

    #[cfg(feature = "profiling-render")]
    if let Some(counts) = &mut self.counts {
      counts.accepted(&indices, &instances);
    }
    self.pass.draw_indexed(indices, base_vertex, instances);
    return Ok(());
  }

  /// Set immediate data for subsequent draw calls.
  ///
  /// The `offset` and `data` length MUST be multiples of 4 bytes
  /// (IMMEDIATE_DATA_ALIGNMENT). The data bytes are passed directly to the
  /// GPU for use by shaders that declare `push_constant` uniform blocks
  /// (the GLSL syntax remains unchanged).
  pub fn set_immediates(&mut self, offset: u32, data: &[u8]) {
    #[cfg(feature = "profiling-render-detail")]
    let _command =
      crate::profiling::render::operation("render.upload.immediates");
    self.pass.set_immediates(offset, data);
  }
}

impl std::fmt::Debug for RenderPassEncoder<'_> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    return f
      .debug_struct("RenderPassEncoder")
      .field("uses_color", &self.uses_color)
      .field("has_depth_attachment", &self.has_depth_attachment)
      .field("has_stencil", &self.has_stencil)
      .field("sample_count", &self.sample_count)
      .finish_non_exhaustive();
  }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors that can occur during render pass encoding.
#[derive(Debug, Clone)]
pub enum RenderPassError {
  /// Pipeline is incompatible with the current pass configuration.
  PipelineIncompatible(String),
  /// No pipeline has been set before a draw call.
  NoPipeline(String),
  /// No index buffer has been bound before an indexed draw call.
  NoIndexBuffer(String),
  /// Validation error (offsets, ranges, types, etc.).
  Validation(String),
}

impl std::fmt::Display for RenderPassError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    return match self {
      RenderPassError::PipelineIncompatible(s) => write!(f, "{}", s),
      RenderPassError::NoPipeline(s) => write!(f, "{}", s),
      RenderPassError::NoIndexBuffer(s) => write!(f, "{}", s),
      RenderPassError::Validation(s) => write!(f, "{}", s),
    };
  }
}

impl std::error::Error for RenderPassError {}

#[cfg(test)]
pub(crate) fn new_render_pass_encoder_for_tests<'pass>(
  encoder: &'pass mut platform::command::CommandEncoder,
  pass: &'pass RenderPass,
  destination_info: RenderPassDestinationInfo,
  color_attachments: &'pass mut RenderColorAttachments<'pass>,
  depth_texture: Option<&'pass DepthTexture>,
) -> RenderPassEncoder<'pass> {
  return RenderPassEncoder::new(
    encoder,
    pass,
    destination_info,
    color_attachments,
    depth_texture,
  );
}

#[cfg(all(test, feature = "profiling-gpu-detail"))]
mod draw_tests;

#[cfg(test)]
mod tests {
  use super::*;
  use crate::render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayoutBuilder,
      BindingVisibility,
    },
    buffer::{
      BufferBuilder,
      BufferType,
      Properties,
      Usage,
    },
    pipeline::RenderPipelineBuilder,
    render_pass::RenderPassBuilder,
    shader::{
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    texture::{
      DepthFormat,
      DepthTextureBuilder,
      TextureBuilder,
      TextureFormat,
    },
    vertex::{
      ColorFormat,
      VertexAttribute,
      VertexElement,
    },
    viewport::{
      Viewport,
      ViewportBuilder,
      CHECKS,
    },
  };

  /// Compile the triangle shader pair used by encoder tests.
  ///
  /// # Returns
  /// The vertex shader followed by the fragment shader.
  ///
  /// # Panics
  /// If a required test shader cannot be loaded or compiled.
  pub(super) fn compile_triangle_shaders(
  ) -> (crate::render::shader::Shader, crate::render::shader::Shader) {
    let vert_path = format!(
      "{}/assets/shaders/triangle.vert",
      env!("CARGO_MANIFEST_DIR")
    );
    let frag_path = format!(
      "{}/assets/shaders/triangle.frag",
      env!("CARGO_MANIFEST_DIR")
    );

    let mut builder = ShaderBuilder::new();
    let vs = builder.build(VirtualShader::File {
      path: vert_path,
      kind: ShaderKind::Vertex,
      name: "triangle-vert".to_string(),
      entry_point: "main".to_string(),
    });
    let fs = builder.build(VirtualShader::File {
      path: frag_path,
      kind: ShaderKind::Fragment,
      name: "triangle-frag".to_string(),
      entry_point: "main".to_string(),
    });
    return (vs, fs);
  }

  /// Build a minimal pipeline that declares one per-instance vertex buffer.
  ///
  /// This helper exists for encoder tests that need instancing validation
  /// without depending on additional render state. The returned pipeline uses
  /// the shared triangle shaders and declares slot `0` as a per-instance
  /// buffer so tests can exercise cached instance-slot tracking.
  ///
  /// # Arguments
  /// - `gpu`: The test GPU used to allocate the instance buffer and create the
  ///   pipeline.
  /// - `pass`: The render pass the pipeline must be compatible with.
  ///
  /// # Returns
  /// Returns a `RenderPipeline` configured with one per-instance vertex buffer
  /// bound at slot `0`.
  fn build_instanced_test_pipeline(
    gpu: &crate::render::gpu::Gpu,
    pass: &RenderPass,
  ) -> RenderPipeline {
    let (vs, fs) = compile_triangle_shaders();
    let instance_buffer = BufferBuilder::new()
      .with_label("encoder-test-instance-layout")
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Vertex)
      .build(gpu, vec![[0.0f32; 3]])
      .expect("build instance layout buffer");
    let instance_attributes = vec![VertexAttribute {
      location: 0,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 0,
      },
    }];

    return RenderPipelineBuilder::new()
      .with_label("instanced-pipeline")
      .with_instance_buffer(instance_buffer, instance_attributes)
      .build(
        gpu,
        TextureFormat::Rgba8Unorm,
        DepthFormat::Depth24Plus,
        pass,
        &vs,
        Some(&fs),
      );
  }

  /// Ensures the `Display` implementation for `RenderPassError` forwards the
  /// underlying message without modification.
  #[test]
  fn render_pass_error_display_is_passthrough() {
    let err = RenderPassError::NoPipeline("oops".to_string());
    assert_eq!(err.to_string(), "oops");
  }

  /// Only validation builds can reject an unbound draw before it reaches
  /// the device. Every build must accept a draw after binding the pipeline.
  #[test]
  fn render_pass_encoder_draw_requires_pipeline_when_validation_enabled() {
    let Some(gpu) = crate::render::gpu::create_test_gpu("lambda-encoder-test")
    else {
      return;
    };

    let resolve = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
      .with_size(4, 4)
      .for_render_target()
      .build(&gpu)
      .expect("build resolve texture");

    let pass = RenderPassBuilder::new()
      .with_label("no-pipeline-pass")
      .build(&gpu, TextureFormat::Rgba8Unorm, DepthFormat::Depth24Plus);

    let mut encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-no-pipeline-encoder"),
    );

    let mut attachments = RenderColorAttachments::for_offscreen_pass(
      pass.uses_color(),
      pass.sample_count(),
      None,
      resolve.view_ref(),
    );

    let mut rp = RenderPassEncoder::new(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [4, 4],
        color_format: Some(TextureFormat::Rgba8Unorm),
        depth_format: None,
      },
      &mut attachments,
      None,
    );

    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      let error = rp.draw(0..3, 0..1).expect_err("draw requires a pipeline");
      assert!(matches!(error, RenderPassError::NoPipeline(_)));
    }

    let (vertex, fragment) = compile_triangle_shaders();
    let pipeline = RenderPipelineBuilder::new().build(
      &gpu,
      TextureFormat::Rgba8Unorm,
      DepthFormat::Depth24Plus,
      &pass,
      &vertex,
      Some(&fragment),
    );
    rp.set_pipeline(&pipeline).expect("set pipeline");
    rp.draw(0..3, 0..1).expect("draw with pipeline");
    drop(rp);
    gpu.submit(std::iter::once(encoder.finish()));
  }

  /// In debug builds, checks the engine's pipeline/pass compatibility checks
  /// fire before provoking underlying wgpu validation errors.
  #[test]
  fn render_pass_encoder_validates_pipeline_compatibility_in_debug() {
    if !cfg!(debug_assertions) {
      // The explicit pass/pipeline compatibility checks are debug- or
      // feature-gated; don't attempt to provoke wgpu validation in release.
      return;
    }

    let Some(gpu) = crate::render::gpu::create_test_gpu("lambda-encoder-test")
    else {
      return;
    };

    let (vs, fs) = compile_triangle_shaders();

    let pass = RenderPassBuilder::new()
      .with_label("depth-only-pass")
      .without_color()
      .with_depth()
      .build(&gpu, TextureFormat::Rgba8Unorm, DepthFormat::Depth24Plus);

    let pipeline = RenderPipelineBuilder::new()
      .with_label("color-pipeline")
      .build(
        &gpu,
        TextureFormat::Rgba8Unorm,
        DepthFormat::Depth24Plus,
        &pass,
        &vs,
        Some(&fs),
      );

    let mut encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-pass-compat-encoder"),
    );

    let mut attachments = RenderColorAttachments::new();
    let depth_texture = DepthTextureBuilder::new()
      .with_label("lambda-pass-compat-depth")
      .with_size(1, 1)
      .with_format(DepthFormat::Depth24Plus)
      .build(&gpu);

    let mut rp = RenderPassEncoder::new(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [1, 1],
        color_format: None,
        depth_format: Some(DepthFormat::Depth24Plus),
      },
      &mut attachments,
      Some(&depth_texture),
    );

    let err = rp
      .set_pipeline(&pipeline)
      .expect_err("pipeline with color targets must be incompatible");
    assert!(matches!(err, RenderPassError::PipelineIncompatible(_)));

    drop(rp);
    let _ = encoder.finish();
  }

  /// Exercises the common command encoding path (viewport/scissor/pipeline),
  /// plus validation branches for bind group dynamic offsets and index buffers.
  #[test]
  fn render_pass_encoder_encodes_commands_and_validates_index_buffers() {
    exercise_triangle(|_| {});
  }

  /// Measures each update independently and varies only the draw count.
  ///
  /// # Panics
  /// Fails on a broken control, allocation, extra check or rejected draw.
  #[test]
  fn viewport_validation_cost() {
    use std::hint::black_box;

    use crate::allocation_audit::OPERATIONS;

    OPERATIONS.set(Some(0));
    let control = black_box(Box::new(black_box(1)));
    assert_eq!(OPERATIONS.replace(None), Some(1));
    drop(control);

    exercise_triangle(|pass| {
      let view = ViewportBuilder::new().build(4, 4);
      for update in [
        ViewportScissorUpdate::Viewport(&view),
        ViewportScissorUpdate::Scissor((&view).into()),
        ViewportScissorUpdate::Both(&view),
      ] {
        let updates = [update; 1000];
        update.checked(pass.size).unwrap();

        OPERATIONS.set(Some(0));
        for item in &updates {
          black_box(item).checked(pass.size).unwrap();
        }
        assert_eq!(OPERATIONS.replace(None), Some(0));

        for draws in [1, 100] {
          CHECKS.set(0);
          for item in &updates {
            pass.apply_viewport_scissor_update(*item).unwrap();
            for _ in 0..draws {
              pass.draw(0..3, 0..1).unwrap();
            }
          }
          assert_eq!(CHECKS.get(), updates.len());
        }
      }
      println!("verified zero allocations and 1000 checks at both draw counts");
    });
  }

  /// Sets up a triangle pass and checks basic encoder invariants.
  ///
  /// # Arguments
  /// - `probe` - Additional commands after binding the pipeline and index buffer.
  ///
  /// # Panics
  /// Fails on unavailable required graphics resources or incorrect pass state.
  fn exercise_triangle(probe: impl FnOnce(&mut RenderPassEncoder<'_>)) {
    let Some(gpu) = crate::render::gpu::create_test_gpu("lambda-encoder-test")
    else {
      return;
    };

    let (vs, fs) = compile_triangle_shaders();

    let pass = RenderPassBuilder::new().with_label("basic-pass").build(
      &gpu,
      TextureFormat::Rgba8Unorm,
      DepthFormat::Depth24Plus,
    );

    let pipeline = RenderPipelineBuilder::new()
      .with_label("basic-pipeline")
      .build(
        &gpu,
        TextureFormat::Rgba8Unorm,
        DepthFormat::Depth24Plus,
        &pass,
        &vs,
        Some(&fs),
      );

    let resolve = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
      .with_size(4, 4)
      .for_render_target()
      .build(&gpu)
      .expect("build resolve texture");

    let mut encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-encode-commands-encoder"),
    );

    let mut attachments = RenderColorAttachments::for_offscreen_pass(
      pass.uses_color(),
      pass.sample_count(),
      None,
      resolve.view_ref(),
    );

    let mut rp = RenderPassEncoder::new(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [4, 4],
        color_format: Some(TextureFormat::Rgba8Unorm),
        depth_format: None,
      },
      &mut attachments,
      None,
    );

    let viewport = Viewport {
      x: 0,
      y: 0,
      width: 4,
      height: 4,
      min_depth: 0.0,
      max_depth: 1.0,
    };
    rp.set_viewport_and_scissor(&viewport).unwrap();
    let mut moved = viewport.clone();
    moved.width = 2;
    moved.min_depth = 0.5;
    rp.set_viewport(&moved).unwrap();
    let clip = ScissorRect::from(&viewport);
    rp.set_scissor(&clip).unwrap();

    let mut invalid = moved.clone();
    invalid.max_depth = f32::NAN;
    let error = rp.set_viewport_and_scissor(&invalid).unwrap_err();
    assert!(matches!(error, RenderPassError::Validation(_)));
    assert_eq!(
      SETTERS.take(),
      [
        (Some(viewport), None),
        (None, Some(clip)),
        (Some(moved), None),
        (None, Some(clip))
      ]
    );

    rp.set_pipeline(&pipeline).expect("set pipeline");

    // Bind group validation: dynamic binding count mismatch.
    let layout = BindGroupLayoutBuilder::new()
      .with_uniform_dynamic(0, BindingVisibility::VertexAndFragment)
      .build(&gpu);

    let uniform = BufferBuilder::new()
      .with_label("encoder-test-uniform")
      .with_usage(Usage::UNIFORM)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Uniform)
      .build(&gpu, vec![0u32; 4])
      .expect("build uniform buffer");

    let group = BindGroupBuilder::new()
      .with_layout(&layout)
      .with_uniform(0, &uniform, 0, None)
      .build(&gpu);

    let err = rp
      .set_bind_group(
        0,
        &group,
        &[],
        gpu.limit_min_uniform_buffer_offset_alignment(),
      )
      .expect_err("dynamic offsets must be provided");
    assert!(matches!(err, RenderPassError::Validation(_)));

    // Deliberately invalid bindings must never reach the backend.
    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      let vertex_buffer = BufferBuilder::new()
        .with_label("encoder-test-vertex")
        .with_usage(Usage::VERTEX)
        .with_properties(Properties::CPU_VISIBLE)
        .with_buffer_type(BufferType::Vertex)
        .build(&gpu, vec![0u32; 4])
        .expect("build vertex buffer");

      let bad_type = rp.set_index_buffer(&vertex_buffer, IndexFormat::Uint16);
      assert!(matches!(bad_type, Err(RenderPassError::Validation(_))));

      let bad_stride = BufferBuilder::new()
        .with_label("encoder-test-index-bad-stride")
        .with_usage(Usage::INDEX)
        .with_properties(Properties::CPU_VISIBLE)
        .with_buffer_type(BufferType::Index)
        .build(&gpu, vec![0u8; 8])
        .expect("build index buffer");

      let bad_stride = rp.set_index_buffer(&bad_stride, IndexFormat::Uint16);
      assert!(matches!(bad_stride, Err(RenderPassError::Validation(_))));
    }

    let index_buffer = BufferBuilder::new()
      .with_label("encoder-test-index")
      .with_usage(Usage::INDEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Index)
      .build(&gpu, vec![0u16, 1u16, 2u16])
      .expect("build index buffer");

    rp.set_index_buffer(&index_buffer, IndexFormat::Uint16)
      .expect("set index buffer");

    rp.draw(0..3, 0..1).expect("draw");

    #[cfg(any(debug_assertions, feature = "render-validation-encoder"))]
    {
      let indexed = rp.draw_indexed(0..4, 0, 0..1);
      assert!(matches!(indexed, Err(RenderPassError::Validation(_))));
    }
    rp.draw_indexed(0..3, 0, 0..1)
      .expect("draw within index capacity");
    probe(&mut rp);

    drop(rp);
    let cb = encoder.finish();
    gpu.submit(std::iter::once(cb));
  }

  /// Ensures instancing validation caches missing slots when the pipeline is
  /// set, then clears them incrementally as matching vertex buffers are bound.
  #[test]
  fn render_pass_encoder_tracks_missing_instance_slots_incrementally() {
    let Some(gpu) = crate::render::gpu::create_test_gpu("lambda-encoder-test")
    else {
      return;
    };

    let pass = RenderPassBuilder::new().with_label("instanced-pass").build(
      &gpu,
      TextureFormat::Rgba8Unorm,
      DepthFormat::Depth24Plus,
    );
    let pipeline = build_instanced_test_pipeline(&gpu, &pass);

    let resolve = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
      .with_size(4, 4)
      .for_render_target()
      .build(&gpu)
      .expect("build resolve texture");

    let mut encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-instanced-encoder"),
    );

    let mut attachments = RenderColorAttachments::for_offscreen_pass(
      pass.uses_color(),
      pass.sample_count(),
      None,
      resolve.view_ref(),
    );

    let mut rp = RenderPassEncoder::new(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [4, 4],
        color_format: Some(TextureFormat::Rgba8Unorm),
        depth_format: None,
      },
      &mut attachments,
      None,
    );

    rp.set_pipeline(&pipeline).expect("set instanced pipeline");

    #[cfg(any(debug_assertions, feature = "render-validation-instancing"))]
    {
      let error = rp
        .draw(0..3, 0..1)
        .expect_err("draw requires instance binding");
      assert!(matches!(error, RenderPassError::Validation(_)));
      assert!(error.to_string().contains("slot 0"));
    }

    let instance_buffer = BufferBuilder::new()
      .with_label("encoder-test-instance-binding")
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Vertex)
      .build(&gpu, vec![[1.0f32; 3]])
      .expect("build instance binding buffer");
    rp.set_vertex_buffer(0, &instance_buffer);
    rp.draw(0..3, 0..1)
      .expect("draw succeeds after required instance slot is bound");

    drop(rp);
    let cb = encoder.finish();
    gpu.submit(std::iter::once(cb));
  }

  /// Ensures the cached instancing state honors vertex buffers that were bound
  /// before the active pipeline was selected.
  #[test]
  fn render_pass_encoder_instancing_cache_respects_prebound_slots() {
    let Some(gpu) = crate::render::gpu::create_test_gpu("lambda-encoder-test")
    else {
      return;
    };

    let pass = RenderPassBuilder::new()
      .with_label("instanced-prebound-pass")
      .build(&gpu, TextureFormat::Rgba8Unorm, DepthFormat::Depth24Plus);
    let pipeline = build_instanced_test_pipeline(&gpu, &pass);

    let resolve = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
      .with_size(4, 4)
      .for_render_target()
      .build(&gpu)
      .expect("build resolve texture");

    let mut encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-instanced-prebound-encoder"),
    );

    let mut attachments = RenderColorAttachments::for_offscreen_pass(
      pass.uses_color(),
      pass.sample_count(),
      None,
      resolve.view_ref(),
    );

    let mut rp = RenderPassEncoder::new(
      &mut encoder,
      &pass,
      RenderPassDestinationInfo {
        size: [4, 4],
        color_format: Some(TextureFormat::Rgba8Unorm),
        depth_format: None,
      },
      &mut attachments,
      None,
    );

    let instance_buffer = BufferBuilder::new()
      .with_label("encoder-test-prebound-instance-buffer")
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Vertex)
      .build(&gpu, vec![[1.0f32; 3]])
      .expect("build prebound instance buffer");
    rp.set_vertex_buffer(0, &instance_buffer);
    rp.set_pipeline(&pipeline).expect("set instanced pipeline");
    rp.draw(0..3, 0..1)
      .expect("prebound instance slot satisfies cached validation");

    drop(rp);
    let cb = encoder.finish();
    gpu.submit(std::iter::once(cb));
  }
}
