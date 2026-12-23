//! Command encoding abstractions around `wgpu::CommandEncoder`, `wgpu::RenderPass`,
//! and `wgpu::CommandBuffer` that expose only the operations needed by the
//! engine while keeping raw `wgpu` types crate-internal.

use super::gpu;

/// Thin wrapper around `wgpu::CommandEncoder` with convenience helpers.
#[derive(Debug)]
pub struct CommandEncoder {
  raw: wgpu::CommandEncoder,
  /// Exclusive lease on this encoder's timestamp range until submission.
  #[cfg(feature = "profile-gpu-timestamps")]
  timestamps: Option<super::timestamps::Readback>,
}

/// Wrapper around `wgpu::CommandBuffer` to avoid exposing raw types upstream.
#[derive(Debug)]
pub struct CommandBuffer {
  raw: wgpu::CommandBuffer,
}

impl CommandBuffer {
  /// Convert to the raw wgpu command buffer.
  pub(crate) fn into_raw(self) -> wgpu::CommandBuffer {
    self.raw
  }
}

impl CommandEncoder {
  /// Create a new command encoder with an optional label.
  pub fn new(gpu: &gpu::Gpu, label: Option<&str>) -> Self {
    let raw = gpu
      .device()
      .create_command_encoder(&wgpu::CommandEncoderDescriptor { label });
    return Self {
      raw,
      #[cfg(feature = "profile-gpu-timestamps")]
      timestamps: None,
    };
  }

  /// Reserve a bounded batch for this encoder without waiting for a slot.
  ///
  /// # Arguments
  /// - `graphics` - The device that created this encoder.
  ///
  /// # Returns
  /// True when this encoder can write timestamp pairs.
  #[cfg(feature = "profile-gpu-timestamps")]
  pub fn enable_pass_timestamps(&mut self, graphics: &gpu::Gpu) -> bool {
    if self.timestamps.is_none() {
      self.timestamps = graphics
        .timestamp_pool
        .as_ref()
        .and_then(|pool| pool.acquire());
    }
    return self.timestamps.is_some();
  }

  /// Enable draw queries on this lease before the first pass.
  ///
  /// # Returns
  /// No value. Devices without draw support keep the pass-only path.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  pub fn enable_draw_timestamps(&mut self) {
    if let Some(batch) = &mut self.timestamps {
      batch.enable_draws();
    }
  }

  /// Seal one batch before finishing this command buffer.
  ///
  /// Most backends encode the resolve here. Metal defers it until the
  /// worker observes completion of the render submission.
  ///
  /// # Returns
  /// A lease to poll on a worker after submission, or no recorded pairs.
  #[cfg(feature = "profile-gpu-timestamps")]
  pub fn resolve_pass_timestamps(
    &mut self,
  ) -> Option<super::timestamps::Readback> {
    let batch = self.timestamps.take()?;
    if !batch.resolve(&mut self.raw) {
      return None;
    }
    return Some(batch);
  }

  /// Internal helper for beginning a render pass. Used by the render pass builder.
  ///
  /// # Arguments
  /// - `desc` - Attachments, load operations and optional timestamp writes for
  ///   the pass.
  ///
  /// # Returns
  /// A pass borrowing this command encoder until the pass ends.
  pub(crate) fn begin_render_pass_raw(
    &mut self,
    desc: wgpu::RenderPassDescriptor<'_>,
  ) -> super::render_pass::RenderPass<'_> {
    #[cfg(feature = "profile-gpu-timestamps")]
    let desc = wgpu::RenderPassDescriptor {
      timestamp_writes: self.timestamps.as_mut().and_then(|batch| batch.pair()),
      ..desc
    };
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    let retained = desc.timestamp_writes.is_some();
    let raw = self.raw.begin_render_pass(&desc);
    return super::render_pass::RenderPass {
      raw,
      immediate_layout: None,
      #[cfg(feature = "profile-gpu-draw-timestamps")]
      timestamps: if retained {
        self.timestamps.as_mut()
      } else {
        None
      },
    };
  }

  /// Finish recording and return the command buffer.
  pub fn finish(self) -> CommandBuffer {
    return CommandBuffer {
      raw: self.raw.finish(),
    };
  }
}

// RenderPass wrapper and its methods now live under `wgpu::render_pass`.
