//! High‑level rendering API for cross‑platform windowed applications.
//!
//! The rendering module provides a small set of stable, engine‑facing types
//! that assemble a frame using explicit commands.
//!
//! Concepts
//! - `RenderContext`: owns the graphics instance, presentation surface, and
//!   GPU device/queue for a single window. It is the submit point for per‑frame
//!   command encoding.
//! - `RenderPass` and `RenderPipeline`: immutable descriptions used when
//!   beginning a pass and binding a pipeline. Pipelines declare their vertex
//!   inputs, immediate data, and layout (bind group layouts).
//! - `Buffer`, `BindGroupLayout`, and `BindGroup`: GPU resources created via
//!   builders and attached to the context, then referenced by small integer
//!   handles when encoding commands.
//! - `RenderCommand`: an explicit, validated sequence that begins with
//!   `BeginRenderPass`, binds state, draws, and ends with `EndRenderPass`.
//!
//! Minimal flow
//! 1) Create a window and a `RenderContext` with `RenderContextBuilder`.
//! 2) Build resources (buffers, bind group layouts, shaders, pipelines).
//! 3) Record a `Vec<RenderCommand>` each frame and pass it to
//!    `RenderContext::render`.
//!
//! See runnable demos under `demos/render/src/bin/` for end‑to‑end snippets.

// Module Exports
pub mod bind;
pub mod buffer;
pub mod camera;
pub mod command;
pub mod encoder;
pub mod gpu;
pub mod instance;
pub mod mesh;
pub mod pipeline;
pub mod render_pass;
pub mod scene_math;
pub mod shader;
pub mod targets;
#[cfg(feature = "text-rendering")]
pub mod text;
pub mod texture;
pub mod validation;
pub mod vertex;
pub mod viewport;
pub mod window;

// Internal modules
mod color_attachments;

use std::{
  collections::HashSet,
  rc::Rc,
};

use logging;

use self::{
  command::{
    RenderCommand,
    RenderDestination,
  },
  encoder::{
    CommandEncoder,
    RenderPassDestinationInfo,
    RenderPassError,
  },
  pipeline::RenderPipeline,
  render_pass::RenderPass as RenderPassDesc,
  targets::surface::RenderTarget,
};

/// High-level presentation mode selection for window surfaces.
///
/// The selected mode is validated against the adapter's surface capabilities
/// during `RenderContextBuilder::build`. If the requested mode is not
/// supported, Lambda selects a supported fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentMode {
  /// VSync enabled, capped to display refresh rate (FIFO).
  Vsync,
  /// VSync disabled, immediate presentation (may tear).
  Immediate,
  /// Triple buffering, low latency without tearing if supported.
  Mailbox,
}

impl Default for PresentMode {
  fn default() -> Self {
    return PresentMode::Vsync;
  }
}

/// Builder for configuring a `RenderContext` tied to one window.
///
/// Purpose
/// - Construct the graphics `Instance`, presentation `Surface`, and logical
///   `Gpu` using the platform layer.
/// - Configure the surface with sane defaults (sRGB when available,
///   `Fifo`/vsync‑compatible present mode, `RENDER_ATTACHMENT` usage).
///
/// Usage
/// - Create with a human‑readable name used in debug labels.
/// - Optionally adjust timeouts, then `build(window)` to obtain a
///   `RenderContext`.
///
/// Typical use is in an application runtime immediately after creating a
/// window. The returned `RenderContext` owns all GPU objects required to render
/// to that window.
pub struct RenderContextBuilder {
  name: String,
  /// Per-context text budgets validated lazily against the chosen device.
  #[cfg(feature = "text-rendering")]
  text: text::State,
  /// Reserved for future timeout handling during rendering (nanoseconds).
  /// Not currently enforced; kept for forward compatibility with runtime controls.
  _render_timeout: u64,
  present_mode: Option<PresentMode>,
  /// Whether to request pass boundary timestamps during device creation.
  #[cfg(feature = "profiling-gpu")]
  pass_timestamps: bool,
  /// Whether to request timestamps inside passes for individual draws.
  #[cfg(feature = "profiling-gpu-detail")]
  draw_timestamps: bool,
}

impl RenderContextBuilder {
  /// Create a new builder tagged with a human‑readable `name` used in labels.
  pub fn new(name: &str) -> Self {
    Self {
      name: name.to_string(),
      #[cfg(feature = "text-rendering")]
      text: text::State::default(),
      _render_timeout: 1_000_000_000,
      present_mode: None,
      #[cfg(feature = "profiling-gpu")]
      pass_timestamps: false,
      #[cfg(feature = "profiling-gpu-detail")]
      draw_timestamps: false,
    }
  }

  /// Sets the atlas budget and visible glyph limit for a whole submission.
  ///
  /// These replace the defaults of 16 MiB and 65,536 visible instances.
  /// The first text submission checks the limits against the device.
  ///
  /// # Arguments
  /// - `atlas_bytes` - Storage in bytes, rounded down to whole 1 MiB pages.
  ///   At least one page is required.
  /// - `max_instances` - Positive number of visible glyphs across all passes.
  ///
  /// # Returns
  /// The updated builder with no text resources allocated.
  #[cfg(feature = "text-rendering")]
  #[must_use]
  pub fn with_text_limits(
    mut self,
    atlas_bytes: u64,
    max_instances: u32,
  ) -> Self {
    self.text = text::State::new(atlas_bytes, max_instances);
    return self;
  }

  /// Prepare optional pass queries before creating the runtime device.
  ///
  /// # Arguments
  /// - `enabled` - Whether the device should support pass timing when
  ///   available.
  ///
  /// # Returns
  /// The updated render context builder.
  #[cfg(feature = "profiling-gpu")]
  pub(crate) fn with_pass_timestamps(mut self, enabled: bool) -> Self {
    self.pass_timestamps = enabled;
    return self;
  }

  /// Prepare optional in-pass timing before creating the runtime device.
  ///
  /// # Arguments
  /// - `enabled` - Whether to request individual draw timings when supported.
  ///
  /// # Returns
  /// The updated render context builder.
  #[cfg(feature = "profiling-gpu-detail")]
  pub(crate) fn with_draw_timestamps(mut self, enabled: bool) -> Self {
    self.draw_timestamps = enabled;
    return self;
  }

  /// Set how long rendering may take before timing out (nanoseconds).
  pub fn with_render_timeout(mut self, render_timeout: u64) -> Self {
    self._render_timeout = render_timeout;
    self
  }

  /// Enable or disable vertical sync.
  ///
  /// When enabled, the builder requests `PresentMode::Vsync` (FIFO).
  ///
  /// When disabled, the builder requests a non‑vsync mode (immediate
  /// presentation) and falls back to a supported low-latency mode if needed.
  pub fn with_vsync(mut self, enabled: bool) -> Self {
    self.present_mode = Some(if enabled {
      PresentMode::Vsync
    } else {
      PresentMode::Immediate
    });
    return self;
  }

  /// Explicitly select a presentation mode.
  ///
  /// The requested mode is validated against the adapter's surface
  /// capabilities. If unsupported, the renderer falls back to a supported
  /// mode with similar behavior.
  pub fn with_present_mode(mut self, mode: PresentMode) -> Self {
    self.present_mode = Some(mode);
    return self;
  }

  /// Builds a render context for the window's physical client area.
  ///
  /// # Arguments
  /// - `window`: Window that owns the presentation area.
  ///
  /// # Returns
  /// A context with matching surface and depth texture dimensions.
  ///
  /// # Errors
  /// Returns a [`RenderContextError`] if surface creation, device selection,
  /// or surface configuration fails.
  pub fn build(
    self,
    window: &window::Window,
  ) -> Result<RenderContext, RenderContextError> {
    #[cfg(feature = "profiling-core")]
    crate::profiling::native::setup();
    let RenderContextBuilder {
      name, present_mode, ..
    } = self;

    let instance = instance::InstanceBuilder::new()
      .with_label(&format!("{} Instance", name))
      .build();

    let mut surface = targets::surface::WindowSurface::new(&instance, window)
      .map_err(|e| {
      RenderContextError::SurfaceCreate(format!(
        "Failed to create rendering surface: {:?}",
        e
      ))
    })?;

    let builder = gpu::GpuBuilder::new();
    #[cfg(feature = "profiling-gpu")]
    let builder = builder.with_pass_timestamps(self.pass_timestamps);
    #[cfg(feature = "profiling-gpu-detail")]
    let builder = builder.with_draw_timestamps(self.draw_timestamps);
    let gpu = builder
      .with_label(&format!("{} Device", name))
      .build(&instance, Some(&surface))
      .map_err(|e| {
        RenderContextError::GpuCreate(format!(
          "Failed to create GPU device: {:?}",
          e
        ))
      })?;

    // Components can attach before the first physical resize event.
    // Give them the same pixel dimensions as the presentation surface.
    let size = surface.size();
    let platform_present_mode =
      resolve_surface_present_mode(present_mode, window.vsync_requested());
    surface
      .configure_with_defaults(
        &gpu,
        size,
        platform_present_mode,
        texture::TextureUsages::RENDER_ATTACHMENT,
      )
      .map_err(|e| {
        RenderContextError::SurfaceConfig(format!(
          "Failed to configure surface: {:?}",
          e
        ))
      })?;

    let config = surface.configuration().ok_or_else(|| {
      RenderContextError::SurfaceConfig(
        "Surface was not configured".to_string(),
      )
    })?;
    let texture_usage = config.usage;
    let config = config.clone();

    // Initialize the render context with an engine-level depth format.
    let depth_format = texture::DepthFormat::Depth32Float;

    let mut render_context = RenderContext {
      label: name,
      #[cfg(feature = "text-rendering")]
      text: self.text,
      instance,
      surface: Some(surface),
      gpu,
      config,
      texture_usage,
      size,
      depth_texture: None,
      depth_format,
      depth_sample_count: 1,
      msaa_color: None,
      msaa_sample_count: 1,
      offscreen_targets: vec![],
      render_passes: vec![],
      render_pipelines: vec![],
      bind_group_layouts: vec![],
      bind_groups: vec![],
      buffers: vec![],
      seen_error_messages: HashSet::new(),
    };

    // Initialize a depth texture matching the surface size using the
    // high-level depth texture builder.
    let depth_texture = texture::DepthTextureBuilder::new()
      .with_size(size.0.max(1), size.1.max(1))
      .with_format(depth_format)
      .with_label("lambda-depth")
      .build(render_context.gpu());
    render_context.depth_texture = Some(depth_texture);

    return Ok(render_context);
  }
}

fn resolve_surface_present_mode(
  builder_mode: Option<PresentMode>,
  window_vsync: bool,
) -> targets::surface::PresentMode {
  let requested = builder_mode.unwrap_or(if window_vsync {
    PresentMode::Vsync
  } else {
    PresentMode::Immediate
  });

  return match requested {
    PresentMode::Vsync => targets::surface::PresentMode::Fifo,
    PresentMode::Immediate => targets::surface::PresentMode::Immediate,
    PresentMode::Mailbox => targets::surface::PresentMode::Mailbox,
  };
}

/// High‑level rendering context for a single window.
///
/// Purpose
/// - Own the platform `Instance`, presentation `Surface`, and logical `Gpu`
///   objects bound to one window.
/// - Host immutable resources (`RenderPass`, `RenderPipeline`, bind layouts,
///   bind groups, and buffers) and expose small integer handles to reference
///   them when recording commands.
/// - Encode and submit per‑frame work based on an explicit `RenderCommand`
///   list.
///
/// Behavior
/// - All methods avoid panics unless explicitly documented; recoverable errors
///   are logged and dropped to keep the app running where possible.
/// - Surface loss or outdated configuration triggers transparent
///   reconfiguration with preserved present mode and usage.
pub struct RenderContext {
  label: String,
  /// Limits and lazily initialized text storage for this device only.
  #[cfg(feature = "text-rendering")]
  text: text::State,
  #[allow(dead_code)]
  instance: instance::Instance,
  surface: Option<targets::surface::WindowSurface>,
  gpu: gpu::Gpu,
  config: targets::surface::SurfaceConfig,
  texture_usage: texture::TextureUsages,
  size: (u32, u32),
  depth_texture: Option<texture::DepthTexture>,
  depth_format: texture::DepthFormat,
  depth_sample_count: u32,
  msaa_color: Option<texture::ColorAttachmentTexture>,
  msaa_sample_count: u32,
  offscreen_targets: Vec<targets::offscreen::OffscreenTarget>,
  render_passes: Vec<RenderPassDesc>,
  render_pipelines: Vec<RenderPipeline>,
  bind_group_layouts: Vec<bind::BindGroupLayout>,
  bind_groups: Vec<bind::BindGroup>,
  buffers: Vec<Rc<buffer::Buffer>>,
  seen_error_messages: HashSet<String>,
}

/// Immutable bindings available to both surface and offscreen passes.
struct PassResources<'context> {
  /// Caller-attached graphics pipelines.
  render_pipelines: &'context [RenderPipeline],
  /// Caller-attached resource groups.
  bind_groups: &'context [bind::BindGroup],
  /// Index buffers referenced by public handles.
  buffers: &'context [Rc<buffer::Buffer>],
  /// Device alignment for dynamic uniform offsets, in bytes.
  alignment: u32,
  /// Complete list prepared before encoding the first pass.
  #[cfg(feature = "text-rendering")]
  text: &'context text::State,
}

/// Opaque handle used to refer to resources attached to a `RenderContext`.
pub type ResourceId = usize;

impl RenderContext {
  /// Optional label assigned when constructing the context.
  pub fn label(&self) -> &str {
    return self.label.as_str();
  }

  /// Current surface size in pixels.
  ///
  /// This reflects the most recent configured surface dimensions and is used
  /// as a default for render‑target creation and viewport setup.
  pub fn surface_size(&self) -> (u32, u32) {
    return self.size;
  }

  /// Return the configured presentation mode after surface negotiation.
  ///
  /// # Returns
  /// The current Lambda surface mode, including any fallback selected
  /// when the window does not support the requested presentation policy.
  pub fn surface_present_mode(&self) -> targets::surface::PresentMode {
    return self.config.present_mode;
  }

  /// Attach a render pipeline and return a handle for use in commands.
  pub fn attach_pipeline(&mut self, pipeline: RenderPipeline) -> ResourceId {
    let id = self.render_pipelines.len();
    self.render_pipelines.push(pipeline);
    return id;
  }

  /// Attach a render pass and return a handle for use in commands.
  pub fn attach_render_pass(
    &mut self,
    render_pass: RenderPassDesc,
  ) -> ResourceId {
    let id = self.render_passes.len();
    self.render_passes.push(render_pass);
    return id;
  }

  /// Attach an offscreen target and return a handle for use in destinations.
  pub fn attach_offscreen_target(
    &mut self,
    target: targets::offscreen::OffscreenTarget,
  ) -> ResourceId {
    let id = self.offscreen_targets.len();
    self.offscreen_targets.push(target);
    return id;
  }

  /// Replace an attached offscreen target in-place.
  ///
  /// Returns an error when `id` does not refer to an attached offscreen
  /// target.
  pub fn replace_offscreen_target(
    &mut self,
    id: ResourceId,
    target: targets::offscreen::OffscreenTarget,
  ) -> Result<(), String> {
    let slot = match self.offscreen_targets.get_mut(id) {
      Some(slot) => slot,
      None => return Err(format!("Unknown offscreen target id {}", id)),
    };
    *slot = target;
    return Ok(());
  }

  /// Attach a bind group layout and return a handle for use in pipeline layout composition.
  pub fn attach_bind_group_layout(
    &mut self,
    layout: bind::BindGroupLayout,
  ) -> ResourceId {
    let id = self.bind_group_layouts.len();
    self.bind_group_layouts.push(layout);
    return id;
  }

  /// Attach a bind group and return a handle for use in render commands.
  pub fn attach_bind_group(&mut self, group: bind::BindGroup) -> ResourceId {
    let id = self.bind_groups.len();
    self.bind_groups.push(group);
    return id;
  }

  /// Replace an attached bind group in-place.
  pub fn replace_bind_group(
    &mut self,
    id: ResourceId,
    group: bind::BindGroup,
  ) -> Result<(), String> {
    let slot = match self.bind_groups.get_mut(id) {
      Some(slot) => slot,
      None => return Err(format!("Unknown bind group id {}", id)),
    };
    *slot = group;
    return Ok(());
  }

  /// Attach a generic GPU buffer and return a handle for render commands.
  pub fn attach_buffer(&mut self, buffer: buffer::Buffer) -> ResourceId {
    let id = self.buffers.len();
    self.buffers.push(Rc::new(buffer));
    return id;
  }

  /// Explicitly destroy the context. Dropping also releases resources.
  pub fn destroy(self) {
    drop(self);
  }

  /// Render a list of commands. No‑ops when the list is empty.
  ///
  /// Expectations
  /// - The sequence MUST begin a render pass before issuing draw‑related
  ///   commands and MUST terminate that pass with `EndRenderPass`.
  /// - Referenced resource handles (passes, pipelines, buffers, bind groups)
  ///   MUST have been attached to this context.
  ///
  /// Error handling
  /// - Errors are logged and do not panic (e.g., lost/outdated surface,
  ///   missing resources, invalid dynamic offsets). See `RenderError`.
  pub fn render(&mut self, commands: Vec<RenderCommand>) {
    if let Err(error) = self.try_render(commands) {
      self.report_error(error);
    }
  }

  /// Report each distinct failure once, including runtime submissions.
  ///
  /// # Arguments
  /// - `error` - Rendering failure to deduplicate and log.
  pub(crate) fn report_error(&mut self, error: RenderError) {
    let key = format!("{:?}", error);
    if self.seen_error_messages.insert(key) {
      logging::error!("Render error: {:?}", error);
    }
  }

  /// Resize the surface and update surface configuration.
  pub fn resize(&mut self, width: u32, height: u32) {
    if width == 0 || height == 0 {
      return;
    }

    self.size = (width, height);
    if self.surface.is_some() {
      if let Err(err) = self.reconfigure_surface(self.size) {
        logging::error!("Failed to resize surface: {:?}", err);
      }
    }

    // Recreate depth texture to match new size.
    self.depth_texture = Some(
      texture::DepthTextureBuilder::new()
        .with_size(self.size.0.max(1), self.size.1.max(1))
        .with_format(self.depth_format)
        .with_sample_count(self.depth_sample_count)
        .with_label("lambda-depth")
        .build(&self.gpu),
    );
    // Drop MSAA color target so it is rebuilt on demand with the new size.
    self.msaa_color = None;
  }

  /// Borrow a previously attached render pass by id.
  ///
  /// Panics if `id` does not refer to an attached pass.
  pub fn get_render_pass(&self, id: ResourceId) -> &RenderPassDesc {
    return &self.render_passes[id];
  }

  /// Borrow a previously attached render pipeline by id.
  ///
  /// Panics if `id` does not refer to an attached pipeline.
  pub fn get_render_pipeline(&self, id: ResourceId) -> &RenderPipeline {
    return &self.render_pipelines[id];
  }

  /// Borrow a previously attached offscreen target by id.
  ///
  /// Panics if `id` does not refer to an attached offscreen target.
  pub fn get_offscreen_target(
    &self,
    id: ResourceId,
  ) -> &targets::offscreen::OffscreenTarget {
    return &self.offscreen_targets[id];
  }

  /// Access the GPU device for resource creation.
  ///
  /// Use this to pass to resource builders (buffers, textures, bind groups,
  /// etc.) when creating GPU resources.
  pub fn gpu(&self) -> &gpu::Gpu {
    return &self.gpu;
  }

  /// The texture format of the render surface.
  pub fn surface_format(&self) -> texture::TextureFormat {
    return self.config.format;
  }

  /// The depth texture format used for depth/stencil operations.
  pub fn depth_format(&self) -> texture::DepthFormat {
    return self.depth_format;
  }

  /// Device limit: maximum bytes that can be bound for a single uniform buffer binding.
  pub fn limit_max_uniform_buffer_binding_size(&self) -> u64 {
    return self.gpu.limit_max_uniform_buffer_binding_size();
  }

  /// Device limit: number of bind groups that can be used by a pipeline layout.
  pub fn limit_max_bind_groups(&self) -> u32 {
    return self.gpu.limit_max_bind_groups();
  }

  /// Device limit: maximum number of vertex buffers that can be bound.
  pub fn limit_max_vertex_buffers(&self) -> u32 {
    return self.gpu.limit_max_vertex_buffers();
  }

  /// Device limit: maximum number of vertex attributes that can be declared.
  pub fn limit_max_vertex_attributes(&self) -> u32 {
    return self.gpu.limit_max_vertex_attributes();
  }

  /// Device limit: required alignment in bytes for dynamic uniform buffer offsets.
  pub fn limit_min_uniform_buffer_offset_alignment(&self) -> u32 {
    return self.gpu.limit_min_uniform_buffer_offset_alignment();
  }

  /// Ensure the MSAA color attachment texture exists with the given sample
  /// count, recreating it if necessary. Returns the texture view reference.
  ///
  /// This method manages the lifecycle of the internal MSAA texture, creating
  /// or recreating it when the sample count changes.
  fn ensure_msaa_color_texture(
    &mut self,
    sample_count: u32,
  ) -> targets::surface::TextureView<'_> {
    let need_recreate = match &self.msaa_color {
      Some(_) => self.msaa_sample_count != sample_count,
      None => true,
    };

    if need_recreate {
      self.msaa_color = Some(
        texture::ColorAttachmentTextureBuilder::new(self.config.format)
          .with_size(self.size.0.max(1), self.size.1.max(1))
          .with_sample_count(sample_count)
          .with_label("lambda-msaa-color")
          .build(&self.gpu),
      );
      self.msaa_sample_count = sample_count;
    }

    return self
      .msaa_color
      .as_ref()
      .expect("MSAA color attachment should exist")
      .view_ref();
  }

  /// Submit queued uploads even if a render pass cannot run.
  ///
  /// # Returns
  /// Success if no transfer was needed or the queue accepted the uploads.
  ///
  /// # Errors
  /// Reports transfer submission failure without presenting a frame.
  pub(crate) fn flush_uploads(&self) -> Result<(), RenderError> {
    return self
      .gpu
      .platform()
      .try_flush_pending_uploads()
      .map(|_| ())
      .map_err(|message| RenderError::Configuration(message.into()));
  }

  /// Render one command list and report whether it reached presentation.
  ///
  /// # Arguments
  /// - `commands` - Passes and draw commands for this submission.
  ///
  /// # Returns
  /// True after calling present. Empty lists, zero-sized surfaces, and
  /// offscreen-only work return false. Presentation does not guarantee
  /// device completion or that the compositor displayed the frame.
  ///
  /// # Errors
  /// Returns the first surface, encoding, or submission error observed by
  /// the renderer. Use [`Self::render`] for automatic error logging.
  pub fn try_render(
    &mut self,
    commands: Vec<RenderCommand>,
  ) -> Result<bool, RenderError> {
    // Components can queue writes before handing us the command list.
    // On an early exit there is no command buffer to carry those writes.
    if commands.is_empty() || self.size.0 == 0 || self.size.1 == 0 {
      self.flush_uploads()?;
      return Ok(false);
    }
    let result = self.submit_commands(commands);
    #[cfg(feature = "text-rendering")]
    self.text.submitted(result.is_ok());
    return result.inspect_err(|_| {
      self.gpu.platform().flush_pending_uploads();
    });
  }

  /// Acquire any required surface, encode and submit a nonempty list.
  ///
  /// # Arguments
  /// - `commands` - Nonempty command list owned by this submission.
  ///
  /// # Returns
  /// True after presenting a surface frame, false for an offscreen submission.
  ///
  /// # Errors
  /// Propagates surface acquisition, encoding, validation and submission
  /// errors.
  fn submit_commands(
    &mut self,
    commands: Vec<RenderCommand>,
  ) -> Result<bool, RenderError> {
    // Determine whether this command list needs access to the presentation
    // surface. We only acquire a surface frame when a surface-backed pass is
    // requested; offscreen-only command lists can render without a window.
    let requires_surface = commands.iter().any(|cmd| {
      matches!(
        cmd,
        RenderCommand::BeginRenderPass { .. }
          | RenderCommand::BeginRenderPassTo {
            destination: RenderDestination::Surface,
            ..
          }
      )
    });

    let frame = if requires_surface {
      #[cfg(feature = "profiling-render")]
      let _acquire = crate::profiling::render::phase("render.acquire");
      Some(acquire_frame(|retry| {
        #[cfg(all(test, lambda_text_fixtures, feature = "text-rendering"))]
        if text::recovery::take(text::recovery::Fault::Acquisition) {
          return Err(RenderError::Surface(
            targets::surface::SurfaceError::Timeout,
          ));
        }
        if retry {
          self.reconfigure_surface(self.size)?;
        }
        let surface = self.surface.as_mut().ok_or_else(|| {
          RenderError::Configuration(
            "No surface attached to RenderContext".to_string(),
          )
        })?;
        #[cfg(feature = "profiling-render")]
        crate::profiling::render::acquisition(retry);
        return surface.acquire_frame().map_err(RenderError::Surface);
      })?)
    } else {
      None
    };

    #[cfg(feature = "text-rendering")]
    if let Err(cause) = self.prepare_text(&commands) {
      // Preflight ended before the encoder could account for this list.
      #[cfg(feature = "profiling-render")]
      drop(crate::profiling::render::Batch::begin());
      return Err(RenderError::Configuration(cause));
    }

    #[cfg(feature = "profiling-render")]
    let encoding = crate::profiling::render::CheckedPhase::begin(
      "render.encode",
      self.gpu().platform(),
    );
    let prepared = self.encode_list(commands, frame.as_ref());
    #[cfg(feature = "profiling-render")]
    encoding.finish()?;
    prepared?.submit(self)?;
    #[cfg(test)]
    tests::SUBMISSIONS.set(tests::SUBMISSIONS.get() + 1);
    if let Some(frame) = frame {
      #[cfg(test)]
      tests::PRESENTATIONS.set(tests::PRESENTATIONS.get() + 1);
      #[cfg(feature = "profiling-render")]
      let _present = crate::profiling::render::phase("render.present");
      frame.present();
      #[cfg(feature = "profiling-runtime")]
      crate::profiling::RuntimeFrame::presented();
      return Ok(true);
    }
    return Ok(false);
  }

  /// Build one command buffer. Keep validation failures inside the encoding
  /// boundary so a discarded command list never contributes a submission.
  ///
  /// # Arguments
  /// - `commands` - Ordered commands to consume during encoding.
  /// - `frame` - Acquired frame for passes targeting the surface, absent for
  ///   offscreen lists.
  ///
  /// # Returns
  /// The encoded buffer and measurement state ready to submit.
  ///
  /// # Errors
  /// Reports invalid commands or resources and failures preparing a pass.
  fn encode_list(
    &mut self,
    commands: Vec<RenderCommand>,
    frame: Option<&targets::surface::Frame>,
  ) -> Result<encoder::Prepared, RenderError> {
    let mut encoder =
      CommandEncoder::new(self, "lambda-render-command-encoder");

    let mut command_iter = commands.into_iter();
    while let Some(command) = command_iter.next() {
      match command {
        RenderCommand::BeginRenderPass {
          render_pass,
          viewport,
        } => {
          let view = frame
            .ok_or_else(|| {
              RenderError::Configuration(
                "Surface render pass requested but no surface is attached"
                  .to_string(),
              )
            })?
            .texture_view();
          self.encode_surface_render_pass(
            &mut encoder,
            &mut command_iter,
            render_pass,
            viewport,
            view,
            "BeginRenderPass",
          )?;
        }
        RenderCommand::BeginRenderPassTo {
          render_pass,
          viewport,
          destination,
        } => match destination {
          RenderDestination::Surface => {
            let view = frame
              .ok_or_else(|| {
                RenderError::Configuration(
                  "Surface render pass requested but no surface is attached"
                    .to_string(),
                )
              })?
              .texture_view();
            self.encode_surface_render_pass(
              &mut encoder,
              &mut command_iter,
              render_pass,
              viewport,
              view,
              "BeginRenderPassTo",
            )?;
          }
          RenderDestination::Offscreen(target_id) => {
            self.encode_offscreen_render_pass(
              &mut encoder,
              &mut command_iter,
              render_pass,
              viewport,
              target_id,
            )?;
          }
        },
        other => {
          logging::warn!(
            "Ignoring render command outside of a render pass: {:?}",
            other
          );
        }
      }
    }

    return Ok(encoder.prepare());
  }

  /// Borrows the ordinary and prepared text resources for one pass.
  ///
  /// # Returns
  /// Handles valid until the context is next mutated.
  fn pass_resources(&self) -> PassResources<'_> {
    return PassResources {
      render_pipelines: &self.render_pipelines,
      bind_groups: &self.bind_groups,
      buffers: &self.buffers,
      alignment: self.limit_min_uniform_buffer_offset_alignment(),
      #[cfg(feature = "text-rendering")]
      text: &self.text,
    };
  }

  /// Encodes one pass using the configured surface extent.
  ///
  /// # Arguments
  /// - `encoder` - Pending list's command encoder.
  /// - `command_iter` - Remaining commands through the pass end.
  /// - `render_pass` - Registered pass handle.
  /// - `viewport` - Initial mapping and clip in physical pixels.
  /// - `surface_view` - Acquired frame's texture view.
  /// - `begin` - Source command name for validation errors.
  ///
  /// # Returns
  /// Success after recording the complete pass.
  ///
  /// # Errors
  /// Reports invalid handles, rectangles, attachments or commands.
  fn encode_surface_render_pass<'view>(
    &mut self,
    encoder: &mut CommandEncoder,
    command_iter: &mut std::vec::IntoIter<RenderCommand>,
    render_pass: ResourceId,
    viewport: viewport::Viewport,
    surface_view: targets::surface::TextureView<'view>,
    begin: &'static str,
  ) -> Result<(), RenderError> {
    // Clone the render pass descriptor to avoid borrowing self while we need
    // mutable access for MSAA texture creation.
    let pass = self
      .render_passes
      .get(render_pass)
      .ok_or_else(|| {
        RenderError::Configuration(format!("Unknown render pass {render_pass}"))
      })?
      .clone();

    // Ensure MSAA texture exists if needed.
    let sample_count = pass.sample_count();
    let uses_color = pass.uses_color();
    if uses_color && sample_count > 1 {
      self.ensure_msaa_color_texture(sample_count);
    }

    // Create color attachments for the surface pass. The MSAA view is
    // retrieved here after the mutable borrow for texture creation ends.
    let msaa_view = if sample_count > 1 {
      self.msaa_color.as_ref().map(|t| t.view_ref())
    } else {
      None
    };
    let mut color_attachments =
      color_attachments::RenderColorAttachments::for_surface_pass(
        uses_color,
        sample_count,
        msaa_view,
        surface_view,
      );

    // Depth/stencil attachment when either depth or stencil requested.
    let want_depth_attachment = Self::has_depth_attachment(
      pass.depth_operations(),
      pass.stencil_operations(),
    );

    // Prepare depth texture if needed.
    if want_depth_attachment {
      // Ensure depth texture exists, with proper sample count and format.
      let desired_samples = sample_count.max(1);

      // If stencil is requested on the pass, ensure we use a stencil-capable format.
      if pass.stencil_operations().is_some()
        && self.depth_format != texture::DepthFormat::Depth24PlusStencil8
      {
        #[cfg(any(debug_assertions, feature = "render-validation-stencil",))]
        logging::error!(
          "Render pass has stencil ops but depth format {:?} lacks stencil; upgrading to Depth24PlusStencil8",
          self.depth_format
        );
        self.depth_format = texture::DepthFormat::Depth24PlusStencil8;
      }

      let format_mismatch = self
        .depth_texture
        .as_ref()
        .map(|dt| dt.format() != self.depth_format)
        .unwrap_or(true);

      if self.depth_texture.is_none()
        || self.depth_sample_count != desired_samples
        || format_mismatch
      {
        self.depth_texture = Some(
          texture::DepthTextureBuilder::new()
            .with_size(self.size.0.max(1), self.size.1.max(1))
            .with_format(self.depth_format)
            .with_sample_count(desired_samples)
            .with_label("lambda-depth")
            .build(&self.gpu),
        );
        self.depth_sample_count = desired_samples;
      }
    }

    let depth_texture_ref = if want_depth_attachment {
      self.depth_texture.as_ref()
    } else {
      None
    };

    let resources = self.pass_resources();

    encoder.with_render_pass(
      &pass,
      RenderPassDestinationInfo {
        size: self.size.into(),
        color_format: if uses_color {
          Some(self.surface_format())
        } else {
          None
        },
        depth_format: if want_depth_attachment {
          Some(self.depth_format())
        } else {
          None
        },
      },
      &mut color_attachments,
      depth_texture_ref,
      |rp_encoder| {
        return Self::encode_active_render_pass_commands(
          command_iter,
          rp_encoder,
          begin,
          &viewport,
          resources,
        );
      },
    )?;

    return Ok(());
  }

  /// Encodes one pass using the current offscreen target extent.
  ///
  /// # Arguments
  /// - `encoder` - Pending list's command encoder.
  /// - `command_iter` - Remaining commands through the pass end.
  /// - `render_pass` - Registered pass handle.
  /// - `viewport` - Initial mapping and clip in physical pixels.
  /// - `target_id` - Attached destination handle.
  ///
  /// # Returns
  /// Success after recording the complete pass.
  ///
  /// # Errors
  /// Reports invalid handles, rectangles, incompatible attachments or commands.
  fn encode_offscreen_render_pass(
    &mut self,
    encoder: &mut CommandEncoder,
    command_iter: &mut std::vec::IntoIter<RenderCommand>,
    render_pass: ResourceId,
    viewport: viewport::Viewport,
    target_id: ResourceId,
  ) -> Result<(), RenderError> {
    let pass = self
      .render_passes
      .get(render_pass)
      .ok_or_else(|| {
        RenderError::Configuration(format!("Unknown render pass {render_pass}"))
      })?
      .clone();

    let target = self.offscreen_targets.get(target_id).ok_or_else(|| {
      RenderError::Configuration(format!(
        "Unknown offscreen target {target_id}"
      ))
    })?;

    let pass_samples = pass.sample_count();
    let target_samples = target.sample_count();
    if pass_samples != target_samples {
      return Err(RenderError::Configuration(format!(
        "Pass sample_count={} does not match offscreen target sample_count={}",
        pass_samples, target_samples
      )));
    }

    let uses_color = pass.uses_color();
    let mut color_attachments =
      color_attachments::RenderColorAttachments::for_offscreen_pass(
        uses_color,
        target_samples,
        target.msaa_view(),
        target.resolve_view(),
      );

    let want_depth_attachment = Self::has_depth_attachment(
      pass.depth_operations(),
      pass.stencil_operations(),
    );

    if want_depth_attachment && target.depth_texture().is_none() {
      return Err(RenderError::Configuration(
        "Render pass requests depth/stencil operations but the selected offscreen target has no depth attachment"
          .to_string(),
      ));
    }

    if pass.stencil_operations().is_some()
      && target.depth_format()
        != Some(texture::DepthFormat::Depth24PlusStencil8)
    {
      return Err(RenderError::Configuration(
        "Render pass requests stencil operations but the selected offscreen target depth format lacks stencil"
          .to_string(),
      ));
    }

    let depth_texture_ref = if want_depth_attachment {
      target.depth_texture()
    } else {
      None
    };

    let resources = self.pass_resources();

    encoder.with_render_pass(
      &pass,
      RenderPassDestinationInfo {
        size: target.size().into(),
        color_format: if uses_color {
          Some(target.color_format())
        } else {
          None
        },
        depth_format: if want_depth_attachment {
          target.depth_format()
        } else {
          None
        },
      },
      &mut color_attachments,
      depth_texture_ref,
      |rp_encoder| {
        return Self::encode_active_render_pass_commands(
          command_iter,
          rp_encoder,
          "BeginRenderPassTo",
          &viewport,
          resources,
        );
      },
    )?;

    return Ok(());
  }

  fn validate_pipeline_exists(
    render_pipelines: &[RenderPipeline],
    pipeline: usize,
  ) -> Result<(), RenderPassError> {
    if render_pipelines.get(pipeline).is_none() {
      return Err(RenderPassError::Validation(format!(
        "Unknown pipeline {pipeline}"
      )));
    }
    return Ok(());
  }

  /// Consumes one pass through its end marker in submission order.
  ///
  /// # Arguments
  /// - `command_iter` - Remaining commands after the pass begin.
  /// - `rp_encoder` - Active encoder with matching attachments.
  /// - `begin` - Name of the originating pass command for diagnostics.
  /// - `initial_viewport` - Initial physical viewport and scissor.
  /// - `resources` - Borrowed resources and prepared text for this list.
  ///
  /// # Returns
  /// Success after encoding the commands up to the matching end.
  ///
  /// # Errors
  /// Reports invalid handles, invalid pass structure or failed draws.
  fn encode_active_render_pass_commands(
    command_iter: &mut std::vec::IntoIter<RenderCommand>,
    rp_encoder: &mut encoder::RenderPassEncoder<'_>,
    begin: &'static str,
    initial_viewport: &viewport::Viewport,
    resources: PassResources<'_>,
  ) -> Result<(), RenderPassError> {
    let PassResources {
      render_pipelines,
      bind_groups,
      buffers,
      alignment: min_uniform_buffer_offset_alignment,
      #[cfg(feature = "text-rendering")]
      text,
    } = resources;
    rp_encoder.apply(viewport::Update::Reset(begin, initial_viewport))?;
    #[cfg(feature = "text-rendering")]
    let mut scissor = viewport::ScissorRect::from(initial_viewport);
    #[cfg(feature = "text-rendering")]
    let first = text.first_command(command_iter.len());

    #[cfg(feature = "text-rendering")]
    let command_iter = command_iter.enumerate();
    for cmd in command_iter {
      #[cfg(feature = "text-rendering")]
      let (offset, cmd) = cmd;
      match cmd {
        RenderCommand::EndRenderPass => return Ok(()),
        RenderCommand::SetStencilReference { reference } => {
          rp_encoder.set_stencil_reference(reference);
        }
        RenderCommand::SetPipeline { pipeline } => {
          let pipeline_ref =
            render_pipelines.get(pipeline).ok_or_else(|| {
              RenderPassError::Validation(format!(
                "Unknown pipeline {pipeline}"
              ))
            })?;
          rp_encoder.set_pipeline(pipeline_ref)?;
        }
        #[allow(deprecated)]
        RenderCommand::SetViewport { .. }
        | RenderCommand::SetViewportAndScissor { .. }
        | RenderCommand::SetScissor { .. }
        | RenderCommand::SetViewports { .. }
        | RenderCommand::SetScissors { .. } => {
          if let Some(update) = cmd.rectangle_update(rp_encoder.size)? {
            let _replacement = rp_encoder.apply(update)?;
            #[cfg(feature = "text-rendering")]
            if let Some(clip) = _replacement {
              scissor = clip;
            }
          }
        }
        RenderCommand::SetBindGroup {
          set,
          group,
          dynamic_offsets,
        } => {
          let group_ref = bind_groups.get(group).ok_or_else(|| {
            RenderPassError::Validation(format!("Unknown bind group {group}"))
          })?;
          rp_encoder.set_bind_group(
            set,
            group_ref,
            &dynamic_offsets,
            min_uniform_buffer_offset_alignment,
          )?;
        }
        RenderCommand::BindVertexBuffer { pipeline, buffer } => {
          let pipeline_ref =
            render_pipelines.get(pipeline).ok_or_else(|| {
              RenderPassError::Validation(format!(
                "Unknown pipeline {pipeline}"
              ))
            })?;
          let buffer_ref =
            pipeline_ref.buffers().get(buffer as usize).ok_or_else(|| {
              RenderPassError::Validation(format!(
                "Vertex buffer index {buffer} not found for pipeline {pipeline}"
              ))
            })?;
          rp_encoder.set_vertex_buffer(buffer, buffer_ref);
        }
        RenderCommand::BindIndexBuffer { buffer, format } => {
          let buffer_ref = buffers.get(buffer).ok_or_else(|| {
            RenderPassError::Validation(format!(
              "Index buffer id {} not found",
              buffer
            ))
          })?;
          rp_encoder.set_index_buffer(buffer_ref, format)?;
        }
        RenderCommand::Immediates {
          pipeline,
          offset,
          bytes,
        } => {
          Self::validate_pipeline_exists(render_pipelines, pipeline)?;

          // Convert the u32 words to a byte slice for set_immediates.
          let byte_slice = unsafe {
            std::slice::from_raw_parts(
              bytes.as_ptr() as *const u8,
              bytes.len() * std::mem::size_of::<u32>(),
            )
          };
          rp_encoder.set_immediates(offset, byte_slice);
        }
        #[cfg(feature = "text-rendering")]
        RenderCommand::DrawText { .. } => {
          text.draw(rp_encoder, first + offset, scissor)?;
        }
        RenderCommand::Draw {
          vertices,
          instances,
        } => {
          rp_encoder.draw(vertices, instances)?;
        }
        RenderCommand::DrawIndexed {
          indices,
          base_vertex,
          instances,
        } => {
          rp_encoder.draw_indexed(indices, base_vertex, instances)?;
        }
        RenderCommand::BeginRenderPass { .. }
        | RenderCommand::BeginRenderPassTo { .. } => {
          return Err(RenderPassError::Validation(
            "Nested render passes are not supported.".to_string(),
          ));
        }
      }
    }

    return Err(RenderPassError::Validation(
      "Render pass did not terminate with EndRenderPass".to_string(),
    ));
  }

  /// Reconfigure the presentation surface using current present mode/usage.
  fn reconfigure_surface(
    &mut self,
    size: (u32, u32),
  ) -> Result<(), RenderError> {
    let surface = self.surface.as_mut().ok_or_else(|| {
      RenderError::Configuration(
        "No surface attached to RenderContext".to_string(),
      )
    })?;

    surface
      .resize(&self.gpu, size)
      .map_err(RenderError::Configuration)?;

    let config = surface.configuration().ok_or_else(|| {
      RenderError::Configuration("Surface was not configured".to_string())
    })?;

    self.texture_usage = config.usage;
    self.config = config.clone();
    return Ok(());
  }

  /// Determine whether a pass requires a depth attachment based on depth or
  /// stencil operations.
  fn has_depth_attachment(
    depth_ops: Option<render_pass::DepthOperations>,
    stencil_ops: Option<render_pass::StencilOperations>,
  ) -> bool {
    return depth_ops.is_some() || stencil_ops.is_some();
  }
}

/// Retry only surface loss or an outdated configuration. One list owns
/// a single acquired frame even if it contains multiple surface passes.
///
/// # Arguments
/// - `attempt` - Acquisition callback receiving false initially and true on the
///   single retry.
///
/// # Returns
/// The acquired frame from the first successful attempt.
///
/// # Errors
/// Propagates any nonrecoverable error or the failure of the retry.
fn acquire_frame<Frame>(
  mut attempt: impl FnMut(bool) -> Result<Frame, RenderError>,
) -> Result<Frame, RenderError> {
  return match attempt(false) {
    Err(RenderError::Surface(
      targets::surface::SurfaceError::Lost
      | targets::surface::SurfaceError::Outdated,
    )) => attempt(true),
    result => result,
  };
}

/// Errors reported while preparing or presenting a frame.
#[derive(Debug)]
///
/// Variants summarize recoverable issues that can appear during frame
/// acquisition or command encoding. The renderer logs these and continues when
/// possible; callers SHOULD treat them as warnings unless persistent.
pub enum RenderError {
  Surface(targets::surface::SurfaceError),
  Configuration(String),
}

impl From<targets::surface::SurfaceError> for RenderError {
  fn from(error: targets::surface::SurfaceError) -> Self {
    return RenderError::Surface(error);
  }
}

impl From<RenderPassError> for RenderError {
  fn from(error: RenderPassError) -> Self {
    return RenderError::Configuration(error.to_string());
  }
}

/// Errors encountered while creating a `RenderContext`.
#[derive(Debug)]
///
/// Returned by `RenderContextBuilder::build` to avoid panics during
/// initialization and provide actionable error messages to callers.
pub enum RenderContextError {
  /// Failure creating the presentation surface for the provided window.
  SurfaceCreate(String),
  /// Failure creating the logical GPU device/queue.
  GpuCreate(String),
  /// Failure configuring or retrieving the surface configuration.
  SurfaceConfig(String),
}

impl core::fmt::Display for RenderContextError {
  fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
    match self {
      RenderContextError::SurfaceCreate(s) => write!(f, "{}", s),
      RenderContextError::GpuCreate(s) => write!(f, "{}", s),
      RenderContextError::SurfaceConfig(s) => write!(f, "{}", s),
    }
  }
}

impl std::error::Error for RenderContextError {}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::render::render_pass;

  thread_local! {
    /// Accepted render command buffers, excluding independent uploads.
    pub(super) static SUBMISSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Surface presentations on this test thread.
    pub(super) static PRESENTATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
  }

  /// Retry only a recoverable acquisition and never loop on a broken surface.
  #[test]
  fn acquisition_retries_once_for_recoverable_surface_errors() {
    for error in [
      targets::surface::SurfaceError::Lost,
      targets::surface::SurfaceError::Outdated,
    ] {
      let mut error = Some(error);
      let mut calls = Vec::new();
      let result = acquire_frame(|retry| {
        calls.push(retry);
        if let Some(error) = error.take() {
          return Err(RenderError::Surface(error));
        }
        return Ok(42);
      });
      assert_eq!(result.unwrap(), 42);
      assert_eq!(calls, [false, true]);
    }
    let mut calls = 0;
    assert!(acquire_frame::<()>(|_| {
      calls += 1;
      return Err(RenderError::Surface(targets::surface::SurfaceError::Lost));
    })
    .is_err());
    assert_eq!(calls, 2);
    assert!(acquire_frame::<()>(|retry| {
      assert!(!retry);
      return Err(RenderError::Configuration("no surface".into()));
    })
    .is_err());
  }

  /// Ensures the internal attachment predicate returns false when neither depth
  /// nor stencil operations are configured.
  #[test]
  fn has_depth_attachment_false_when_no_depth_or_stencil() {
    let has_attachment = RenderContext::has_depth_attachment(None, None);
    assert!(!has_attachment);
  }

  /// Ensures depth-only passes are recognized as having a depth/stencil
  /// attachment.
  #[test]
  fn has_depth_attachment_true_for_depth_only() {
    let depth_ops = Some(render_pass::DepthOperations::default());
    let has_attachment = RenderContext::has_depth_attachment(depth_ops, None);
    assert!(has_attachment);
  }

  /// Ensures stencil-only passes are recognized as having a depth/stencil
  /// attachment.
  #[test]
  fn has_depth_attachment_true_for_stencil_only() {
    let stencil_ops = Some(render_pass::StencilOperations::default());
    let has_attachment = RenderContext::has_depth_attachment(None, stencil_ops);
    assert!(has_attachment);
  }

  /// Ensures render context validation rejects references to missing pipelines
  /// with an actionable error.
  #[test]
  fn immediates_validate_pipeline_exists_rejects_unknown_pipeline() {
    let pipelines: Vec<RenderPipeline> = vec![];
    let err = RenderContext::validate_pipeline_exists(&pipelines, 7)
      .expect_err("must error");
    assert!(err.to_string().contains("Unknown pipeline 7"));
  }

  /// Exercises the core command encoding loop against a real device, covering
  /// common command variants (viewport/scissor/pipeline/bind group/draw).
  #[test]
  fn encode_active_render_pass_commands_executes_common_commands() {
    use lambda_platform::wgpu as platform;

    let instance = instance::InstanceBuilder::new()
      .with_label("lambda-render-mod-test-instance")
      .build();
    let Some(gpu) =
      gpu::create_test_gpu_with_instance(&instance, "lambda-render-mod-test")
    else {
      return;
    };

    let (vs, fs) = {
      let vert_path = format!(
        "{}/assets/shaders/triangle.vert",
        env!("CARGO_MANIFEST_DIR")
      );
      let frag_path = format!(
        "{}/assets/shaders/triangle.frag",
        env!("CARGO_MANIFEST_DIR")
      );
      let mut builder = shader::ShaderBuilder::new();
      let vs = builder.build(shader::VirtualShader::File {
        path: vert_path,
        kind: shader::ShaderKind::Vertex,
        name: "triangle-vert".to_string(),
        entry_point: "main".to_string(),
      });
      let fs = builder.build(shader::VirtualShader::File {
        path: frag_path,
        kind: shader::ShaderKind::Fragment,
        name: "triangle-frag".to_string(),
        entry_point: "main".to_string(),
      });
      (vs, fs)
    };

    let pass = render_pass::RenderPassBuilder::new()
      .with_label("lambda-mod-encode-pass")
      .build(
        &gpu,
        texture::TextureFormat::Rgba8Unorm,
        texture::DepthFormat::Depth24Plus,
      );

    let pipeline = pipeline::RenderPipelineBuilder::new()
      .with_label("lambda-mod-encode-pipeline")
      .build(
        &gpu,
        texture::TextureFormat::Rgba8Unorm,
        texture::DepthFormat::Depth24Plus,
        &pass,
        &vs,
        Some(&fs),
      );

    let uniform = buffer::BufferBuilder::new()
      .with_label("lambda-mod-uniform")
      .with_usage(buffer::Usage::UNIFORM)
      .with_properties(buffer::Properties::CPU_VISIBLE)
      .with_buffer_type(buffer::BufferType::Uniform)
      .build(&gpu, vec![0u32; 4])
      .expect("build uniform buffer");

    let layout = bind::BindGroupLayoutBuilder::new()
      .with_uniform(0, bind::BindingVisibility::VertexAndFragment)
      .build(&gpu);
    let group = bind::BindGroupBuilder::new()
      .with_label("lambda-mod-bind-group")
      .with_layout(&layout)
      .with_uniform(0, &uniform, 0, None)
      .build(&gpu);

    let index_buffer = buffer::BufferBuilder::new()
      .with_label("lambda-mod-index")
      .with_usage(buffer::Usage::INDEX)
      .with_properties(buffer::Properties::CPU_VISIBLE)
      .with_buffer_type(buffer::BufferType::Index)
      .build(&gpu, vec![0u16, 1u16, 2u16])
      .expect("build index buffer");

    let resolve =
      texture::TextureBuilder::new_2d(texture::TextureFormat::Rgba8Unorm)
        .with_size(4, 4)
        .for_render_target()
        .build(&gpu)
        .expect("build resolve texture");

    let mut platform_encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-mod-command-encoder"),
    );

    let mut attachments =
      color_attachments::RenderColorAttachments::for_offscreen_pass(
        pass.uses_color(),
        pass.sample_count(),
        None,
        resolve.view_ref(),
      );

    let mut rp_encoder = encoder::new_render_pass_encoder_for_tests(
      &mut platform_encoder,
      &pass,
      encoder::RenderPassDestinationInfo {
        size: [4, 4],
        color_format: Some(texture::TextureFormat::Rgba8Unorm),
        depth_format: None,
      },
      &mut attachments,
      None,
    );

    let initial_viewport = viewport::Viewport {
      x: 0,
      y: 0,
      width: 4,
      height: 4,
      min_depth: 0.0,
      max_depth: 1.0,
    };

    let render_pipelines = vec![pipeline];
    let bind_groups = vec![group];
    let buffers = vec![Rc::new(index_buffer)];
    let min_align = gpu.limit_min_uniform_buffer_offset_alignment();

    let commands = vec![
      RenderCommand::SetScissor {
        rect: (&initial_viewport).into(),
      },
      RenderCommand::SetViewport {
        viewport: initial_viewport.clone(),
      },
      RenderCommand::SetPipeline { pipeline: 0 },
      RenderCommand::SetBindGroup {
        set: 0,
        group: 0,
        dynamic_offsets: vec![],
      },
      RenderCommand::BindIndexBuffer {
        buffer: 0,
        format: command::IndexFormat::Uint16,
      },
      RenderCommand::Draw {
        vertices: 0..3,
        instances: 0..1,
      },
      RenderCommand::DrawIndexed {
        indices: 0..3,
        base_vertex: 0,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
    ];

    let mut iter = commands.into_iter();
    RenderContext::encode_active_render_pass_commands(
      &mut iter,
      &mut rp_encoder,
      "BeginRenderPass",
      &initial_viewport,
      PassResources {
        render_pipelines: &render_pipelines,
        bind_groups: &bind_groups,
        buffers: &buffers,
        alignment: min_align,
        #[cfg(feature = "text-rendering")]
        text: &Default::default(),
      },
    )
    .expect("encode commands");

    drop(rp_encoder);
    let buffer = platform_encoder.finish();
    gpu.submit(std::iter::once(buffer));
  }

  /// Ensures the command encoding loop rejects frames that omit an
  /// `EndRenderPass` terminator.
  #[test]
  fn encode_active_render_pass_commands_requires_end_render_pass() {
    use lambda_platform::wgpu as platform;

    let instance = instance::InstanceBuilder::new()
      .with_label("lambda-render-mod-test-instance-2")
      .build();
    let Some(gpu) =
      gpu::create_test_gpu_with_instance(&instance, "lambda-render-mod-test-2")
    else {
      return;
    };

    let pass = render_pass::RenderPassBuilder::new()
      .with_label("lambda-mod-missing-end-pass")
      .build(
        &gpu,
        texture::TextureFormat::Rgba8Unorm,
        texture::DepthFormat::Depth24Plus,
      );

    let resolve =
      texture::TextureBuilder::new_2d(texture::TextureFormat::Rgba8Unorm)
        .with_size(1, 1)
        .for_render_target()
        .build(&gpu)
        .expect("build resolve texture");

    let mut platform_encoder = platform::command::CommandEncoder::new(
      gpu.platform(),
      Some("lambda-mod-missing-end-encoder"),
    );

    let mut attachments =
      color_attachments::RenderColorAttachments::for_offscreen_pass(
        pass.uses_color(),
        pass.sample_count(),
        None,
        resolve.view_ref(),
      );

    let mut rp_encoder = encoder::new_render_pass_encoder_for_tests(
      &mut platform_encoder,
      &pass,
      encoder::RenderPassDestinationInfo {
        size: [1, 1],
        color_format: Some(texture::TextureFormat::Rgba8Unorm),
        depth_format: None,
      },
      &mut attachments,
      None,
    );

    let initial_viewport = viewport::Viewport {
      x: 0,
      y: 0,
      width: 1,
      height: 1,
      min_depth: 0.0,
      max_depth: 1.0,
    };

    let mut iter =
      vec![RenderCommand::SetStencilReference { reference: 1 }].into_iter();
    let err = RenderContext::encode_active_render_pass_commands(
      &mut iter,
      &mut rp_encoder,
      "BeginRenderPass",
      &initial_viewport,
      PassResources {
        render_pipelines: &[],
        bind_groups: &[],
        buffers: &[],
        alignment: gpu.limit_min_uniform_buffer_offset_alignment(),
        #[cfg(feature = "text-rendering")]
        text: &Default::default(),
      },
    )
    .expect_err("must require EndRenderPass");

    assert!(err.to_string().contains("EndRenderPass"));
  }

  /// Replay the same offscreen list twice. Only the detail capture should
  /// carry individual operations, all nested in the original named pass.
  ///
  /// # Arguments
  /// - `context` - Offscreen context used for both recordings.
  /// - `commands` - Identical workload replayed with and without detail.
  /// - `pipeline` - Pipeline identifier used by the test commands.
  /// - `viewport` - Viewport for the offscreen pass.
  ///
  /// # Panics
  /// If playback fails or the recorded operation names, ordering or nesting are
  /// incorrect.
  #[cfg(feature = "profiling-render-detail")]
  #[allow(deprecated)]
  fn check_render_detail(
    context: &mut RenderContext,
    commands: &[RenderCommand],
    pipeline: ResourceId,
    viewport: viewport::Viewport,
  ) {
    use lambda_platform::winit::EventLoopPolicy;
    use texture::{
      TextureBuilder,
      TextureFormat,
    };

    use crate::profiling::{
      ProfileStream,
      ProfilerBuilder,
      RuntimeFrame,
      SnapshotWindow,
    };

    let _reservation = crate::profiling::render::TEST_SESSION.lock().unwrap();
    let root = std::env::temp_dir()
      .join(format!("lambda-render-detail-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    // Skip the out-of-pass command used by the validation test.
    let mut sequence = commands[1..].to_vec();
    sequence.splice(
      sequence.len() - 2..sequence.len() - 2,
      [
        RenderCommand::Immediates {
          pipeline,
          offset: 0,
          bytes: vec![0; 4],
        },
        RenderCommand::SetViewport {
          viewport: viewport.clone(),
        },
        RenderCommand::SetScissor {
          rect: (&viewport).into(),
        },
        RenderCommand::SetViewportAndScissor {
          viewport: viewport.clone(),
        },
        RenderCommand::SetViewports {
          start_at: 0,
          viewports: vec![viewport.clone()],
        },
        RenderCommand::SetScissors {
          start_at: 0,
          viewports: vec![viewport],
        },
        RenderCommand::Draw {
          vertices: 0..3,
          instances: 0..3,
        },
      ],
    );

    for detail in [false, true] {
      let profiler = ProfilerBuilder::new()
        .with_output_directory(&root)
        .with_streams(&[ProfileStream::Render])
        .with_detail(if detail {
          &[ProfileStream::Render]
        } else {
          &[]
        })
        .build()
        .unwrap();
      let recording = profiler.start().unwrap();
      {
        let _frame =
          RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
        let _component =
          crate::profiling::render::component(Some(&profiler), 1);
        let _texture = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
          .with_size(1, 1)
          .with_data(&[0; 4])
          .build(context.gpu())
          .unwrap();
        assert!(!context.try_render(sequence.clone()).unwrap());
      }
      let directory = recording.stop().unwrap().wait().unwrap();
      let view = profiler.snapshot().unwrap();
      for (key, expected) in [
        ("render.attempts", 2.0),
        ("render.draws", 2.0),
        ("render.instances", 4.0),
      ] {
        assert_eq!(
          view.counter(key, SnapshotWindow::Cumulative).unwrap().value,
          expected,
          "{key}"
        );
      }
      let trace: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("trace.json")).unwrap(),
      )
      .unwrap();
      assert_eq!(trace["lambda"]["gaps"], serde_json::json!([]));
      let mut events = trace["traceEvents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
          let name = event["name"].as_str().unwrap();
          name.starts_with("render.command.")
            || name.starts_with("render.upload.")
            || name.starts_with("render.pass")
        })
        .collect::<Vec<_>>();
      if !detail {
        assert!(events.is_empty());
        continue;
      }
      events.sort_by_key(|event| event["lambda"]["scope"].as_u64().unwrap());
      let names: Vec<_> = events
        .iter()
        .map(|event| event["name"].as_str().unwrap())
        .collect();
      assert_eq!(
        names,
        [
          "render.upload.texture",
          "render.pass/lambda-e2e-pass",
          "render.command.set_viewport",
          "render.command.set_pipeline",
          "render.command.set_bind_group",
          "render.command.set_vertex_buffer",
          "render.command.set_index_buffer",
          "render.upload.immediates",
          "render.command.set_viewport",
          "render.command.set_scissor",
          "render.command.set_viewport_and_scissor",
          "render.command.set_viewport",
          "render.command.set_scissor",
          "render.command.draw",
          "render.command.draw_indexed",
        ]
      );
      for event in &events {
        assert_eq!(event["ph"], "X");
        assert_eq!(event["lambda"]["frame"], 1);
        assert_eq!(event["lambda"]["component"], 2);
      }
      for event in &events[2..] {
        assert_eq!(event["lambda"]["parent"], events[1]["lambda"]["scope"]);
      }
    }
    std::fs::remove_dir_all(root).unwrap();
    println!("Verified ordered render detail and matching draw totals");
  }

  /// Exercise real pass encoding with an empty list, a successful offscreen
  /// list with an empty draw, and a list discarded after its first draw.
  ///
  /// # Arguments
  /// - `context` - Context owning the test targets and resources.
  /// - `commands` - Reference commands used to exercise successful and failed
  ///   encoding.
  ///
  /// # Panics
  /// If recording fails or draw, instance and rejected list totals disagree.
  #[cfg(feature = "profiling-render")]
  fn check_render_profile(
    context: &mut RenderContext,
    commands: &[RenderCommand],
  ) {
    use crate::profiling::{
      ProfileStream,
      ProfilerBuilder,
      SnapshotWindow,
    };
    let _reservation = crate::profiling::render::TEST_SESSION.lock().unwrap();
    let root = std::env::temp_dir()
      .join(format!("lambda-render-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_streams(&[ProfileStream::Render])
      .with_render_error_tracking(cfg!(feature = "profiling-render-errors"))
      .build()
      .unwrap();
    let recording = profiler.start().unwrap();
    context.render(Vec::new());
    let mut valid = commands.to_vec();
    valid.insert(
      valid.len() - 1,
      RenderCommand::Draw {
        vertices: 0..3,
        instances: 0..0,
      },
    );
    context.try_render(valid).unwrap();

    let mut failed = commands.to_vec();
    failed.pop();
    // In a build with encoder validation, reject an out-of-range draw.
    // Otherwise use the missing pass terminator to discard the same list.
    let validation =
      cfg!(any(debug_assertions, feature = "render-validation-encoder"));
    if validation {
      failed.push(RenderCommand::DrawIndexed {
        indices: 0..u32::MAX,
        base_vertex: 0,
        instances: 0..9,
      });
      failed.push(RenderCommand::EndRenderPass);
    }
    assert!(context.try_render(failed).is_err());
    recording.stop().unwrap().wait().unwrap();
    let view = profiler.snapshot().unwrap();
    let window = SnapshotWindow::Cumulative;
    let counter = |name| view.counter(name, window).map(|entry| entry.value);
    assert_eq!(
      counter("render.attempts"),
      Some(if validation { 4.0 } else { 3.0 })
    );
    assert_eq!(
      counter("render.rejected"),
      Some(if validation { 1.0 } else { 0.0 })
    );
    assert_eq!(counter("render.skipped"), Some(1.0));
    assert_eq!(counter("render.encoded_draws"), Some(2.0));
    assert_eq!(counter("render.draws"), Some(1.0));
    assert_eq!(counter("render.instances"), Some(1.0));
    assert_eq!(counter("render.failed_lists"), Some(1.0));
    assert_eq!(view.scope("render.encode", window).unwrap().count, 2);
    assert_eq!(view.scope("render.submit", window).unwrap().count, 1);
    assert!(view.scope("render.acquire", window).is_none());
    assert!(view.scope("render.present", window).is_none());
    if cfg!(feature = "profiling-render-errors") {
      assert_eq!(counter("render.backend_checks"), Some(3.0));
      assert_eq!(counter("render.backend_errors"), Some(0.0));
    } else {
      assert!(counter("render.backend_checks").is_none());
    }
    std::fs::remove_dir_all(root).unwrap();
    println!("Verified offscreen counts with encoder validation {validation}");
  }

  /// End-to-end GPU test that renders into both "surface-style" and offscreen
  /// passes without requiring an actual window/surface.
  ///
  /// # Panics
  /// Fails on invalid resource bindings, incomplete immediate data, rejected
  /// submissions, mismatched profiling data or missed upload flushes.
  #[test]
  fn render_context_builder_renders_surface_and_offscreen_passes() {
    use std::num::NonZeroU64;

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
      command::{
        IndexFormat,
        RenderCommand,
      },
      encoder::CommandEncoder,
      instance::InstanceBuilder,
      pipeline::RenderPipelineBuilder,
      shader::{
        ShaderBuilder,
        ShaderKind,
        VirtualShader,
      },
      targets::offscreen::OffscreenTargetBuilder,
      texture::{
        DepthFormat,
        DepthTextureBuilder,
        TextureBuilder,
        TextureFormat,
        TextureUsages,
      },
      vertex::{
        ColorFormat,
        VertexAttribute,
        VertexElement,
      },
      viewport::ViewportBuilder,
    };

    /// Compile the vertex offset and uniform color stages for this pass.
    ///
    /// # Returns
    /// The vertex and fragment shaders sharing the test pipeline.
    ///
    /// # Panics
    /// Fails if either inline shader cannot compile.
    fn compile_shaders(
    ) -> (crate::render::shader::Shader, crate::render::shader::Shader) {
      let vs_source = r#"
        #version 450
        #extension GL_ARB_separate_shader_objects : enable

        layout(location = 0) in vec3 a_pos;

        layout(push_constant) uniform Immediates {
          vec4 offset;
        } data;

        void main() {
          gl_Position = vec4(a_pos + data.offset.xyz, 1.0);
        }
      "#;

      let fs_source = r#"
        #version 450
        #extension GL_ARB_separate_shader_objects : enable

        layout(set = 0, binding = 0) uniform ColorData {
          vec4 color;
        } u_color;

        layout(location = 0) out vec4 fragment_color;

        void main() {
          fragment_color = u_color.color;
        }
      "#;

      let mut builder = ShaderBuilder::new();
      let vs = builder.build(VirtualShader::Source {
        source: vs_source.to_string(),
        kind: ShaderKind::Vertex,
        name: "lambda-e2e-vert".to_string(),
        entry_point: "main".to_string(),
      });
      let fs = builder.build(VirtualShader::Source {
        source: fs_source.to_string(),
        kind: ShaderKind::Fragment,
        name: "lambda-e2e-frag".to_string(),
        entry_point: "main".to_string(),
      });
      return (vs, fs);
    }

    let instance = InstanceBuilder::new()
      .with_label("lambda-render-context-e2e-instance")
      .build();
    let Some(gpu) = gpu::create_test_gpu_with_instance(
      &instance,
      "lambda-render-context-e2e",
    ) else {
      return;
    };

    let config = targets::surface::SurfaceConfig {
      width: 64,
      height: 32,
      format: TextureFormat::Rgba8Unorm,
      present_mode: targets::surface::PresentMode::Fifo,
      usage: TextureUsages::RENDER_ATTACHMENT,
    };

    let depth_texture = DepthTextureBuilder::new()
      .with_size(64, 32)
      .with_format(DepthFormat::Depth32Float)
      .with_label("lambda-depth")
      .build(&gpu);

    let mut render_context = RenderContext {
      label: "lambda-render-context-e2e".to_string(),
      #[cfg(feature = "text-rendering")]
      text: Default::default(),
      instance,
      surface: None,
      gpu,
      config: config.clone(),
      texture_usage: config.usage,
      size: (64, 32),
      depth_texture: Some(depth_texture),
      depth_format: DepthFormat::Depth32Float,
      depth_sample_count: 1,
      msaa_color: None,
      msaa_sample_count: 1,
      offscreen_targets: vec![],
      render_passes: vec![],
      render_pipelines: vec![],
      bind_group_layouts: vec![],
      bind_groups: vec![],
      buffers: vec![],
      seen_error_messages: Default::default(),
    };

    assert_eq!(render_context.label(), "lambda-render-context-e2e");
    #[cfg(feature = "text-rendering")]
    assert!(render_context
      .text
      .prepare(render_context.gpu.platform().text_limits())
      .is_ok());
    assert_eq!(render_context.surface_size(), (64, 32));
    assert_eq!(render_context.surface_format(), TextureFormat::Rgba8Unorm);

    let msaa_samples = [4_u32, 2, 1]
      .into_iter()
      .find(|&count| {
        render_context.gpu().supports_sample_count_for_format(
          render_context.surface_format(),
          count,
        ) && render_context
          .gpu()
          .supports_sample_count_for_depth(DepthFormat::Depth32Float, count)
      })
      .unwrap_or(1);

    // Build an offscreen destination smaller than the headless surface.
    let offscreen = OffscreenTargetBuilder::new()
      .with_label("lambda-e2e-offscreen")
      .with_color(TextureFormat::Rgba8Unorm, 16, 16)
      .with_depth(DepthFormat::Depth24PlusStencil8)
      .with_multi_sample(1)
      .build(render_context.gpu())
      .expect("build offscreen target");
    let offscreen_id = render_context.attach_offscreen_target(offscreen);

    // Exercise error path for unknown ids.
    assert!(render_context
      .replace_offscreen_target(
        999,
        OffscreenTargetBuilder::new()
          .with_color(TextureFormat::Rgba8Unorm, 1, 1)
          .build(render_context.gpu())
          .expect("build replacement target"),
      )
      .is_err());

    // Create a pass that requests depth + stencil (single-sample for offscreen compatibility).
    let supported_samples = 1_u32;
    let pass = render_pass::RenderPassBuilder::new()
      .with_label("lambda-e2e-pass")
      .with_multi_sample(supported_samples)
      .with_depth()
      .with_stencil()
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        DepthFormat::Depth24PlusStencil8,
      );
    let pass_id = render_context.attach_render_pass(pass);

    // One dynamic uniform at set=0,binding=0.
    let layout = BindGroupLayoutBuilder::new()
      .with_label("lambda-e2e-bgl")
      .with_uniform_dynamic(0, BindingVisibility::Fragment)
      .build(render_context.gpu());
    let layout_id = render_context.attach_bind_group_layout(layout.clone());
    assert_eq!(layout_id, 0);

    let min_alignment =
      render_context.limit_min_uniform_buffer_offset_alignment() as usize;
    let ubo_byte_len = (min_alignment * 2).max(256);
    let ubo_u32_len = ubo_byte_len / std::mem::size_of::<u32>();
    let uniform = BufferBuilder::new()
      .with_label("lambda-e2e-uniform")
      .with_usage(Usage::UNIFORM)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Uniform)
      .build(render_context.gpu(), vec![0_u32; ubo_u32_len])
      .expect("build uniform buffer");

    let group = BindGroupBuilder::new()
      .with_label("lambda-e2e-bg")
      .with_layout(&layout)
      .with_uniform(0, &uniform, 0, Some(NonZeroU64::new(16).unwrap()))
      .build(render_context.gpu());
    let group_id = render_context.attach_bind_group(group.clone());
    assert_eq!(group_id, 0);

    assert!(render_context.replace_bind_group(999, group).is_err());

    // Vertex + index buffers for a simple triangle.
    let vertices: Vec<[f32; 3]> =
      vec![[0.0, -0.5, 0.0], [-0.5, 0.5, 0.0], [0.5, 0.5, 0.0]];
    let vertex_buffer = BufferBuilder::new()
      .with_label("lambda-e2e-vertex")
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Vertex)
      .build(render_context.gpu(), vertices)
      .expect("build vertex buffer");

    let vertices_msaa: Vec<[f32; 3]> =
      vec![[0.0, -0.5, 0.0], [-0.5, 0.5, 0.0], [0.5, 0.5, 0.0]];
    let vertex_buffer_msaa = BufferBuilder::new()
      .with_label("lambda-e2e-vertex-msaa")
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Vertex)
      .build(render_context.gpu(), vertices_msaa)
      .expect("build msaa vertex buffer");

    let indices: Vec<u16> = vec![0, 1, 2];
    let index_buffer = BufferBuilder::new()
      .with_label("lambda-e2e-index")
      .with_usage(Usage::INDEX)
      .with_properties(Properties::CPU_VISIBLE)
      .with_buffer_type(BufferType::Index)
      .build(render_context.gpu(), indices)
      .expect("build index buffer");
    let index_id = render_context.attach_buffer(index_buffer);

    let (vs, fs) = compile_shaders();

    let attributes = vec![VertexAttribute {
      location: 0,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 0,
      },
    }];

    let pipeline = RenderPipelineBuilder::new()
      .with_label("lambda-e2e-pipeline")
      .with_layouts(&[&layout])
      .with_immediate_data(16)
      .with_buffer(vertex_buffer, attributes.clone())
      .with_multi_sample(supported_samples)
      .with_depth_format(DepthFormat::Depth24PlusStencil8)
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        DepthFormat::Depth24PlusStencil8,
        render_context.get_render_pass(pass_id),
        &vs,
        Some(&fs),
      );
    let pipeline_id = render_context.attach_pipeline(pipeline);

    let viewport = ViewportBuilder::new().build(64, 32);
    let viewport_small = ViewportBuilder::new().build(16, 16);
    let viewport_offset =
      ViewportBuilder::new().with_coordinates(8, 8).build(8, 8);

    // Exercise encoding for a "surface" pass using an offscreen texture view.
    let resolve = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
      .with_size(64, 32)
      .for_render_target()
      .build(render_context.gpu())
      .expect("build resolve texture");
    let surface_view = resolve.view_ref();

    let dynamic_offset = min_alignment as u32;
    let mut encoder =
      CommandEncoder::new(&render_context, "lambda-e2e-encoder");

    let surface_pass_commands = vec![
      RenderCommand::SetScissor {
        rect: (&viewport_offset).into(),
      },
      RenderCommand::SetViewport {
        viewport: viewport_small.clone(),
      },
      RenderCommand::SetStencilReference { reference: 1 },
      RenderCommand::SetPipeline {
        pipeline: pipeline_id,
      },
      RenderCommand::SetBindGroup {
        set: 0,
        group: group_id,
        dynamic_offsets: vec![dynamic_offset],
      },
      RenderCommand::BindVertexBuffer {
        pipeline: pipeline_id,
        buffer: 0,
      },
      RenderCommand::BindIndexBuffer {
        buffer: index_id,
        format: IndexFormat::Uint16,
      },
      RenderCommand::Immediates {
        pipeline: pipeline_id,
        offset: 0,
        bytes: vec![0_u32; 4],
      },
      RenderCommand::DrawIndexed {
        indices: 0..3,
        base_vertex: 0,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
    ];
    let mut surface_pass_iter = surface_pass_commands.into_iter();
    render_context
      .encode_surface_render_pass(
        &mut encoder,
        &mut surface_pass_iter,
        pass_id,
        viewport.clone(),
        surface_view,
        "BeginRenderPass",
      )
      .expect("encode headless surface pass");

    // Exercise a partial position update through the command list. The
    // platform readback test checks the resulting layout transitions.
    let offscreen_commands = vec![
      RenderCommand::SetPipeline {
        pipeline: pipeline_id,
      },
      RenderCommand::Immediates {
        pipeline: pipeline_id,
        offset: 4,
        bytes: vec![0.125_f32.to_bits()],
      },
      RenderCommand::SetPipeline {
        pipeline: pipeline_id,
      },
      RenderCommand::SetBindGroup {
        set: 0,
        group: group_id,
        dynamic_offsets: vec![0],
      },
      RenderCommand::BindVertexBuffer {
        pipeline: pipeline_id,
        buffer: 0,
      },
      RenderCommand::BindIndexBuffer {
        buffer: index_id,
        format: IndexFormat::Uint16,
      },
      RenderCommand::DrawIndexed {
        indices: 0..3,
        base_vertex: 0,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
    ];
    let mut offscreen_iter = offscreen_commands.into_iter();
    render_context
      .encode_offscreen_render_pass(
        &mut encoder,
        &mut offscreen_iter,
        pass_id,
        viewport_small.clone(),
        offscreen_id,
      )
      .expect("encode offscreen pass");

    let initial = |view: &viewport::Viewport| {
      return [(Some(view.clone()), None), (None, Some(view.into()))];
    };
    let calls = encoder::SETTERS.take();
    assert_eq!(calls[..2], initial(&viewport));
    assert_eq!(calls[2], (None, Some((&viewport_offset).into())));
    assert_eq!(calls[3], (Some(viewport_small.clone()), None));
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[calls.len() - 2..], initial(&viewport_small));

    // A 17-pixel mapping and clip fit the surface but not the selected
    // target. Exercise pass start and subsequent updates independently.
    let wide = ViewportBuilder::new().build(17, 1);
    let depth = render_pass::RenderPassBuilder::new()
      .without_color()
      .with_depth()
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        DepthFormat::Depth24PlusStencil8,
      );
    let depth_id = render_context.attach_render_pass(depth);
    let clip = RenderCommand::SetScissor {
      rect: (&wide).into(),
    };
    for pass in [pass_id, depth_id] {
      let end = RenderCommand::EndRenderPass;
      for (view, changes) in [
        (&wide, vec![end.clone()]),
        (&viewport_small, vec![clip.clone(), end]),
      ] {
        let error = render_context
          .encode_offscreen_render_pass(
            &mut encoder,
            &mut changes.clone().into_iter(),
            pass,
            view.clone(),
            offscreen_id,
          )
          .unwrap_err();
        assert!(matches!(error, RenderError::Configuration(message)
          if message.contains("16x16") && message.contains("17")));
        encoder::SETTERS.take();
        render_context
          .encode_surface_render_pass(
            &mut encoder,
            &mut changes.into_iter(),
            pass,
            view.clone(),
            surface_view,
            "BeginRenderPass",
          )
          .unwrap();
        assert_eq!(encoder::SETTERS.take()[..2], initial(view));
      }
    }

    if msaa_samples > 1 {
      let pass_msaa = render_pass::RenderPassBuilder::new()
        .with_label("lambda-e2e-pass-msaa")
        .with_multi_sample(msaa_samples)
        .with_depth()
        .with_stencil()
        .build(
          render_context.gpu(),
          render_context.surface_format(),
          DepthFormat::Depth24PlusStencil8,
        );
      let pass_msaa_id = render_context.attach_render_pass(pass_msaa);

      let pipeline_msaa = RenderPipelineBuilder::new()
        .with_label("lambda-e2e-pipeline-msaa")
        .with_layouts(&[&layout])
        .with_immediate_data(16)
        .with_buffer(vertex_buffer_msaa, attributes)
        .with_multi_sample(msaa_samples)
        .with_depth_format(DepthFormat::Depth24PlusStencil8)
        .build(
          render_context.gpu(),
          render_context.surface_format(),
          DepthFormat::Depth24PlusStencil8,
          render_context.get_render_pass(pass_msaa_id),
          &vs,
          Some(&fs),
        );
      let pipeline_msaa_id = render_context.attach_pipeline(pipeline_msaa);

      let msaa_pass_commands = vec![
        RenderCommand::SetPipeline {
          pipeline: pipeline_msaa_id,
        },
        RenderCommand::SetBindGroup {
          set: 0,
          group: group_id,
          dynamic_offsets: vec![0],
        },
        RenderCommand::BindVertexBuffer {
          pipeline: pipeline_msaa_id,
          buffer: 0,
        },
        RenderCommand::BindIndexBuffer {
          buffer: index_id,
          format: IndexFormat::Uint16,
        },
        RenderCommand::DrawIndexed {
          indices: 0..3,
          base_vertex: 0,
          instances: 0..1,
        },
        RenderCommand::EndRenderPass,
      ];
      let mut msaa_iter = msaa_pass_commands.into_iter();
      render_context
        .encode_surface_render_pass(
          &mut encoder,
          &mut msaa_iter,
          pass_msaa_id,
          viewport.clone(),
          surface_view,
          "BeginRenderPass",
        )
        .expect("encode msaa surface pass");
      assert_eq!(encoder::SETTERS.take(), initial(&viewport));
    }

    encoder.finish(&render_context);

    // Cover headless `try_render` (offscreen-only) as well.
    let commands = vec![
      RenderCommand::SetPipeline {
        pipeline: pipeline_id,
      },
      RenderCommand::BeginRenderPassTo {
        render_pass: pass_id,
        viewport: viewport_small.clone(),
        destination: command::RenderDestination::Offscreen(offscreen_id),
      },
      RenderCommand::SetPipeline {
        pipeline: pipeline_id,
      },
      RenderCommand::SetBindGroup {
        set: 0,
        group: group_id,
        dynamic_offsets: vec![0],
      },
      RenderCommand::BindVertexBuffer {
        pipeline: pipeline_id,
        buffer: 0,
      },
      RenderCommand::BindIndexBuffer {
        buffer: index_id,
        format: IndexFormat::Uint16,
      },
      RenderCommand::DrawIndexed {
        indices: 0..3,
        base_vertex: 0,
        instances: 0..1,
      },
      RenderCommand::EndRenderPass,
    ];
    #[cfg(feature = "profiling-render")]
    check_render_profile(&mut render_context, &commands);
    #[cfg(feature = "profiling-render-detail")]
    check_render_detail(
      &mut render_context,
      &commands,
      pipeline_id,
      viewport_small.clone(),
    );
    // Replacing only the second attachment invalidates the recorded list.
    let target = |edge| {
      return OffscreenTargetBuilder::new()
        .with_color(TextureFormat::Rgba8Unorm, edge, edge)
        .with_depth(DepthFormat::Depth24PlusStencil8)
        .build(render_context.gpu())
        .unwrap();
    };
    let original = target(16);
    let smaller = target(8);
    let second = render_context.attach_offscreen_target(original);
    let pair = |edge| {
      let mut list = commands.clone();
      list.push(RenderCommand::BeginRenderPassTo {
        render_pass: pass_id,
        viewport: ViewportBuilder::new().build(edge, edge),
        destination: command::RenderDestination::Offscreen(second),
      });
      #[cfg(feature = "text-rendering")]
      list.push(RenderCommand::DrawText {
        batch: text::TextBatch::new(),
      });
      list.push(RenderCommand::EndRenderPass);
      return list;
    };
    let stale = pair(16);
    render_context
      .replace_offscreen_target(second, smaller)
      .unwrap();
    SUBMISSIONS.set(0);
    PRESENTATIONS.set(0);
    let Err(RenderError::Configuration(message)) =
      render_context.try_render(stale)
    else {
      panic!("expected a stale viewport error");
    };
    for part in ["BeginRenderPassTo", "16", "8x8", "fit"] {
      assert!(message.contains(part), "{message}");
    }
    assert_eq!((SUBMISSIONS.get(), PRESENTATIONS.get()), (0, 0));

    assert!(!render_context.try_render(pair(8)).unwrap());
    assert_eq!((SUBMISSIONS.get(), PRESENTATIONS.get()), (1, 0));

    // An upload needs exactly one handoff, even if rendering exits
    // before encoding a pass. Check both native upload entry points.
    let upload = |context: &RenderContext| {
      uniform.write_bytes(context.gpu(), 0, &[0; 16]);
    };
    let flush = |context: &RenderContext| {
      return context.gpu().platform().flush_pending_uploads();
    };
    upload(&render_context);
    assert!(flush(&render_context));
    assert!(!flush(&render_context));
    let _texture = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
      .with_size(1, 1)
      .with_data(&[0; 4])
      .build(render_context.gpu())
      .unwrap();
    assert!(flush(&render_context));

    upload(&render_context);
    assert!(!render_context.try_render(Vec::new()).unwrap());
    assert!(!flush(&render_context), "empty list retained uploads");

    let size = render_context.size;
    render_context.size = (0, 0);
    upload(&render_context);
    assert!(!render_context.try_render(commands.clone()).unwrap());
    assert!(!flush(&render_context), "zero size retained uploads");
    render_context.size = size;

    let mut incomplete = commands.clone();
    incomplete.pop();
    upload(&render_context);
    assert!(render_context.try_render(incomplete).is_err());
    assert!(!flush(&render_context), "encoding error retained uploads");

    upload(&render_context);
    assert!(!render_context
      .try_render(commands)
      .expect("headless rendering should support offscreen passes"));
    assert!(!flush(&render_context), "offscreen pass left uploads");

    upload(&render_context);
    let err = render_context
      .try_render(vec![RenderCommand::BeginRenderPassTo {
        render_pass: pass_id,
        viewport: viewport.clone(),
        destination: command::RenderDestination::Surface,
      }])
      .expect_err("surface passes require an attached surface");
    assert!(matches!(
      err,
      RenderError::Configuration(msg) if msg.contains("No surface")
    ));

    assert!(
      !flush(&render_context),
      "acquisition error retained uploads"
    );

    // Cover offscreen configuration error paths.
    let mismatch_samples = [4_u32, 2]
      .into_iter()
      .find(|&count| {
        render_context
          .gpu()
          .supports_sample_count_for_format(TextureFormat::Rgba8Unorm, count)
      })
      .unwrap_or(1);
    if mismatch_samples != 1 {
      let mismatch_pass = render_pass::RenderPassBuilder::new()
        .with_label("lambda-e2e-mismatch-pass")
        .with_multi_sample(mismatch_samples)
        .build(
          render_context.gpu(),
          TextureFormat::Rgba8Unorm,
          DepthFormat::Depth24Plus,
        );
      let mismatch_pass_id = render_context.attach_render_pass(mismatch_pass);
      let mut mismatch_iter = vec![RenderCommand::EndRenderPass].into_iter();
      let mut mismatch_encoder =
        CommandEncoder::new(&render_context, "lambda-e2e-mismatch-encoder");
      let mismatch_err = render_context
        .encode_offscreen_render_pass(
          &mut mismatch_encoder,
          &mut mismatch_iter,
          mismatch_pass_id,
          viewport.clone(),
          offscreen_id,
        )
        .expect_err("mismatched pass/target sample counts must error");
      assert!(matches!(
        mismatch_err,
        RenderError::Configuration(msg) if msg.contains("sample_count")
      ));
    }

    let target_no_depth = OffscreenTargetBuilder::new()
      .with_label("lambda-e2e-offscreen-no-depth")
      .with_color(TextureFormat::Rgba8Unorm, 8, 8)
      .build(render_context.gpu())
      .expect("build offscreen target without depth");
    let target_no_depth_id =
      render_context.attach_offscreen_target(target_no_depth);
    let mut no_depth_iter = vec![RenderCommand::EndRenderPass].into_iter();
    let mut no_depth_encoder =
      CommandEncoder::new(&render_context, "lambda-e2e-no-depth-encoder");
    let no_depth_err = render_context
      .encode_offscreen_render_pass(
        &mut no_depth_encoder,
        &mut no_depth_iter,
        pass_id,
        viewport.clone(),
        target_no_depth_id,
      )
      .expect_err(
        "pass with depth/stencil must require a target depth attachment",
      );
    assert!(matches!(
      no_depth_err,
      RenderError::Configuration(msg) if msg.contains("no depth attachment")
    ));

    let target_no_stencil = OffscreenTargetBuilder::new()
      .with_label("lambda-e2e-offscreen-no-stencil")
      .with_color(TextureFormat::Rgba8Unorm, 8, 8)
      .with_depth(DepthFormat::Depth24Plus)
      .build(render_context.gpu())
      .expect("build offscreen target without stencil");
    let target_no_stencil_id =
      render_context.attach_offscreen_target(target_no_stencil);
    let stencil_pass = render_pass::RenderPassBuilder::new()
      .with_label("lambda-e2e-stencil-pass")
      .with_stencil()
      .build(
        render_context.gpu(),
        TextureFormat::Rgba8Unorm,
        DepthFormat::Depth24Plus,
      );
    let stencil_pass_id = render_context.attach_render_pass(stencil_pass);
    let mut stencil_iter = vec![RenderCommand::EndRenderPass].into_iter();
    let mut stencil_encoder =
      CommandEncoder::new(&render_context, "lambda-e2e-stencil-encoder");
    let stencil_err = render_context
      .encode_offscreen_render_pass(
        &mut stencil_encoder,
        &mut stencil_iter,
        stencil_pass_id,
        viewport.clone(),
        target_no_stencil_id,
      )
      .expect_err("stencil pass must require stencil-capable depth format");
    assert!(matches!(
      stencil_err,
      RenderError::Configuration(msg) if msg.contains("stencil")
    ));

    // Resize exercises headless depth/MSAA rebuild paths without touching a surface.
    render_context.resize(32, 32);
    assert_eq!(render_context.surface_size(), (32, 32));
  }

  #[test]
  fn present_mode_defaults_to_window_vsync_true() {
    let mode = resolve_surface_present_mode(None, true);
    assert_eq!(mode, targets::surface::PresentMode::Fifo);
  }

  #[test]
  fn present_mode_defaults_to_window_vsync_false() {
    let mode = resolve_surface_present_mode(None, false);
    assert_eq!(mode, targets::surface::PresentMode::Immediate);
  }

  #[test]
  fn present_mode_builder_override_wins_over_window_setting() {
    let mode = resolve_surface_present_mode(Some(PresentMode::Vsync), false);
    assert_eq!(mode, targets::surface::PresentMode::Fifo);
  }
}
