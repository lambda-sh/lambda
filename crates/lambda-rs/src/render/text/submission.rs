//! Walk a command list without consuming it before any pass is encoded.

use super::{
  pipeline::Target,
  prepare::{
    BatchInput,
    State,
  },
};
use crate::render::{
  command::{
    RenderCommand,
    RenderDestination,
  },
  encoder::{
    RenderPassEncoder,
    RenderPassError,
  },
  render_pass::RenderPass,
  targets::offscreen::OffscreenTarget,
  texture::{
    DepthFormat,
    TextureFormat,
  },
  viewport::{
    ScissorRect,
    Update,
    Viewport,
  },
  RenderContext,
};

/// The active destination and mutable view state borrowed from one list.
#[derive(Clone, Copy)]
struct View<'list> {
  /// Pass description shared by all commands before the next end marker.
  pass: &'list RenderPass,
  /// Physical extent of the target.
  size: [u32; 2],
  /// Selected color format, checked against the pass on a text command.
  color: TextureFormat,
  /// Format of the attached depth or stencil plane, if used.
  depth: Option<DepthFormat>,
  /// Latest viewport, including the origin in target coordinates.
  viewport: &'list Viewport,
  /// Absolute clip retained across viewport-only changes.
  scissor: ScissorRect,
}

/// Read-only resources needed to replay the same traversal without allocation.
#[derive(Clone, Copy)]
struct List<'list> {
  /// Original list including ordinary graphics commands.
  commands: &'list [RenderCommand],
  /// Public pass handles for this device.
  passes: &'list [RenderPass],
  /// Attached offscreen targets, indexed by their handles.
  targets: &'list [OffscreenTarget],
  /// Configured surface dimensions in physical pixels.
  size: [u32; 2],
  /// Configured surface color format.
  color: TextureFormat,
  /// Surface depth format before any stencil upgrade in this list.
  depth: DepthFormat,
}

/// One text command and its validated destination.
struct Record<'list> {
  /// Placement and clipping inputs for the CPU planner.
  input: BatchInput<'list>,
  /// Pass description for the pipeline builder.
  pass: &'list RenderPass,
  /// Attachment compatibility key for this command.
  target: Target,
}

impl<'list> List<'list> {
  /// Resolves a pass exactly as the surface and offscreen encoders do.
  ///
  /// # Arguments
  /// - `index` - Attached pass handle.
  /// - `viewport` - Initial viewport and scissor.
  /// - `destination` - Surface or attached offscreen target.
  /// - `surface_depth` - Persistent format after earlier surface passes.
  ///
  /// # Returns
  /// Active view including any stencil-driven surface depth upgrade.
  ///
  /// # Errors
  /// Reports invalid pass handles, missing attachments or sample mismatch.
  fn begin(
    self,
    index: usize,
    viewport: &'list Viewport,
    destination: RenderDestination,
    surface_depth: &mut DepthFormat,
  ) -> Result<View<'list>, String> {
    let pass = self
      .passes
      .get(index)
      .ok_or_else(|| format!("unknown pass {index}"))?;
    let stencil = pass.stencil_operations().is_some();
    let needs_depth = stencil || pass.depth_operations().is_some();
    let (size, color, depth) = match destination {
      RenderDestination::Surface => {
        if stencil {
          *surface_depth = DepthFormat::Depth24PlusStencil8;
        }
        (self.size, self.color, needs_depth.then_some(*surface_depth))
      }
      RenderDestination::Offscreen(handle) => {
        let target = self
          .targets
          .get(handle)
          .ok_or_else(|| format!("unknown offscreen target {handle}"))?;
        if target.sample_count() != pass.sample_count() {
          return Err(format!("sample count mismatch for target {handle}"));
        }
        if needs_depth && target.depth_texture().is_none() {
          return Err(format!("missing depth attachment for target {handle}"));
        }
        if stencil
          && target.depth_format() != Some(DepthFormat::Depth24PlusStencil8)
        {
          return Err(format!("missing stencil plane for target {handle}"));
        }
        let depth = if needs_depth {
          target.depth_format()
        } else {
          None
        };
        (target.size().into(), target.color_format(), depth)
      }
    };
    return Ok(View {
      pass,
      size,
      color,
      depth,
      viewport,
      scissor: viewport.into(),
    });
  }

  /// Visits text in order while following the pass encoder's state changes.
  ///
  /// # Returns
  /// Each text record or a structural failure with its original list index.
  /// A second traversal resolves pipelines without storing per-command data
  /// for an unbounded number of empty batches.
  fn records(self) -> impl Iterator<Item = Result<Record<'list>, String>> {
    let mut view: Option<View<'list>> = None;
    let mut depth = self.depth;
    return self
      .commands
      .iter()
      .map(Some)
      .chain([None])
      .enumerate()
      .filter_map(move |(command, item)| {
        let result = (|| {
          match item {
            Some(RenderCommand::BeginRenderPass {
              render_pass,
              viewport,
            })
            | Some(RenderCommand::BeginRenderPassTo {
              render_pass,
              viewport,
              ..
            }) => {
              if view.is_some() {
                return Err("nested render pass".to_string());
              }
              let (destination, name) = match item {
                Some(RenderCommand::BeginRenderPassTo {
                  destination, ..
                }) => (*destination, "BeginRenderPassTo"),
                _ => (RenderDestination::Surface, "BeginRenderPass"),
              };
              let current =
                self.begin(*render_pass, viewport, destination, &mut depth)?;
              Update::Reset(name, viewport)
                .checked(current.size)
                .map_err(|error| error.to_string())?;
              view = Some(current);
            }
            Some(RenderCommand::EndRenderPass) => view = None,
            Some(RenderCommand::DrawText { batch }) => {
              let current = view.ok_or("text outside a render pass")?;
              let target =
                Target::new(current.pass, current.color, current.depth)?;
              return Ok(Some(Record {
                pass: current.pass,
                target,
                input: BatchInput {
                  command,
                  batch,
                  target: current.size,
                  viewport: current.viewport,
                  scissor: current.scissor,
                },
              }));
            }
            Some(other) => {
              if let Some(current) = &mut view {
                if let Some(update) = other
                  .rectangle_update(current.size)
                  .map_err(|error| error.to_string())?
                {
                  let (mapping, clip) = update
                    .checked(current.size)
                    .map_err(|error| error.to_string())?;
                  current.viewport = mapping.unwrap_or(current.viewport);
                  current.scissor = clip.unwrap_or(current.scissor);
                }
              }
            }
            None if view.is_some() => {
              return Err("missing EndRenderPass".into())
            }
            _ => {}
          }
          return Ok(None);
        })();
        return result
          .map_err(|cause| format!("text preflight command {command}: {cause}"))
          .transpose();
      });
  }
}

impl RenderContext {
  /// Prepares all text after acquisition and before the first pass.
  ///
  /// # Arguments
  /// - `commands` - Complete, immutable command list for this submission.
  ///
  /// # Returns
  /// Success when the list has no text or every visible run is ready.
  ///
  /// # Errors
  /// Reports invalid pass state, input, reservation or upload failures.
  pub(in crate::render) fn prepare_text(
    &mut self,
    commands: &[RenderCommand],
  ) -> Result<(), String> {
    if !commands
      .iter()
      .any(|item| matches!(item, RenderCommand::DrawText { .. }))
    {
      return Ok(());
    }
    #[cfg(feature = "profiling-render")]
    let preparation = crate::profiling::render::phase("render.text.prepare");
    let list = List {
      commands,
      passes: &self.render_passes,
      targets: &self.offscreen_targets,
      size: self.size.into(),
      color: self.surface_format(),
      depth: self.depth_format,
    };
    let storage = self.text.prepare(self.gpu.platform().text_limits())?;
    storage.try_plan(
      list.records().map(|record| record.map(|value| value.input)),
      commands.len(),
    )?;
    #[cfg(feature = "profiling-render")]
    drop(preparation);

    let mut destinations = list.records();
    return storage.upload(&self.gpu, |command| {
      for record in destinations.by_ref() {
        let record = record?;
        if record.input.command == command {
          return Ok((record.pass, record.target));
        }
      }
      return Err(format!("missing destination for text command {command}"));
    });
  }
}

impl State {
  /// Matches the current pass iterator to indices in the original list.
  ///
  /// # Arguments
  /// - `remaining` - Number of commands after the consumed pass begin.
  ///
  /// # Returns
  /// First index in this pass, or zero for an ordinary list without text.
  pub(in crate::render) fn first_command(&self, remaining: usize) -> usize {
    return self
      .storage
      .as_ref()
      .map_or(0, |storage| storage.list_length.saturating_sub(remaining));
  }

  /// Emits one prepared command into the current render pass.
  ///
  /// # Arguments
  /// - `encoder` - Active encoder at the original command position.
  /// - `command` - Index in the complete submitted list.
  /// - `scissor` - Original scissor to restore after visible text.
  ///
  /// # Returns
  /// Success after drawing or skipping an empty command.
  ///
  /// # Errors
  /// Reports missing preparation or failed graphics validation.
  pub(in crate::render) fn draw(
    &self,
    encoder: &mut RenderPassEncoder<'_>,
    command: usize,
    scissor: &ScissorRect,
  ) -> Result<(), RenderPassError> {
    let storage = self.storage.as_ref().ok_or_else(|| {
      RenderPassError::Validation("text draw without preparation".into())
    })?;
    storage.encode(encoder, command, scissor)?;
    return Ok(());
  }

  /// Releases reservations after every attempted text submission.
  ///
  /// # Arguments
  /// - `accepted` - True if the queue accepted this list, even offscreen.
  pub(in crate::render) fn submitted(&mut self, accepted: bool) {
    if let Some(storage) = &mut self.storage {
      if storage.list_length != 0 {
        storage.complete(accepted);
      }
    }
  }
}

#[cfg(all(test, lambda_text_fixtures))]
pub(super) mod tests;
