//! Texture and sampler enums and mappings for the platform layer.
//!
//! This module defines stable enums for texture formats, dimensions, view
//! dimensions, filtering, and addressing. It provides explicit mappings to the
//! underlying `wgpu` types and basic helpers such as bytes‑per‑pixel.

use wgpu;

use crate::wgpu::gpu::Gpu;

/// Wrapper for texture usage flags.
///
/// This abstraction hides `wgpu::TextureUsages` from higher layers while
/// preserving bitwise-OR composition for combining flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureUsages(wgpu::TextureUsages);

impl TextureUsages {
  /// Render attachment usage.
  pub const RENDER_ATTACHMENT: TextureUsages =
    TextureUsages(wgpu::TextureUsages::RENDER_ATTACHMENT);
  /// Texture binding usage.
  pub const TEXTURE_BINDING: TextureUsages =
    TextureUsages(wgpu::TextureUsages::TEXTURE_BINDING);
  /// Copy destination usage.
  pub const COPY_DST: TextureUsages =
    TextureUsages(wgpu::TextureUsages::COPY_DST);
  /// Copy source usage.
  pub const COPY_SRC: TextureUsages =
    TextureUsages(wgpu::TextureUsages::COPY_SRC);

  /// Create an empty flags set.
  pub const fn empty() -> Self {
    return TextureUsages(wgpu::TextureUsages::empty());
  }

  pub(crate) fn to_wgpu(self) -> wgpu::TextureUsages {
    return self.0;
  }

  pub(crate) fn from_wgpu(flags: wgpu::TextureUsages) -> Self {
    return TextureUsages(flags);
  }

  /// Check whether this flags set contains another set.
  pub fn contains(self, other: TextureUsages) -> bool {
    return self.0.contains(other.0);
  }
}

impl std::ops::BitOr for TextureUsages {
  type Output = TextureUsages;

  fn bitor(self, rhs: TextureUsages) -> TextureUsages {
    return TextureUsages(self.0 | rhs.0);
  }
}

impl std::ops::BitOrAssign for TextureUsages {
  fn bitor_assign(&mut self, rhs: TextureUsages) {
    self.0 |= rhs.0;
  }
}

#[derive(Debug)]
/// Errors returned when building a texture or preparing its initial upload.
pub enum TextureBuildError {
  /// Width or height is zero or exceeds device limits.
  InvalidDimensions { width: u32, height: u32 },
  /// Provided data length does not match expected tightly packed size.
  DataLengthMismatch { expected: usize, actual: usize },
  /// Internal arithmetic overflow while computing sizes or paddings.
  Overflow,
  /// The texture format does not support bytes_per_pixel calculation.
  UnsupportedFormat,
}

/// Align `value` up to the next multiple of `alignment`.
///
/// The initial upload path pads rows to the portable buffer-copy pitch.
/// Direct queue writes can also accept tightly packed rows.
///
/// # Arguments
/// - `value` - Row length in bytes with room for the alignment adjustment.
/// - `alignment` - Nonzero power of two in bytes.
///
/// # Returns
/// The smallest aligned length at least as large as `value`.
///
/// # Panics
/// Debug builds detect arithmetic overflow if the preconditions fail.
fn align_up(value: u32, alignment: u32) -> u32 {
  let mask = alignment - 1;
  return (value + mask) & !mask;
}

/// Filter function used for sampling.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum FilterMode {
  Nearest,
  Linear,
}

impl FilterMode {
  pub(crate) fn to_wgpu(self) -> wgpu::FilterMode {
    return match self {
      FilterMode::Nearest => wgpu::FilterMode::Nearest,
      FilterMode::Linear => wgpu::FilterMode::Linear,
    };
  }

  pub(crate) fn to_wgpu_mipmap(self) -> wgpu::MipmapFilterMode {
    return match self {
      FilterMode::Nearest => wgpu::MipmapFilterMode::Nearest,
      FilterMode::Linear => wgpu::MipmapFilterMode::Linear,
    };
  }
}

/// Texture addressing mode when sampling outside the `[0, 1]` range.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum AddressMode {
  ClampToEdge,
  Repeat,
  MirrorRepeat,
}

impl AddressMode {
  pub(crate) fn to_wgpu(self) -> wgpu::AddressMode {
    return match self {
      AddressMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
      AddressMode::Repeat => wgpu::AddressMode::Repeat,
      AddressMode::MirrorRepeat => wgpu::AddressMode::MirrorRepeat,
    };
  }
}

/// Unified texture format wrapper.
///
/// This abstraction wraps `wgpu::TextureFormat` to hide the underlying graphics
/// API from higher layers. Common formats are exposed as associated constants.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct TextureFormat(wgpu::TextureFormat);

impl TextureFormat {
  // -------------------------------------------------------------------------
  // Common color formats
  // -------------------------------------------------------------------------

  /// 8-bit RGBA, linear (non-sRGB).
  pub const RGBA8_UNORM: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Rgba8Unorm);
  /// 8-bit RGBA, sRGB encoded.
  pub const RGBA8_UNORM_SRGB: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Rgba8UnormSrgb);
  /// 8-bit BGRA, linear (non-sRGB). Common swapchain format.
  pub const BGRA8_UNORM: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Bgra8Unorm);
  /// 8-bit BGRA, sRGB encoded. Common swapchain format.
  pub const BGRA8_UNORM_SRGB: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Bgra8UnormSrgb);

  // -------------------------------------------------------------------------
  // Depth/stencil formats
  // -------------------------------------------------------------------------

  /// 32-bit floating point depth.
  pub const DEPTH32_FLOAT: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Depth32Float);
  /// 24-bit depth (platform may choose precision).
  pub const DEPTH24_PLUS: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Depth24Plus);
  /// 24-bit depth + 8-bit stencil.
  pub const DEPTH24_PLUS_STENCIL8: TextureFormat =
    TextureFormat(wgpu::TextureFormat::Depth24PlusStencil8);

  // -------------------------------------------------------------------------
  // Conversions
  // -------------------------------------------------------------------------

  pub(crate) fn to_wgpu(self) -> wgpu::TextureFormat {
    return self.0;
  }

  pub(crate) fn from_wgpu(fmt: wgpu::TextureFormat) -> Self {
    return TextureFormat(fmt);
  }

  // -------------------------------------------------------------------------
  // Format queries
  // -------------------------------------------------------------------------

  /// Check the transfer function of this texture format.
  ///
  /// # Returns
  /// True if the format has an sRGB suffix, false otherwise.
  pub fn is_srgb(self) -> bool {
    return self.0.has_srgb_suffix();
  }

  /// Return the sRGB variant of the format when applicable.
  pub fn add_srgb_suffix(self) -> Self {
    return TextureFormat(self.0.add_srgb_suffix());
  }

  /// Number of bytes per pixel for common formats.
  ///
  /// Returns `None` for compressed or exotic formats where a simple
  /// bytes-per-pixel value is not applicable.
  pub fn bytes_per_pixel(self) -> Option<u32> {
    return match self.0 {
      wgpu::TextureFormat::Rgba8Unorm
      | wgpu::TextureFormat::Rgba8UnormSrgb
      | wgpu::TextureFormat::Bgra8Unorm
      | wgpu::TextureFormat::Bgra8UnormSrgb => Some(4),
      wgpu::TextureFormat::Depth32Float => Some(4),
      wgpu::TextureFormat::Depth24Plus => Some(4),
      wgpu::TextureFormat::Depth24PlusStencil8 => Some(4),
      _ => None,
    };
  }
}

/// Depth/stencil texture formats supported for render attachments.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum DepthFormat {
  Depth32Float,
  Depth24Plus,
  Depth24PlusStencil8,
}

impl DepthFormat {
  pub(crate) fn to_wgpu(self) -> wgpu::TextureFormat {
    return match self {
      DepthFormat::Depth32Float => wgpu::TextureFormat::Depth32Float,
      DepthFormat::Depth24Plus => wgpu::TextureFormat::Depth24Plus,
      DepthFormat::Depth24PlusStencil8 => {
        wgpu::TextureFormat::Depth24PlusStencil8
      }
    };
  }
}

#[derive(Debug)]
/// Wrapper for a depth (and optional stencil) texture used as a render attachment.
pub struct DepthTexture {
  pub(crate) raw: wgpu::Texture,
  pub(crate) view: wgpu::TextureView,
  pub(crate) label: Option<String>,
  pub(crate) format: DepthFormat,
}

impl DepthTexture {
  /// Borrow the underlying `wgpu::Texture`.
  pub fn raw(&self) -> &wgpu::Texture {
    return &self.raw;
  }

  /// Borrow the full‑range `wgpu::TextureView` for depth attachment.
  pub fn view(&self) -> &wgpu::TextureView {
    return &self.view;
  }

  /// The depth format used by this attachment.
  pub fn format(&self) -> DepthFormat {
    return self.format;
  }

  /// Optional debug label used during creation.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }

  /// Convenience: return a `TextureViewRef` for use in render pass attachments.
  pub fn view_ref(&self) -> crate::wgpu::surface::TextureViewRef<'_> {
    return crate::wgpu::surface::TextureViewRef { raw: &self.view };
  }
}

#[derive(Debug)]
/// Wrapper for a multi-sampled color render target with an attachment view.
pub struct ColorAttachmentTexture {
  pub(crate) raw: wgpu::Texture,
  pub(crate) view: wgpu::TextureView,
  pub(crate) label: Option<String>,
}

impl ColorAttachmentTexture {
  /// Borrow the underlying `wgpu::Texture`.
  pub fn raw(&self) -> &wgpu::Texture {
    return &self.raw;
  }

  /// Borrow the full-range `wgpu::TextureView` suitable as a color attachment.
  pub fn view(&self) -> &wgpu::TextureView {
    return &self.view;
  }

  /// Optional debug label used during creation.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }

  /// Convenience: return a `TextureViewRef` for use in render pass attachments.
  pub fn view_ref(&self) -> crate::wgpu::surface::TextureViewRef<'_> {
    return crate::wgpu::surface::TextureViewRef { raw: &self.view };
  }
}

/// Builder for a color render attachment texture (commonly used for MSAA).
pub struct ColorAttachmentTextureBuilder {
  label: Option<String>,
  width: u32,
  height: u32,
  format: TextureFormat,
  sample_count: u32,
}

impl ColorAttachmentTextureBuilder {
  /// Create a builder with zero size and sample count 1.
  pub fn new(format: TextureFormat) -> Self {
    return Self {
      label: None,
      width: 0,
      height: 0,
      format,
      sample_count: 1,
    };
  }

  /// Set the 2D attachment size in pixels.
  pub fn with_size(mut self, width: u32, height: u32) -> Self {
    self.width = width;
    self.height = height;
    return self;
  }

  /// Configure multisampling. Count MUST be >= 1.
  pub fn with_sample_count(mut self, count: u32) -> Self {
    self.sample_count = count.max(1);
    return self;
  }

  /// Attach a debug label for the created texture.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Create a two-dimensional color attachment.
  ///
  /// # Arguments
  /// - `gpu` - Device that owns the attachment.
  ///
  /// # Returns
  /// A color texture and its unmodified render view.
  pub fn build(self, gpu: &Gpu) -> ColorAttachmentTexture {
    let size = wgpu::Extent3d {
      width: self.width.max(1),
      height: self.height.max(1),
      depth_or_array_layers: 1,
    };
    let format = self.format.to_wgpu();
    let raw = gpu.device().create_texture(&wgpu::TextureDescriptor {
      label: self.label.as_deref(),
      size,
      mip_level_count: 1,
      sample_count: self.sample_count,
      dimension: wgpu::TextureDimension::D2,
      format,
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
      texture_binding_view_dimension: None,
      view_formats: &[],
    });
    let view = raw.create_view(&wgpu::TextureViewDescriptor {
      label: None,
      format: Some(format),
      dimension: Some(wgpu::TextureViewDimension::D2),
      aspect: wgpu::TextureAspect::All,
      swizzle: Default::default(),
      base_mip_level: 0,
      mip_level_count: None,
      base_array_layer: 0,
      array_layer_count: None,
      usage: Some(wgpu::TextureUsages::RENDER_ATTACHMENT),
    });

    return ColorAttachmentTexture {
      raw,
      view,
      label: self.label,
    };
  }
}

/// Builder for a depth texture attachment sized to the current framebuffer.
pub struct DepthTextureBuilder {
  label: Option<String>,
  width: u32,
  height: u32,
  format: DepthFormat,
  sample_count: u32,
}

impl Default for DepthTextureBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl DepthTextureBuilder {
  /// Create a builder with no size and `Depth32Float` format.
  pub fn new() -> Self {
    return Self {
      label: None,
      width: 0,
      height: 0,
      format: DepthFormat::Depth32Float,
      sample_count: 1,
    };
  }

  /// Set the 2D attachment size in pixels.
  pub fn with_size(mut self, width: u32, height: u32) -> Self {
    self.width = width;
    self.height = height;
    return self;
  }

  /// Choose a depth format.
  pub fn with_format(mut self, format: DepthFormat) -> Self {
    self.format = format;
    return self;
  }

  /// Configure multi‑sampling.
  pub fn with_sample_count(mut self, count: u32) -> Self {
    self.sample_count = count.max(1);
    return self;
  }

  /// Attach a debug label for the created texture.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Create a depth attachment with the selected sample count.
  ///
  /// # Arguments
  /// - `gpu` - Device that owns the attachment.
  ///
  /// # Returns
  /// A depth texture and a view including stencil when present.
  pub fn build(self, gpu: &Gpu) -> DepthTexture {
    let size = wgpu::Extent3d {
      width: self.width.max(1),
      height: self.height.max(1),
      depth_or_array_layers: 1,
    };
    let format = self.format.to_wgpu();
    let raw = gpu.device().create_texture(&wgpu::TextureDescriptor {
      label: self.label.as_deref(),
      size,
      mip_level_count: 1,
      sample_count: self.sample_count,
      dimension: wgpu::TextureDimension::D2,
      format,
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
      texture_binding_view_dimension: None,
      view_formats: &[],
    });
    let view = raw.create_view(&wgpu::TextureViewDescriptor {
      label: None,
      format: Some(format),
      dimension: Some(wgpu::TextureViewDimension::D2),
      aspect: match self.format {
        DepthFormat::Depth24PlusStencil8 => wgpu::TextureAspect::All,
        _ => wgpu::TextureAspect::DepthOnly,
      },
      swizzle: Default::default(),
      base_mip_level: 0,
      mip_level_count: None,
      base_array_layer: 0,
      array_layer_count: None,
      usage: Some(wgpu::TextureUsages::RENDER_ATTACHMENT),
    });

    return DepthTexture {
      raw,
      view,
      label: self.label,
      format: self.format,
    };
  }
}

/// Physical storage dimension of a texture.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum TextureDimension {
  TwoDimensional,
  ThreeDimensional,
}

impl TextureDimension {
  pub(crate) fn to_wgpu(self) -> wgpu::TextureDimension {
    return match self {
      TextureDimension::TwoDimensional => wgpu::TextureDimension::D2,
      TextureDimension::ThreeDimensional => wgpu::TextureDimension::D3,
    };
  }
}

/// View dimensionality exposed to shaders when sampling.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum ViewDimension {
  TwoDimensional,
  ThreeDimensional,
}

impl ViewDimension {
  pub(crate) fn to_wgpu(self) -> wgpu::TextureViewDimension {
    return match self {
      ViewDimension::TwoDimensional => wgpu::TextureViewDimension::D2,
      ViewDimension::ThreeDimensional => wgpu::TextureViewDimension::D3,
    };
  }
}

#[derive(Debug)]
/// Wrapper around `wgpu::Sampler` that preserves a label.
pub struct Sampler {
  pub(crate) raw: wgpu::Sampler,
  pub(crate) label: Option<String>,
}

impl Sampler {
  /// Borrow the underlying `wgpu::Sampler`.
  pub fn raw(&self) -> &wgpu::Sampler {
    return &self.raw;
  }

  /// Optional debug label used during creation.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }
}

/// Builder for creating a sampler.
pub struct SamplerBuilder {
  label: Option<String>,
  min_filter: FilterMode,
  mag_filter: FilterMode,
  mipmap_filter: FilterMode,
  address_u: AddressMode,
  address_v: AddressMode,
  address_w: AddressMode,
  lod_min: f32,
  lod_max: f32,
  anisotropy_clamp: u16,
}

impl Default for SamplerBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl SamplerBuilder {
  /// Create a new builder with nearest filtering and clamp addressing.
  pub fn new() -> Self {
    return Self {
      label: None,
      min_filter: FilterMode::Nearest,
      mag_filter: FilterMode::Nearest,
      mipmap_filter: FilterMode::Nearest,
      address_u: AddressMode::ClampToEdge,
      address_v: AddressMode::ClampToEdge,
      address_w: AddressMode::ClampToEdge,
      lod_min: 0.0,
      lod_max: 32.0,
      anisotropy_clamp: 1,
    };
  }

  /// Set both min and mag filter to nearest.
  pub fn nearest(mut self) -> Self {
    self.min_filter = FilterMode::Nearest;
    self.mag_filter = FilterMode::Nearest;
    return self;
  }

  /// Set both min and mag filter to linear.
  pub fn linear(mut self) -> Self {
    self.min_filter = FilterMode::Linear;
    self.mag_filter = FilterMode::Linear;
    return self;
  }

  /// Convenience: nearest filtering with clamp-to-edge addressing.
  pub fn nearest_clamp(mut self) -> Self {
    self = self.nearest();
    self.address_u = AddressMode::ClampToEdge;
    self.address_v = AddressMode::ClampToEdge;
    self.address_w = AddressMode::ClampToEdge;
    return self;
  }

  /// Convenience: linear filtering with clamp-to-edge addressing.
  pub fn linear_clamp(mut self) -> Self {
    self = self.linear();
    self.address_u = AddressMode::ClampToEdge;
    self.address_v = AddressMode::ClampToEdge;
    self.address_w = AddressMode::ClampToEdge;
    return self;
  }

  /// Set address mode for U (x) coordinate.
  pub fn with_address_mode_u(mut self, mode: AddressMode) -> Self {
    self.address_u = mode;
    return self;
  }

  /// Set address mode for V (y) coordinate.
  pub fn with_address_mode_v(mut self, mode: AddressMode) -> Self {
    self.address_v = mode;
    return self;
  }

  /// Set address mode for W (z) coordinate.
  pub fn with_address_mode_w(mut self, mode: AddressMode) -> Self {
    self.address_w = mode;
    return self;
  }

  /// Set mipmap filtering mode.
  pub fn with_mip_filter(mut self, mode: FilterMode) -> Self {
    self.mipmap_filter = mode;
    return self;
  }

  /// Set minimum and maximum level-of-detail clamps.
  pub fn with_lod(mut self, min: f32, max: f32) -> Self {
    self.lod_min = min;
    self.lod_max = max;
    return self;
  }

  /// Attach a debug label.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Set the maximum anisotropic filtering level.
  ///
  /// Valid values are `1` (disabled) through `16`. Values outside this range
  /// are clamped. Higher values improve texture quality at oblique viewing
  /// angles but increase GPU cost.
  ///
  /// Common values:
  /// - `1`: Disabled (default)
  /// - `4`: Good balance of quality and performance
  /// - `8`: High quality
  /// - `16`: Maximum quality
  ///
  /// Note: Anisotropic filtering is most effective with linear filtering and
  /// mipmapped textures. wgpu also requires all filter modes to be linear when
  /// anisotropy is enabled; otherwise anisotropy is disabled.
  ///
  /// ```no_run
  /// # use lambda_platform::wgpu::texture::{FilterMode, SamplerBuilder};
  /// # fn demo(gpu: &lambda_platform::wgpu::gpu::Gpu) {
  /// // High-quality sampler for floor/wall textures viewed at angles
  /// let aniso_sampler = SamplerBuilder::new()
  ///   .linear_clamp()
  ///   .with_mip_filter(FilterMode::Linear)
  ///   .with_anisotropy_clamp(8)
  ///   .build(gpu);
  ///
  /// // Default sampler (no anisotropy) for UI textures
  /// let ui_sampler = SamplerBuilder::new().linear_clamp().build(gpu);
  /// # let _ = (aniso_sampler, ui_sampler);
  /// # }
  /// ```
  pub fn with_anisotropy_clamp(mut self, clamp: u16) -> Self {
    self.anisotropy_clamp = clamp.clamp(1, 16);
    return self;
  }

  fn to_descriptor(
    &self,
    max_supported_anisotropy: u16,
  ) -> wgpu::SamplerDescriptor<'_> {
    let max_supported_anisotropy = max_supported_anisotropy.clamp(1, 16);
    let mut anisotropy_clamp =
      self.anisotropy_clamp.min(max_supported_anisotropy);
    if anisotropy_clamp > 1
      && !matches!(
        (self.min_filter, self.mag_filter, self.mipmap_filter),
        (FilterMode::Linear, FilterMode::Linear, FilterMode::Linear)
      )
    {
      logging::warn!(
        "Sampler anisotropy requested ({}), but all filters must be \
linear; anisotropy disabled.",
        anisotropy_clamp
      );
      anisotropy_clamp = 1;
    }

    return wgpu::SamplerDescriptor {
      label: self.label.as_deref(),
      address_mode_u: self.address_u.to_wgpu(),
      address_mode_v: self.address_v.to_wgpu(),
      address_mode_w: self.address_w.to_wgpu(),
      mag_filter: self.mag_filter.to_wgpu(),
      min_filter: self.min_filter.to_wgpu(),
      mipmap_filter: self.mipmap_filter.to_wgpu_mipmap(),
      lod_min_clamp: self.lod_min,
      lod_max_clamp: self.lod_max,
      anisotropy_clamp,
      ..Default::default()
    };
  }

  /// Create the sampler on the provided device.
  pub fn build(self, gpu: &Gpu) -> Sampler {
    let requested_anisotropy = self.anisotropy_clamp.clamp(1, 16);
    let downlevel = gpu.adapter().get_downlevel_capabilities();
    let supports_anisotropy = downlevel
      .flags
      .contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING);
    if requested_anisotropy > 1 && !supports_anisotropy {
      logging::warn!(
        "Sampler anisotropy requested ({}), but adapter does not report \
anisotropic filtering support; anisotropy disabled.",
        requested_anisotropy
      );
    }

    let max_supported_anisotropy = if supports_anisotropy { 16 } else { 1 };
    let desc = self.to_descriptor(max_supported_anisotropy);
    let raw = gpu.device().create_sampler(&desc);
    return Sampler {
      raw,
      label: self.label,
    };
  }
}
#[derive(Debug)]
/// Wrapper around `wgpu::Texture` and its default `TextureView`.
///
/// The view covers the full resource with a view dimension that matches the
/// texture (D2/D3). The view usage mirrors the texture usage to satisfy wgpu
/// validation rules.
pub struct Texture {
  pub(crate) raw: wgpu::Texture,
  pub(crate) view: wgpu::TextureView,
  pub(crate) label: Option<String>,
}

impl Texture {
  /// Borrow the underlying `wgpu::Texture`.
  pub fn raw(&self) -> &wgpu::Texture {
    return &self.raw;
  }

  /// Borrow the default full‑range `wgpu::TextureView`.
  pub fn view(&self) -> &wgpu::TextureView {
    return &self.view;
  }

  /// Convenience: return a `TextureViewRef` for use in render pass attachments.
  pub fn view_ref(&self) -> crate::wgpu::surface::TextureViewRef<'_> {
    return crate::wgpu::surface::TextureViewRef { raw: &self.view };
  }

  /// Optional debug label used during creation.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }
}

#[cfg(feature = "text-rasterization")]
impl Texture {
  /// Copies a resolved linear text reference image to the host.
  ///
  /// This synchronous check belongs outside rendering and timed workloads.
  ///
  /// # Arguments
  /// - `graphics` - Device and queue that own this render target.
  ///
  /// # Returns
  /// Tightly packed red, green, blue and alpha bytes in top-down row order.
  ///
  /// # Errors
  /// Rejects incompatible sources, excess buffer sizes, failed submissions,
  /// polling timeouts and mapping errors.
  pub fn read_rgba8(&self, graphics: &Gpu) -> Result<Vec<u8>, String> {
    use std::time::Duration;

    let source = &self.raw;
    if source.format() != wgpu::TextureFormat::Rgba8Unorm
      || source.dimension() != wgpu::TextureDimension::D2
      || source.depth_or_array_layers() != 1
      || source.sample_count() != 1
      || !source.usage().contains(wgpu::TextureUsages::COPY_SRC)
    {
      return Err("readback needs a copyable linear RGBA8 target".into());
    }

    let device = graphics.device();
    let row = source.width().checked_mul(4).ok_or("row too wide")?;
    let pitch = row
      .checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
      .ok_or("aligned row too wide")?;
    let size = u64::from(pitch) * u64::from(source.height());
    if size > device.limits().max_buffer_size || size > isize::MAX as u64 {
      return Err(format!("readback buffer too large ({size} bytes)"));
    }

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("Lambda text reference readback"),
      size,
      usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
      mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
      source.as_image_copy(),
      wgpu::TexelCopyBufferInfo {
        buffer: &staging,
        layout: wgpu::TexelCopyBufferLayout {
          offset: 0,
          bytes_per_row: Some(pitch),
          rows_per_image: None,
        },
      },
      source.size(),
    );
    if !graphics.submit_raw([encoder.finish()]) {
      return Err("device rejected text readback submission".into());
    }

    let (sender, receiver) = std::sync::mpsc::channel();
    staging.map_async(wgpu::MapMode::Read, .., move |result| {
      let _ = sender.send(result);
    });
    device
      .poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(15)),
      })
      .map_err(|error| format!("readback poll failed: {error}"))?;
    receiver
      .recv_timeout(Duration::from_secs(2))
      .map_err(|error| format!("readback callback failed: {error}"))?
      .map_err(|error| format!("readback map failed: {error}"))?;
    let view = staging
      .get_mapped_range(..)
      .map_err(|error| format!("readback view failed: {error}"))?;
    let mut pixels =
      Vec::with_capacity(row as usize * source.height() as usize);
    for line in view.chunks_exact(pitch as usize) {
      pixels.extend_from_slice(&line[..row as usize]);
    }
    drop(view);
    staging.unmap();
    return Ok(pixels);
  }

  /// Allocates one linear, single-channel page without an initial upload.
  ///
  /// # Arguments
  /// - `graphics` - Device that owns this page and its future writes.
  ///
  /// # Returns
  /// A single-sampled texture with one mip level and a sampling view.
  ///
  /// # Errors
  /// Reports insufficient device dimensions or a texture builder failure.
  pub fn text_atlas_page(graphics: &Gpu) -> Result<Self, String> {
    let edge = crate::text::bitmap::MAX_IMAGE_EDGE + 2;
    let limit = graphics.device().limits().max_texture_dimension_2d;
    if limit < edge {
      return Err(format!(
        "text page requires {edge} texels per side, device supports {limit}"
      ));
    }
    let format = TextureFormat::from_wgpu(wgpu::TextureFormat::R8Unorm);
    return TextureBuilder::new_2d(format)
      .with_size(edge, edge)
      .with_label("Lambda text atlas page")
      .with_usage(
        TextureUsages::TEXTURE_BINDING
          | TextureUsages::COPY_DST
          | TextureUsages::COPY_SRC,
      )
      .build(graphics)
      .map_err(|error| format!("cannot create text page: {error:?}"));
  }

  /// Queues one tightly packed region, including any caller-supplied gutters.
  ///
  /// # Arguments
  /// - `graphics` - Device and queue owning this page.
  /// - `origin` - Top-left destination texel in the base mip level.
  /// - `size` - Positive width and height in texels.
  /// - `pixels` - Exactly one byte per texel in row-major order.
  ///
  /// # Returns
  /// Success after queuing the write and registering pending transfers.
  ///
  /// # Errors
  /// Rejects incompatible destinations, bounds or row data before queuing.
  pub fn write_text_region(
    &self,
    graphics: &Gpu,
    origin: [u32; 2],
    size: [u32; 2],
    pixels: &[u8],
  ) -> Result<(), String> {
    let texture = &self.raw;
    if texture.format() != wgpu::TextureFormat::R8Unorm {
      return Err("text uploads require a linear R8Unorm texture".into());
    }
    if !texture.usage().contains(
      wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    ) {
      return Err(
        "text uploads require copy destination and sampling usage".into(),
      );
    }
    let extent = texture.size();
    if texture.dimension() != wgpu::TextureDimension::D2
      || texture.sample_count() != 1
      || texture.mip_level_count() != 1
      || extent.depth_or_array_layers != 1
    {
      return Err(
        "text uploads require a single 2D image without mipmaps".into(),
      );
    }
    let [left, top] = origin;
    let [width, height] = size;
    if width == 0
      || height == 0
      || left.checked_add(width).is_none_or(|end| end > extent.width)
      || top
        .checked_add(height)
        .is_none_or(|end| end > extent.height)
    {
      return Err(format!(
        "text region {size:?} at {origin:?} must be nonempty and fit {} by {}",
        extent.width, extent.height
      ));
    }
    // One R8 texel occupies one byte. Derive the pitch from the checked
    // width so a caller cannot accidentally pass buffer-copy row padding.
    let expected = (width as usize)
      .checked_mul(height as usize)
      .ok_or("text region byte count overflow")?;
    if pixels.len() != expected {
      return Err(format!(
        "expected {expected} text bytes at pitch {width}, received {}",
        pixels.len()
      ));
    }
    graphics.queue().write_texture(
      wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d {
          x: left,
          y: top,
          z: 0,
        },
        aspect: wgpu::TextureAspect::All,
      },
      pixels,
      wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(width),
        rows_per_image: Some(height),
      },
      wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
      },
    );
    graphics.mark_upload();
    return Ok(());
  }
}

/// Builder for creating a sampled texture with optional initial data upload.
///
/// - 2D path: call `new_2d()` then `with_size(w, h)`.
/// - 3D path: call `new_3d()` then `with_size_3d(w, h, d)`.
///
/// The `with_data` payload is expected to be tightly packed (no row or image
/// padding). Row padding and `rows_per_image` are computed internally.
pub struct TextureBuilder {
  /// Optional debug label propagated to the created texture.
  label: Option<String>,
  /// Color format for the texture (filterable formats only).
  format: TextureFormat,
  /// Physical storage dimension (D2/D3).
  dimension: TextureDimension,
  /// Width in texels.
  width: u32,
  /// Height in texels.
  height: u32,
  /// Depth in texels (1 for 2D).
  depth: u32,
  /// Combined usage flags for the texture.
  usage: TextureUsages,
  /// Optional tightly‑packed pixel payload for level 0 (rows are `width*bpp`).
  data: Option<Vec<u8>>,
}

impl TextureBuilder {
  /// Construct a new 2D texture builder for a color format.
  ///
  /// Default usage is `TEXTURE_BINDING | COPY_DST` for sampling with initial
  /// data upload.
  pub fn new_2d(format: TextureFormat) -> Self {
    return Self {
      label: None,
      format,
      dimension: TextureDimension::TwoDimensional,
      width: 0,
      height: 0,
      depth: 1,
      usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
      data: None,
    };
  }

  /// Construct a new 3D texture builder for a color format.
  ///
  /// Default usage is `TEXTURE_BINDING | COPY_DST` for sampling with initial
  /// data upload.
  pub fn new_3d(format: TextureFormat) -> Self {
    return Self {
      label: None,
      format,
      dimension: TextureDimension::ThreeDimensional,
      width: 0,
      height: 0,
      depth: 0,
      usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
      data: None,
    };
  }

  /// Set the 2D texture size in pixels.
  pub fn with_size(mut self, width: u32, height: u32) -> Self {
    self.width = width;
    self.height = height;
    self.depth = 1;
    return self;
  }

  /// Set the 3D texture size in voxels.
  pub fn with_size_3d(mut self, width: u32, height: u32, depth: u32) -> Self {
    self.width = width;
    self.height = height;
    self.depth = depth;
    return self;
  }

  /// Provide tightly packed pixel data for level 0 upload.
  pub fn with_data(mut self, pixels: &[u8]) -> Self {
    self.data = Some(pixels.to_vec());
    return self;
  }

  /// Set the texture usage flags.
  ///
  /// Use bitwise-OR to combine flags:
  /// ```ignore
  /// .with_usage(TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST)
  /// ```
  pub fn with_usage(mut self, usage: TextureUsages) -> Self {
    self.usage = usage;
    return self;
  }

  /// Attach a debug label.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Create the GPU texture and upload initial data if provided.
  ///
  /// # Arguments
  /// - `gpu` - Device and upload queue owning the texture.
  ///
  /// # Returns
  /// The allocated texture with a matching default view.
  ///
  /// # Errors
  /// Rejects zero dimensions, unsupported pixel formats, arithmetic
  /// overflow, and payloads whose byte length does not match the extent.
  ///
  /// # Panics
  /// Unhandled device validation errors can reject unsupported usages
  /// or sizes above device limits.
  pub fn build(self, gpu: &Gpu) -> Result<Texture, TextureBuildError> {
    // Validate dimensions
    if self.width == 0 || self.height == 0 {
      return Err(TextureBuildError::InvalidDimensions {
        width: self.width,
        height: self.height,
      });
    }
    if let TextureDimension::ThreeDimensional = self.dimension {
      if self.depth == 0 {
        return Err(TextureBuildError::InvalidDimensions {
          width: self.width,
          height: self.height,
        });
      }
    }

    let size = wgpu::Extent3d {
      width: self.width,
      height: self.height,
      depth_or_array_layers: match self.dimension {
        TextureDimension::TwoDimensional => 1,
        TextureDimension::ThreeDimensional => self.depth,
      },
    };

    // Validate data length if provided
    if let Some(ref pixels) = self.data {
      let bpp = self
        .format
        .bytes_per_pixel()
        .ok_or(TextureBuildError::UnsupportedFormat)? as usize;
      let wh = (self.width as usize)
        .checked_mul(self.height as usize)
        .ok_or(TextureBuildError::Overflow)?;
      let expected = match self.dimension {
        TextureDimension::TwoDimensional => {
          wh.checked_mul(bpp).ok_or(TextureBuildError::Overflow)?
        }
        TextureDimension::ThreeDimensional => wh
          .checked_mul(self.depth as usize)
          .and_then(|n| n.checked_mul(bpp))
          .ok_or(TextureBuildError::Overflow)?,
      };
      if pixels.len() != expected {
        return Err(TextureBuildError::DataLengthMismatch {
          expected,
          actual: pixels.len(),
        });
      }
    }

    // Resolve usage flags
    let usage = self.usage.to_wgpu();

    let descriptor = wgpu::TextureDescriptor {
      label: self.label.as_deref(),
      size,
      mip_level_count: 1,
      sample_count: 1,
      dimension: self.dimension.to_wgpu(),
      format: self.format.to_wgpu(),
      usage,
      texture_binding_view_dimension: None,
      view_formats: &[],
    };

    let texture = gpu.device().create_texture(&descriptor);
    let view_dimension = match self.dimension {
      TextureDimension::TwoDimensional => wgpu::TextureViewDimension::D2,
      TextureDimension::ThreeDimensional => wgpu::TextureViewDimension::D3,
    };
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
      label: None,
      format: None,
      dimension: Some(view_dimension),
      aspect: wgpu::TextureAspect::All,
      swizzle: Default::default(),
      base_mip_level: 0,
      mip_level_count: None,
      base_array_layer: 0,
      array_layer_count: None,
      usage: Some(usage),
    });

    if let Some(pixels) = self.data.as_ref() {
      // Compute 256-byte aligned bytes_per_row and pad rows if necessary.
      let bpp = self
        .format
        .bytes_per_pixel()
        .ok_or(TextureBuildError::UnsupportedFormat)?;
      let row_bytes = self
        .width
        .checked_mul(bpp)
        .ok_or(TextureBuildError::Overflow)?;
      let padded_row_bytes = align_up(row_bytes, 256);

      // Prepare a staging buffer with zeroed padding between rows (and images).
      let images = match self.dimension {
        TextureDimension::TwoDimensional => 1,
        TextureDimension::ThreeDimensional => self.depth,
      } as u64;
      let total_bytes = (padded_row_bytes as u64)
        .checked_mul(self.height as u64)
        .and_then(|n| n.checked_mul(images))
        .ok_or(TextureBuildError::Overflow)? as usize;
      let mut staging = vec![0u8; total_bytes];

      let src_row_stride = row_bytes as usize;
      let dst_row_stride = padded_row_bytes as usize;
      match self.dimension {
        TextureDimension::TwoDimensional => {
          for row in 0..(self.height as usize) {
            let src_off = row
              .checked_mul(src_row_stride)
              .ok_or(TextureBuildError::Overflow)?;
            let dst_off = row
              .checked_mul(dst_row_stride)
              .ok_or(TextureBuildError::Overflow)?;
            staging[dst_off..(dst_off + src_row_stride)]
              .copy_from_slice(&pixels[src_off..(src_off + src_row_stride)]);
          }
        }
        TextureDimension::ThreeDimensional => {
          let slice_stride = (self.height as usize)
            .checked_mul(src_row_stride)
            .ok_or(TextureBuildError::Overflow)?;
          let dst_image_stride = (self.height as usize)
            .checked_mul(dst_row_stride)
            .ok_or(TextureBuildError::Overflow)?;
          for z in 0..(self.depth as usize) {
            for y in 0..(self.height as usize) {
              let z_base_src = z
                .checked_mul(slice_stride)
                .ok_or(TextureBuildError::Overflow)?;
              let y_off_src = y
                .checked_mul(src_row_stride)
                .ok_or(TextureBuildError::Overflow)?;
              let src_off = z_base_src
                .checked_add(y_off_src)
                .ok_or(TextureBuildError::Overflow)?;

              let z_base_dst = z
                .checked_mul(dst_image_stride)
                .ok_or(TextureBuildError::Overflow)?;
              let y_off_dst = y
                .checked_mul(dst_row_stride)
                .ok_or(TextureBuildError::Overflow)?;
              let dst_off = z_base_dst
                .checked_add(y_off_dst)
                .ok_or(TextureBuildError::Overflow)?;

              staging[dst_off..(dst_off + src_row_stride)]
                .copy_from_slice(&pixels[src_off..(src_off + src_row_stride)]);
            }
          }
        }
      }

      let data_layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(padded_row_bytes),
        rows_per_image: Some(self.height),
      };

      let copy_dst = wgpu::TexelCopyTextureInfo {
        texture: &texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x: 0, y: 0, z: 0 },
        aspect: wgpu::TextureAspect::All,
      };

      gpu
        .queue()
        .write_texture(copy_dst, &staging, data_layout, size);
      gpu.mark_upload();
    }

    return Ok(Texture {
      raw: texture,
      view,
      label: self.label,
    });
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn filter_mode_maps() {
    assert_eq!(FilterMode::Nearest.to_wgpu(), wgpu::FilterMode::Nearest);
    assert_eq!(FilterMode::Linear.to_wgpu(), wgpu::FilterMode::Linear);
  }

  #[test]
  fn address_mode_maps() {
    assert_eq!(
      AddressMode::ClampToEdge.to_wgpu(),
      wgpu::AddressMode::ClampToEdge
    );
    assert_eq!(AddressMode::Repeat.to_wgpu(), wgpu::AddressMode::Repeat);
    assert_eq!(
      AddressMode::MirrorRepeat.to_wgpu(),
      wgpu::AddressMode::MirrorRepeat
    );
  }

  #[test]
  fn texture_format_maps() {
    assert_eq!(
      TextureFormat::RGBA8_UNORM.to_wgpu(),
      wgpu::TextureFormat::Rgba8Unorm
    );
    assert_eq!(
      TextureFormat::RGBA8_UNORM_SRGB.to_wgpu(),
      wgpu::TextureFormat::Rgba8UnormSrgb
    );
    assert_eq!(
      TextureFormat::BGRA8_UNORM.to_wgpu(),
      wgpu::TextureFormat::Bgra8Unorm
    );
    assert_eq!(
      TextureFormat::BGRA8_UNORM_SRGB.to_wgpu(),
      wgpu::TextureFormat::Bgra8UnormSrgb
    );
  }

  #[test]
  fn bytes_per_pixel_is_correct() {
    assert_eq!(TextureFormat::RGBA8_UNORM.bytes_per_pixel(), Some(4));
    assert_eq!(TextureFormat::RGBA8_UNORM_SRGB.bytes_per_pixel(), Some(4));
    assert_eq!(TextureFormat::BGRA8_UNORM.bytes_per_pixel(), Some(4));
    assert_eq!(TextureFormat::BGRA8_UNORM_SRGB.bytes_per_pixel(), Some(4));
  }

  #[test]
  fn dimensions_map() {
    assert_eq!(
      TextureDimension::TwoDimensional.to_wgpu(),
      wgpu::TextureDimension::D2
    );
    assert_eq!(
      TextureDimension::ThreeDimensional.to_wgpu(),
      wgpu::TextureDimension::D3
    );
  }

  #[test]
  fn view_dimensions_map() {
    assert_eq!(
      ViewDimension::TwoDimensional.to_wgpu(),
      wgpu::TextureViewDimension::D2
    );
    assert_eq!(
      ViewDimension::ThreeDimensional.to_wgpu(),
      wgpu::TextureViewDimension::D3
    );
  }

  #[test]
  fn align_up_computes_expected_values() {
    assert_eq!(super::align_up(0, 256), 0);
    assert_eq!(super::align_up(1, 256), 256);
    assert_eq!(super::align_up(255, 256), 256);
    assert_eq!(super::align_up(256, 256), 256);
    assert_eq!(super::align_up(300, 256), 512);
  }

  #[test]
  fn sampler_builder_defaults_map() {
    let b = SamplerBuilder::new();
    let d = b.to_descriptor(16);
    assert_eq!(d.address_mode_u, wgpu::AddressMode::ClampToEdge);
    assert_eq!(d.address_mode_v, wgpu::AddressMode::ClampToEdge);
    assert_eq!(d.address_mode_w, wgpu::AddressMode::ClampToEdge);
    assert_eq!(d.mag_filter, wgpu::FilterMode::Nearest);
    assert_eq!(d.min_filter, wgpu::FilterMode::Nearest);
    assert_eq!(d.mipmap_filter, wgpu::MipmapFilterMode::Nearest);
    assert_eq!(d.lod_min_clamp, 0.0);
    assert_eq!(d.lod_max_clamp, 32.0);
    assert_eq!(d.anisotropy_clamp, 1);
  }

  #[test]
  fn sampler_builder_linear_clamp_map() {
    let b = SamplerBuilder::new()
      .linear_clamp()
      .with_mip_filter(FilterMode::Linear);
    let d = b.to_descriptor(16);
    assert_eq!(d.address_mode_u, wgpu::AddressMode::ClampToEdge);
    assert_eq!(d.address_mode_v, wgpu::AddressMode::ClampToEdge);
    assert_eq!(d.address_mode_w, wgpu::AddressMode::ClampToEdge);
    assert_eq!(d.mag_filter, wgpu::FilterMode::Linear);
    assert_eq!(d.min_filter, wgpu::FilterMode::Linear);
    assert_eq!(d.mipmap_filter, wgpu::MipmapFilterMode::Linear);
  }

  #[test]
  fn sampler_builder_anisotropy_is_clamped_and_passed_through() {
    let b = SamplerBuilder::new()
      .linear_clamp()
      .with_mip_filter(FilterMode::Linear)
      .with_anisotropy_clamp(8);
    assert_eq!(b.to_descriptor(16).anisotropy_clamp, 8);
    assert_eq!(b.to_descriptor(4).anisotropy_clamp, 4);
    assert_eq!(b.to_descriptor(1).anisotropy_clamp, 1);
  }

  #[test]
  fn sampler_builder_anisotropy_clamps_to_valid_range() {
    assert_eq!(
      SamplerBuilder::new()
        .linear_clamp()
        .with_mip_filter(FilterMode::Linear)
        .with_anisotropy_clamp(0)
        .to_descriptor(16)
        .anisotropy_clamp,
      1
    );
    assert_eq!(
      SamplerBuilder::new()
        .linear_clamp()
        .with_mip_filter(FilterMode::Linear)
        .with_anisotropy_clamp(100)
        .to_descriptor(16)
        .anisotropy_clamp,
      16
    );
  }

  #[test]
  fn sampler_builder_anisotropy_is_disabled_when_filters_not_all_linear() {
    // Default builder uses nearest filters, so anisotropy must be disabled.
    assert_eq!(
      SamplerBuilder::new()
        .with_anisotropy_clamp(8)
        .to_descriptor(16)
        .anisotropy_clamp,
      1
    );

    // If mipmap filtering isn't linear, anisotropy must be disabled.
    assert_eq!(
      SamplerBuilder::new()
        .linear()
        .with_anisotropy_clamp(8)
        .to_descriptor(16)
        .anisotropy_clamp,
      1
    );
  }
}
