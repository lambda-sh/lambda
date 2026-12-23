use super::{
  gpu::Gpu,
  instance::Instance,
  texture::{
    TextureFormat,
    TextureUsages,
  },
};
use crate::winit::WindowHandle;

/// Present modes supported by the surface.
///
/// This wrapper hides the underlying `wgpu` type from higher layers while
/// preserving the same semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentMode {
  /// Vsync enabled; frames wait for vertical blanking interval.
  Fifo,
  /// Vsync with relaxed timing; may tear if frames miss the interval.
  FifoRelaxed,
  /// No Vsync; immediate presentation (may tear).
  Immediate,
  /// Triple-buffered presentation when supported.
  Mailbox,
  /// Automatic Vsync selection by the platform.
  AutoVsync,
  /// Automatic non-Vsync selection by the platform.
  AutoNoVsync,
}

impl PresentMode {
  pub(crate) fn to_wgpu(self) -> wgpu::PresentMode {
    return match self {
      PresentMode::Fifo => wgpu::PresentMode::Fifo,
      PresentMode::FifoRelaxed => wgpu::PresentMode::FifoRelaxed,
      PresentMode::Immediate => wgpu::PresentMode::Immediate,
      PresentMode::Mailbox => wgpu::PresentMode::Mailbox,
      PresentMode::AutoVsync => wgpu::PresentMode::AutoVsync,
      PresentMode::AutoNoVsync => wgpu::PresentMode::AutoNoVsync,
    };
  }

  pub(crate) fn from_wgpu(mode: wgpu::PresentMode) -> Self {
    return match mode {
      wgpu::PresentMode::Fifo => PresentMode::Fifo,
      wgpu::PresentMode::FifoRelaxed => PresentMode::FifoRelaxed,
      wgpu::PresentMode::Immediate => PresentMode::Immediate,
      wgpu::PresentMode::Mailbox => PresentMode::Mailbox,
      wgpu::PresentMode::AutoVsync => PresentMode::AutoVsync,
      wgpu::PresentMode::AutoNoVsync => PresentMode::AutoNoVsync,
    };
  }
}

/// Public, engine-facing surface configuration that avoids exposing `wgpu`.
#[derive(Clone, Debug)]
pub struct SurfaceConfig {
  pub width: u32,
  pub height: u32,
  pub format: TextureFormat,
  pub present_mode: PresentMode,
  pub usage: TextureUsages,
  pub view_formats: Vec<TextureFormat>,
}

impl SurfaceConfig {
  pub(crate) fn from_wgpu(config: &wgpu::SurfaceConfiguration) -> Self {
    return SurfaceConfig {
      width: config.width,
      height: config.height,
      format: TextureFormat::from_wgpu(config.format),
      present_mode: PresentMode::from_wgpu(config.present_mode),
      usage: TextureUsages::from_wgpu(config.usage),
      view_formats: config
        .view_formats
        .iter()
        .copied()
        .map(TextureFormat::from_wgpu)
        .collect(),
    };
  }
}

/// Error wrapper for surface acquisition and presentation errors.
#[derive(Clone, Debug)]
pub enum SurfaceError {
  /// The surface has been lost and must be recreated.
  Lost,
  /// The surface configuration is outdated and must be reconfigured.
  Outdated,
  /// Out of memory.
  OutOfMemory,
  /// Timed out waiting for a frame.
  Timeout,
  /// The window is occluded and cannot currently present.
  Occluded,
  /// Surface acquisition triggered a validation error.
  Validation,
  /// Other/unclassified error (opaque).
  Other(String),
}

/// Builder for creating a `Surface` bound to a `winit` window.
#[derive(Debug, Clone)]
pub struct SurfaceBuilder {
  label: Option<String>,
}

impl SurfaceBuilder {
  /// Create a builder with no label.
  pub fn new() -> Self {
    Self { label: None }
  }

  /// Attach a human-readable label for debugging/profiling.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    self
  }

  /// Create a surface that keeps its own reference to the native window.
  ///
  /// # Arguments
  /// - `instance` - Graphics instance owning the presentation backend.
  /// - `window` - Native window whose display handles back this surface.
  ///
  /// # Returns
  /// A surface that can safely outlive the borrowed window wrapper.
  ///
  /// # Errors
  /// Reports failure to create a surface for the display or window.
  pub fn build(
    self,
    instance: &Instance,
    window: &WindowHandle,
  ) -> Result<Surface<'static>, CreateSurfaceError> {
    let surface = instance
      .raw()
      .create_surface(window.window_handle.clone())
      .map_err(CreateSurfaceError::from)?;

    return Ok(Surface {
      label: self.label.unwrap_or_else(|| "Lambda Surface".to_string()),
      surface,
      instance: instance.raw().clone(),
      window: window.window_handle.clone(),
      lost: false,
      queue: None,
      configuration: None,
      format: None,
    });
  }
}

impl Default for SurfaceBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

/// Opaque error returned when surface creation fails.
#[derive(Debug)]
pub struct CreateSurfaceError;

impl From<wgpu::CreateSurfaceError> for CreateSurfaceError {
  fn from(_: wgpu::CreateSurfaceError) -> Self {
    return CreateSurfaceError;
  }
}

/// Presentation surface wrapper with cached configuration and format.
#[derive(Debug)]
pub struct Surface<'window> {
  /// Name used in diagnostics.
  label: String,
  /// Presentation target associated with the native window.
  surface: wgpu::Surface<'window>,
  /// Original instance used to recreate a lost surface.
  instance: wgpu::Instance,
  /// Window kept alive while replacing a lost surface.
  window: std::sync::Arc<winit::window::Window>,
  /// True after acquisition reports loss and until reconfiguration.
  lost: bool,
  /// Queue associated with the device used for the last configuration.
  queue: Option<wgpu::Queue>,
  /// Last successful configuration, reused on resize.
  configuration: Option<SurfaceConfig>,
  /// Selected color format after configuration.
  format: Option<TextureFormat>,
}

impl<'window> Surface<'window> {
  /// Immutable label used for debugging.
  pub fn label(&self) -> &str {
    &self.label
  }

  /// Borrow the raw `wgpu::Surface` (crate visibility only).
  pub(crate) fn surface(&self) -> &wgpu::Surface<'window> {
    &self.surface
  }

  /// Current configuration, if the surface has been configured.
  pub fn configuration(&self) -> Option<&SurfaceConfig> {
    return self.configuration.as_ref();
  }

  /// Preferred surface format if known (set during configuration).
  pub fn format(&self) -> Option<TextureFormat> {
    return self.format;
  }

  /// Configure presentation and retain the corresponding submission queue.
  ///
  /// # Arguments
  /// - `gpu` - Device and queue used to render the acquired frames.
  /// - `config` - Supported presentation settings for a nonzero drawable.
  fn configure_raw(&mut self, gpu: &Gpu, config: &wgpu::SurfaceConfiguration) {
    self.surface.configure(gpu.device(), config);
    self.queue = Some(gpu.queue().clone());
    self.configuration = Some(SurfaceConfig::from_wgpu(config));
    self.format = Some(TextureFormat::from_wgpu(config.format));
  }

  /// Configure or restore the surface using supported presentation settings.
  ///
  /// # Arguments
  /// - `gpu` - Device used for both rendering and presentation.
  /// - `size` - Width and height in physical pixels, each clamped to one.
  /// - `present_mode` - Preferred mode with a supported fallback.
  /// - `usage` - Requested flags with a render attachment fallback.
  ///
  /// # Returns
  /// Success after configuring the surface and caching its settings.
  ///
  /// # Errors
  /// Reports surface recreation and adapter compatibility failures.
  ///
  /// # Panics
  /// The backend rejects reconfiguration while a frame is still acquired.
  pub fn configure_with_defaults(
    &mut self,
    gpu: &Gpu,
    size: (u32, u32),
    present_mode: PresentMode,
    usage: TextureUsages,
  ) -> Result<(), String> {
    if self.lost {
      self.surface = self
        .instance
        .create_surface(self.window.clone())
        .map_err(|error| format!("Failed to recreate lost surface: {error}"))?;
      self.queue = None;
      self.lost = false;
    }

    let width = size.0.max(1);
    let height = size.1.max(1);

    let mut config = self
      .surface
      .get_default_config(gpu.adapter(), width, height)
      .ok_or_else(|| "Surface not supported by adapter".to_string())?;

    let capabilities = self.surface.get_capabilities(gpu.adapter());

    config.format = capabilities
      .formats
      .iter()
      .copied()
      .find(|format| format.has_srgb_suffix())
      .unwrap_or(config.format);

    let requested_present_mode = present_mode.to_wgpu();
    config.present_mode = select_present_mode(
      requested_present_mode,
      capabilities.present_modes.as_slice(),
    );

    if capabilities.usages.contains(usage.to_wgpu()) {
      config.usage = usage.to_wgpu();
    } else {
      config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    }

    if config.view_formats.is_empty() && !config.format.has_srgb_suffix() {
      config.view_formats.push(config.format.add_srgb_suffix());
    }

    self.configure_raw(gpu, &config);
    return Ok(());
  }

  /// Resize the surface while preserving present mode and usage when possible.
  pub fn resize(&mut self, gpu: &Gpu, size: (u32, u32)) -> Result<(), String> {
    let present_mode = self
      .configuration
      .as_ref()
      .map(|config| config.present_mode)
      .unwrap_or(PresentMode::Fifo);
    let usage = self
      .configuration
      .as_ref()
      .map(|config| config.usage)
      .unwrap_or(TextureUsages::RENDER_ATTACHMENT);

    return self.configure_with_defaults(gpu, size, present_mode, usage);
  }

  /// Acquire the next swapchain texture and a default view.
  ///
  /// # Returns
  /// An owned frame that presents through the configuring device's queue.
  ///
  /// # Errors
  /// Reports an unconfigured target or the underlying acquisition failure.
  pub fn acquire_next_frame(&mut self) -> Result<Frame, SurfaceError> {
    if self.lost {
      return Err(SurfaceError::Lost);
    }
    let queue = self.queue.as_ref().ok_or_else(|| {
      return SurfaceError::Other(
        "Configure the surface before acquisition".into(),
      );
    })?;
    let (texture, suboptimal) = match self.surface.get_current_texture() {
      wgpu::CurrentSurfaceTexture::Success(texture) => (texture, false),
      wgpu::CurrentSurfaceTexture::Suboptimal(texture) => (texture, true),
      wgpu::CurrentSurfaceTexture::Timeout => {
        return Err(SurfaceError::Timeout);
      }
      wgpu::CurrentSurfaceTexture::Outdated => {
        return Err(SurfaceError::Outdated);
      }
      wgpu::CurrentSurfaceTexture::Lost => {
        self.lost = true;
        return Err(SurfaceError::Lost);
      }
      wgpu::CurrentSurfaceTexture::Occluded => {
        return Err(SurfaceError::Occluded);
      }
      wgpu::CurrentSurfaceTexture::Validation => {
        return Err(SurfaceError::Validation);
      }
    };
    let view = texture
      .texture
      .create_view(&wgpu::TextureViewDescriptor::default());

    return Ok(Frame {
      queue: queue.clone(),
      texture,
      view,
      suboptimal,
    });
  }
}

fn select_present_mode(
  requested: wgpu::PresentMode,
  available: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
  if available.contains(&requested) {
    return requested;
  }

  // Note on ordering:
  // - When callers request non-vsync (Immediate/AutoNoVsync), prefer true
  //   non-vsync modes (Immediate, AutoNoVsync) over low-latency vsync modes
  //   (Mailbox). Mailbox still synchronizes presentation to refresh and can
  //   appear "vsync-like" to users who disable vsync expecting uncapped loops.
  let candidates: &[wgpu::PresentMode] = match requested {
    wgpu::PresentMode::Immediate => &[
      wgpu::PresentMode::Immediate,
      wgpu::PresentMode::AutoNoVsync,
      wgpu::PresentMode::Mailbox,
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::AutoVsync,
    ],
    wgpu::PresentMode::AutoNoVsync => &[
      wgpu::PresentMode::AutoNoVsync,
      wgpu::PresentMode::Immediate,
      wgpu::PresentMode::Mailbox,
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::AutoVsync,
    ],
    wgpu::PresentMode::Mailbox => &[
      wgpu::PresentMode::Mailbox,
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::AutoVsync,
    ],
    wgpu::PresentMode::FifoRelaxed => &[
      wgpu::PresentMode::FifoRelaxed,
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::AutoVsync,
    ],
    wgpu::PresentMode::AutoVsync => &[
      wgpu::PresentMode::AutoVsync,
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::FifoRelaxed,
      wgpu::PresentMode::Mailbox,
      wgpu::PresentMode::Immediate,
      wgpu::PresentMode::AutoNoVsync,
    ],
    wgpu::PresentMode::Fifo => &[
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::AutoVsync,
      wgpu::PresentMode::FifoRelaxed,
      wgpu::PresentMode::Mailbox,
      wgpu::PresentMode::Immediate,
      wgpu::PresentMode::AutoNoVsync,
    ],
  };

  for candidate in candidates {
    if available.contains(candidate) {
      return *candidate;
    }
  }

  return available
    .first()
    .copied()
    .unwrap_or(wgpu::PresentMode::Fifo);
}

/// A single acquired frame and its default `TextureView`.
#[derive(Debug)]
pub struct Frame {
  /// Queue that owns the commands targeting this frame.
  queue: wgpu::Queue,
  /// Acquired texture consumed by presentation.
  texture: wgpu::SurfaceTexture,
  /// Default view borrowed by the frame's render passes.
  view: wgpu::TextureView,
  /// True if the frame is usable but no longer matches the surface exactly.
  suboptimal: bool,
}

/// Borrowed reference to a texture view used for render passes.
#[derive(Clone, Copy)]
pub struct TextureViewRef<'a> {
  pub(crate) raw: &'a wgpu::TextureView,
}

impl Frame {
  /// Borrow the default view for rendering.
  pub fn texture_view(&self) -> TextureViewRef<'_> {
    return TextureViewRef { raw: &self.view };
  }

  /// Whether this frame was acquired in a suboptimal surface state.
  pub fn is_suboptimal(&self) -> bool {
    return self.suboptimal;
  }

  /// Present the frame to the swapchain.
  pub fn present(self) {
    self.queue.present(self.texture);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn select_present_mode_prefers_requested() {
    let available = &[wgpu::PresentMode::Fifo, wgpu::PresentMode::Immediate];
    let selected = select_present_mode(wgpu::PresentMode::Immediate, available);
    assert_eq!(selected, wgpu::PresentMode::Immediate);
  }

  #[test]
  fn select_present_mode_falls_back_from_immediate_to_mailbox() {
    let available = &[wgpu::PresentMode::Fifo, wgpu::PresentMode::Mailbox];
    let selected = select_present_mode(wgpu::PresentMode::Immediate, available);
    assert_eq!(selected, wgpu::PresentMode::Mailbox);
  }

  #[test]
  fn select_present_mode_falls_back_from_mailbox_to_fifo() {
    let available = &[wgpu::PresentMode::Fifo, wgpu::PresentMode::Immediate];
    let selected = select_present_mode(wgpu::PresentMode::Mailbox, available);
    assert_eq!(selected, wgpu::PresentMode::Fifo);
  }

  #[test]
  fn select_present_mode_uses_auto_no_vsync_when_available() {
    let available = &[wgpu::PresentMode::AutoNoVsync, wgpu::PresentMode::Fifo];
    let selected = select_present_mode(wgpu::PresentMode::Immediate, available);
    assert_eq!(selected, wgpu::PresentMode::AutoNoVsync);
  }

  #[test]
  fn select_present_mode_prefers_auto_no_vsync_over_mailbox_for_immediate_request(
  ) {
    let available = &[
      wgpu::PresentMode::Mailbox,
      wgpu::PresentMode::AutoNoVsync,
      wgpu::PresentMode::Fifo,
    ];
    let selected = select_present_mode(wgpu::PresentMode::Immediate, available);
    assert_eq!(selected, wgpu::PresentMode::AutoNoVsync);
  }

  #[test]
  fn select_present_mode_prefers_auto_no_vsync_when_requested() {
    let available = &[
      wgpu::PresentMode::Immediate,
      wgpu::PresentMode::AutoNoVsync,
      wgpu::PresentMode::Fifo,
    ];
    let selected =
      select_present_mode(wgpu::PresentMode::AutoNoVsync, available);
    assert_eq!(selected, wgpu::PresentMode::AutoNoVsync);
  }

  #[test]
  fn select_present_mode_prefers_auto_vsync_when_requested() {
    let available = &[
      wgpu::PresentMode::Fifo,
      wgpu::PresentMode::AutoVsync,
      wgpu::PresentMode::Immediate,
    ];
    let selected = select_present_mode(wgpu::PresentMode::AutoVsync, available);
    assert_eq!(selected, wgpu::PresentMode::AutoVsync);
  }
}
