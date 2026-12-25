//! Render command definitions for Lambda runtimes.
//!
//! A frame is described as a linear list of `RenderCommand`s. The sequence
//! MUST start a render pass before any draw‑related commands and MUST end the
//! pass explicitly. Resource and pipeline handles referenced by the commands
//! MUST have been attached to the active `RenderContext`.
//!
//! Replace `SetViewports` with a paired reset. Use `SetViewport` to move
//! the mapping while retaining the current clip.
//!
//! ```
//! use lambda::render::{command::RenderCommand::*, viewport::ViewportBuilder};
//! let viewport = ViewportBuilder::new().build(320, 240);
//! let reset = SetViewportAndScissor { viewport: viewport.clone() };
//! let preserve = SetViewport { viewport };
//! ```
//!
//! Replace `SetScissors` with an absolute clip, ignoring depth.
//!
//! ```
//! use lambda::render::{command::RenderCommand, viewport::*};
//! let bounds = ViewportBuilder::new().with_coordinates(8, 4).build(32, 64);
//! let clip = RenderCommand::SetScissor { rect: ScissorRect::from(&bounds) };
//! ```

use std::ops::Range;

use super::{
  encoder::RenderPassError,
  viewport::{
    ScissorRect,
    Update,
    Viewport,
  },
};

/// Engine-level index format for indexed drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexFormat {
  Uint16,
  Uint32,
}

impl IndexFormat {
  pub(crate) fn to_platform(
    self,
  ) -> lambda_platform::wgpu::buffer::IndexFormat {
    match self {
      IndexFormat::Uint16 => lambda_platform::wgpu::buffer::IndexFormat::Uint16,
      IndexFormat::Uint32 => lambda_platform::wgpu::buffer::IndexFormat::Uint32,
    }
  }
}

/// Render destination selected when beginning a render pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderDestination {
  /// Target the presentation surface.
  Surface,
  /// Target a previously attached offscreen destination by id.
  Offscreen(super::ResourceId),
}

/// Commands recorded and executed by the `RenderContext` to produce a frame.
///
/// Order and validity are enforced by the encoder where possible. Invalid
/// sequences (e.g., nested passes or missing `EndRenderPass`) are reported as
/// configuration errors.
#[derive(Debug, Clone)]
pub enum RenderCommand {
  /// Change the pixel and depth mapping while preserving the clip.
  SetViewport {
    /// New mapping inside the active destination.
    viewport: Viewport,
  },
  /// Replace the clip without moving the viewport.
  SetScissor {
    /// Absolute pixel bounds inside the active destination.
    rect: ScissorRect,
  },
  /// Map draws and reset clipping to the same rectangle.
  SetViewportAndScissor {
    /// Mapping whose pixel bounds become the new clip.
    viewport: Viewport,
  },
  /// Set both rectangles from one legacy viewport.
  #[deprecated(note = "Use SetViewportAndScissor to reset clipping")]
  SetViewports {
    /// Only slot zero is supported.
    start_at: u32,
    /// Exactly one viewport.
    viewports: Vec<Viewport>,
  },
  /// Replace only the clip, ignoring any supplied depths.
  #[deprecated(note = "Use SetScissor with ScissorRect::from(&viewport)")]
  SetScissors {
    /// Only slot zero is supported.
    start_at: u32,
    /// Exactly one pixel rectangle.
    viewports: Vec<Viewport>,
  },
  /// Bind a previously attached graphics pipeline by id.
  SetPipeline { pipeline: super::ResourceId },
  /// Begin a render pass. When the pass is configured with color attachments,
  /// it targets the swapchain view (with optional MSAA resolve). Passes may
  /// also omit color to perform depth/stencil-only work.
  BeginRenderPass {
    render_pass: super::ResourceId,
    viewport: Viewport,
  },
  /// Begin a render pass targeting an explicit destination.
  ///
  /// `BeginRenderPass` remains valid and is equivalent to beginning a pass
  /// with `RenderDestination::Surface`.
  BeginRenderPassTo {
    render_pass: super::ResourceId,
    viewport: Viewport,
    destination: RenderDestination,
  },
  /// End the current render pass.
  EndRenderPass,

  /// Set the stencil reference value for the active pass.
  SetStencilReference { reference: u32 },

  /// Upload immediate data at `offset`.
  ///
  /// The byte vector is interpreted as tightly packed `u32` words; the
  /// encoder turns it into raw bytes when encoding. Both offset and data
  /// length must be multiples of 4 bytes. The GLSL syntax for declaring
  /// immediate data blocks remains `layout(push_constant)`.
  Immediates {
    pipeline: super::ResourceId,
    offset: u32,
    bytes: Vec<u32>,
  },
  /// Bind a vertex buffer by index as declared on the pipeline.
  BindVertexBuffer {
    pipeline: super::ResourceId,
    buffer: u32,
  },
  /// Bind an index buffer by resource id with format.
  BindIndexBuffer {
    /// Resource identifier returned by `RenderContext::attach_buffer`.
    buffer: super::ResourceId,
    /// Index format for this buffer.
    format: IndexFormat,
  },
  /// Draws an ordered text snapshot inside the active color pass.
  ///
  /// After visible ink, rebind the ordinary pipeline, buffers, groups and
  /// immediates before drawing other geometry. Empty batches preserve state.
  #[cfg(feature = "text-rendering")]
  DrawText {
    /// Retained layouts and placement snapshots in painter's order.
    batch: super::text::TextBatch,
  },
  /// Issue a non‑indexed draw for the provided vertex range.
  Draw {
    vertices: Range<u32>,
    instances: Range<u32>,
  },
  /// Issue an indexed draw for the provided index range.
  DrawIndexed {
    indices: Range<u32>,
    base_vertex: i32,
    instances: Range<u32>,
  },

  /// Bind a previously created bind group to a set index with optional
  /// dynamic offsets. Dynamic offsets are counted in bytes and must obey the
  /// device's minimum uniform buffer offset alignment when using dynamic
  /// uniform bindings.
  SetBindGroup {
    /// The pipeline layout set index to bind this group to.
    set: u32,
    /// Resource identifier returned by `RenderContext::attach_bind_group`.
    group: super::ResourceId,
    /// Dynamic offsets in bytes to apply to bindings marked as dynamic.
    dynamic_offsets: Vec<u32>,
  },
}

impl RenderCommand {
  /// Decodes the same state change for text preparation and encoding.
  ///
  /// # Arguments
  /// - `size` - Physical destination dimensions for diagnostics.
  ///
  /// # Returns
  /// A borrowed update, or `None` for other commands.
  ///
  /// # Errors
  /// Rejects unsupported slots and counts before examining an entry.
  #[allow(deprecated)]
  pub(super) fn rectangle_update(
    &self,
    size: [u32; 2],
  ) -> Result<Option<Update<'_>>, RenderPassError> {
    let update = match self {
      Self::SetViewport { viewport } => Update::Viewport(viewport),
      Self::SetScissor { rect } => Update::Scissor("SetScissor", *rect),
      Self::SetViewportAndScissor { viewport } => Update::Both(viewport),
      Self::SetViewports {
        start_at,
        viewports,
      }
      | Self::SetScissors {
        start_at,
        viewports,
      } => {
        let paired = matches!(self, Self::SetViewports { .. });
        let name = if paired {
          "SetViewports"
        } else {
          "SetScissors"
        };
        let (0, [view]) = (*start_at, viewports.as_slice()) else {
          return Err(RenderPassError::Validation(format!(
            "{name}: slot {start_at}, count {} on {}x{} requires slot 0 and count 1",
            viewports.len(), size[0], size[1]
          )));
        };
        if paired {
          Update::Reset(name, view)
        } else {
          Update::Scissor(name, view.into())
        }
      }
      _ => return Ok(None),
    };
    return Ok(Some(update));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Checks shape precedence and legacy effects even with invalid depth.
  ///
  /// # Panics
  /// Fails if legacy state, ignored depths or diagnostics change.
  #[test]
  #[allow(deprecated)]
  fn legacy_slot_zero_only() {
    let mut view = super::super::viewport::ViewportBuilder::new().build(8, 8);
    for start_at in 0..=1 {
      for count in 0..=2 {
        let valid = start_at == 0 && count == 1;
        for paired in [true, false] {
          view.min_depth = if valid && paired { 0.0 } else { f32::NAN };
          let viewports = vec![view.clone(); count];
          let command = if paired {
            RenderCommand::SetViewports {
              start_at,
              viewports,
            }
          } else {
            RenderCommand::SetScissors {
              start_at,
              viewports,
            }
          };
          let result = command.rectangle_update([8, 8]);
          if valid {
            let (mapping, clip) =
              result.unwrap().unwrap().checked([8, 8]).unwrap();
            assert_eq!(mapping, paired.then_some(&view));
            assert_eq!(clip, Some((&view).into()));
          } else {
            let message = result.err().unwrap().to_string();
            let shape = format!("slot {start_at}, count {count}");
            assert!(message.contains(&shape), "{message}");
          }
        }
      }
    }
  }

  /// Ensures engine-facing index formats map to platform wgpu index formats.
  #[test]
  fn index_format_maps_to_platform() {
    let u16_platform = IndexFormat::Uint16.to_platform();
    let u32_platform = IndexFormat::Uint32.to_platform();

    assert_eq!(
      u16_platform,
      lambda_platform::wgpu::buffer::IndexFormat::Uint16
    );
    assert_eq!(
      u32_platform,
      lambda_platform::wgpu::buffer::IndexFormat::Uint32
    );
  }
}
