use std::sync::atomic::{
  AtomicBool,
  Ordering,
};

use pollster::block_on;

use super::{
  command::CommandBuffer,
  instance::Instance,
  surface::Surface,
  texture,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Power preference for selecting a GPU adapter.
pub enum PowerPreference {
  HighPerformance,
  LowPower,
}

impl PowerPreference {
  pub(crate) fn to_wgpu(self) -> wgpu::PowerPreference {
    return match self {
      PowerPreference::HighPerformance => {
        wgpu::PowerPreference::HighPerformance
      }
      PowerPreference::LowPower => wgpu::PowerPreference::LowPower,
    };
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Memory allocation hints for device and resource creation.
pub enum MemoryHints {
  Performance,
  MemoryUsage,
}

impl MemoryHints {
  pub(crate) fn to_wgpu(self) -> wgpu::MemoryHints {
    return match self {
      MemoryHints::Performance => wgpu::MemoryHints::Performance,
      MemoryHints::MemoryUsage => wgpu::MemoryHints::MemoryUsage,
    };
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Feature bitset required/enabled on the device.
pub struct Features(wgpu::Features);

impl Features {
  pub(crate) fn to_wgpu(self) -> wgpu::Features {
    self.0
  }
}

impl std::ops::BitOr for Features {
  type Output = Features;
  fn bitor(self, rhs: Features) -> Features {
    return Features(self.0 | rhs.0);
  }
}

#[derive(Clone, Copy, Debug)]
/// Public, engine-facing subset of device limits.
pub struct GpuLimits {
  pub max_uniform_buffer_binding_size: u64,
  pub max_bind_groups: u32,
  pub max_vertex_buffers: u32,
  pub max_vertex_attributes: u32,
  pub min_uniform_buffer_offset_alignment: u32,
}

/// Pass-boundary timing capability of a configured device.
///
/// Compiling `profile-gpu-timestamps` makes negotiation available. The
/// builder still requires an explicit request before device creation.
#[cfg(feature = "profile-gpu-timestamps")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PassTimestampSupport {
  /// The caller did not request pass timing.
  Disabled,
  /// The selected adapter cannot supply pass timestamps.
  Unsupported,
  /// The queue did not provide a finite, positive conversion factor.
  InvalidPeriod,
  /// The device can time render pass boundaries.
  Available {
    /// Multiply a difference in device ticks by this value to get nanoseconds.
    nanoseconds_per_tick: f32,
  },
}

/// Negotiated support for timestamps inside a render pass.
#[cfg(feature = "profile-gpu-draw-timestamps")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrawTimestampSupport {
  /// The device was prepared without draw or pass timing.
  Disabled,
  /// The adapter lacks pass or in-pass timestamps.
  Unsupported,
  /// The shared clock has no usable timestamp period.
  InvalidPeriod,
  /// The device can timestamp draws. No measurement is implied.
  Available,
}

#[derive(Debug, Clone)]
/// Builder for a `Gpu` (adapter, device, queue) with feature validation.
pub struct GpuBuilder {
  label: Option<String>,
  power_preference: PowerPreference,
  force_fallback_adapter: bool,
  required_features: Features,
  /// Whether to request pass queries when the adapter supports them.
  #[cfg(feature = "profile-gpu-timestamps")]
  pass_timestamps: bool,
  /// Whether to request timestamps inside a pass as well as at its boundaries.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  draw_timestamps: bool,
  memory_hints: MemoryHints,
}

impl GpuBuilder {
  /// Create a builder with defaults favoring performance.
  pub fn new() -> Self {
    Self {
      label: Some("Lambda GPU".to_string()),
      power_preference: PowerPreference::HighPerformance,
      force_fallback_adapter: false,
      required_features: Features(wgpu::Features::IMMEDIATES),
      #[cfg(feature = "profile-gpu-timestamps")]
      pass_timestamps: false,
      #[cfg(feature = "profile-gpu-draw-timestamps")]
      draw_timestamps: false,
      memory_hints: MemoryHints::Performance,
    }
  }

  /// Attach a label used for the device.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    self
  }

  /// Select the adapter power preference (e.g., LowPower for laptops).
  pub fn with_power_preference(mut self, preference: PowerPreference) -> Self {
    self.power_preference = preference;
    self
  }

  /// Force using a fallback adapter when a primary device is unavailable.
  pub fn force_fallback(mut self, force: bool) -> Self {
    self.force_fallback_adapter = force;
    self
  }

  /// Require `wgpu::Features` to be present on the adapter.
  pub fn with_required_features(mut self, features: Features) -> Self {
    self.required_features = features;
    self
  }

  /// Request optional pass timestamps when the adapter supports them.
  ///
  /// # Arguments
  /// - `enabled` - Whether to negotiate pass timing. Defaults to false.
  ///
  /// # Returns
  /// The configured builder. Inspect [`Gpu::pass_timestamps`] after creation.
  #[cfg(feature = "profile-gpu-timestamps")]
  pub fn with_pass_timestamps(mut self, enabled: bool) -> Self {
    self.pass_timestamps = enabled;
    return self;
  }

  /// Request timestamps inside passes when pass timing is also enabled.
  ///
  /// # Arguments
  /// - `enabled` - Whether to negotiate draw support. Defaults to false.
  ///
  /// # Returns
  /// The builder with the optional request. Disabling pass timing overrides
  /// this choice regardless of setter order.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  pub fn with_draw_timestamps(mut self, enabled: bool) -> Self {
    self.draw_timestamps = enabled;
    return self;
  }

  /// Validate rendering requirements before adding optional device features.
  ///
  /// # Arguments
  /// - `available` - Features exposed by the selected adapter.
  ///
  /// # Returns
  /// Required rendering features plus the supported timestamp features
  /// requested by the builder.
  ///
  /// # Errors
  /// `GpuBuildError::MissingFeatures` when the adapter lacks a required
  /// rendering feature.
  fn device_features(
    &self,
    available: wgpu::Features,
  ) -> Result<wgpu::Features, GpuBuildError> {
    let required = self.required_features.to_wgpu();
    if !available.contains(required) {
      return Err(GpuBuildError::MissingFeatures {
        requested: self.required_features,
        available: Features(available),
      });
    }
    #[cfg(feature = "profile-gpu-timestamps")]
    if self.pass_timestamps
      && available.contains(wgpu::Features::TIMESTAMP_QUERY)
    {
      let selected = required | wgpu::Features::TIMESTAMP_QUERY;
      #[cfg(feature = "profile-gpu-draw-timestamps")]
      if self.draw_timestamps
        && available.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES)
      {
        return Ok(selected | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
      }
      return Ok(selected);
    }
    return Ok(required);
  }

  /// Read the queue period once and only for a negotiated timestamp feature.
  ///
  /// # Arguments
  /// - `selected` - Features enabled for this device.
  /// - `read_period` - Reads nanoseconds per tick from the queue when timing is
  ///   enabled and supported.
  ///
  /// # Returns
  /// The usable clock period or the disabled, unsupported or invalid period
  /// status.
  #[cfg(feature = "profile-gpu-timestamps")]
  fn timestamp_support(
    &self,
    selected: wgpu::Features,
    read_period: impl FnOnce() -> f32,
  ) -> PassTimestampSupport {
    if !self.pass_timestamps {
      return PassTimestampSupport::Disabled;
    }
    if !selected.contains(wgpu::Features::TIMESTAMP_QUERY) {
      return PassTimestampSupport::Unsupported;
    }
    let nanoseconds_per_tick = read_period();
    if !nanoseconds_per_tick.is_finite() || nanoseconds_per_tick <= 0.0 {
      return PassTimestampSupport::InvalidPeriod;
    }
    return PassTimestampSupport::Available {
      nanoseconds_per_tick,
    };
  }

  /// Use the negotiated pass clock for both kinds of query. A missing
  /// in-pass feature must never invalidate a usable pass clock.
  ///
  /// # Arguments
  /// - `selected` - Features enabled for this device.
  /// - `passes` - Pass timestamp support including clock validity.
  ///
  /// # Returns
  /// Whether draw timestamps are available, disabled, unsupported or blocked by
  /// an invalid clock.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  fn draw_support(
    &self,
    selected: wgpu::Features,
    passes: PassTimestampSupport,
  ) -> DrawTimestampSupport {
    if !self.draw_timestamps || passes == PassTimestampSupport::Disabled {
      return DrawTimestampSupport::Disabled;
    }
    if !selected.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES)
      || passes == PassTimestampSupport::Unsupported
    {
      return DrawTimestampSupport::Unsupported;
    }
    if passes == PassTimestampSupport::InvalidPeriod {
      return DrawTimestampSupport::InvalidPeriod;
    }
    return DrawTimestampSupport::Available;
  }

  /// Provide memory allocation hints for the device.
  pub fn with_memory_hints(mut self, hints: MemoryHints) -> Self {
    self.memory_hints = hints;
    self
  }

  /// Request an adapter and device/queue pair and return a `Gpu` wrapper.
  ///
  /// # Arguments
  /// - `instance` - Graphics instance that selects the adapter.
  /// - `surface` - Optional presentation surface the adapter must support.
  ///
  /// # Returns
  /// A device and queue with the required rendering features and any
  /// supported optional features requested by this builder.
  ///
  /// # Errors
  /// Reports a missing adapter, missing required features, or device
  /// creation failure. Unavailable optional timestamps allow rendering.
  pub fn build<'surface>(
    self,
    instance: &Instance,
    surface: Option<&Surface<'surface>>,
  ) -> Result<Gpu, GpuBuildError> {
    let adapter = instance
      .request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: self.power_preference.to_wgpu(),
        force_fallback_adapter: self.force_fallback_adapter,
        apply_limit_buckets: false,
        compatible_surface: surface.map(|surface| surface.surface()),
      })
      .map_err(|_| GpuBuildError::AdapterUnavailable)?;

    let descriptor = wgpu::DeviceDescriptor {
      label: self.label.as_deref(),
      default_queue: wgpu::QueueDescriptor::default(),
      required_features: self.device_features(adapter.features())?,
      required_limits: adapter.limits(),
      experimental_features: wgpu::ExperimentalFeatures::default(),
      memory_hints: self.memory_hints.to_wgpu(),
      trace: wgpu::Trace::Off,
    };

    let (device, queue) = block_on(adapter.request_device(&descriptor))?;

    #[cfg(feature = "profile-gpu-timestamps")]
    let pass_timestamps =
      self.timestamp_support(descriptor.required_features, || {
        return queue.get_timestamp_period();
      });
    #[cfg(feature = "profile-gpu-timestamps")]
    let timestamp_pool =
      super::timestamps::Pool::new(&device, pass_timestamps, &queue, &adapter);
    return Ok(Gpu {
      #[cfg(feature = "profile-gpu-timestamps")]
      pass_timestamps,
      #[cfg(feature = "profile-gpu-draw-timestamps")]
      draw_timestamps: self
        .draw_support(descriptor.required_features, pass_timestamps),
      #[cfg(feature = "profile-gpu-timestamps")]
      timestamp_pool,
      adapter,
      device,
      queue,
      pending_uploads: AtomicBool::new(false),
      limits: descriptor.required_limits,
    });
  }
}

impl Default for GpuBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

/// Errors emitted while building a `Gpu`.
#[derive(Debug)]
pub enum GpuBuildError {
  /// No compatible adapter could be found.
  AdapterUnavailable,
  /// The requested features are not supported by the selected adapter.
  MissingFeatures {
    requested: Features,
    available: Features,
  },
  /// Wrapper for `wgpu::RequestDeviceError`.
  RequestDevice(String),
}

impl From<wgpu::RequestDeviceError> for GpuBuildError {
  fn from(error: wgpu::RequestDeviceError) -> Self {
    return GpuBuildError::RequestDevice(format!("{:?}", error));
  }
}

/// Holds the chosen adapter along with its logical device and submission queue
/// plus an immutable copy of the limits used to create the device.
#[derive(Debug)]
pub struct Gpu {
  /// Pass query capability negotiated when this device was created.
  #[cfg(feature = "profile-gpu-timestamps")]
  pass_timestamps: PassTimestampSupport,
  /// In-pass query capability, independent of standard pass support.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  draw_timestamps: DrawTimestampSupport,
  /// Reusable query storage shared by encoders belonging to this device.
  #[cfg(feature = "profile-gpu-timestamps")]
  pub(super) timestamp_pool: Option<super::timestamps::Pool>,
  adapter: wgpu::Adapter,
  device: wgpu::Device,
  queue: wgpu::Queue,
  /// Whether queued uploads still need a submission to reach the device.
  pending_uploads: AtomicBool,
  limits: wgpu::Limits,
}

impl Gpu {
  /// Return the pass timing capability determined at device creation.
  ///
  /// # Returns
  /// The timestamp period in nanoseconds per tick or the reason pass
  /// timing is unavailable. Reading this value performs no device work.
  #[cfg(feature = "profile-gpu-timestamps")]
  pub fn pass_timestamps(&self) -> PassTimestampSupport {
    return self.pass_timestamps;
  }

  /// Return the device's negotiated in-pass timestamp capability.
  ///
  /// # Returns
  /// The cached capability, independent of pass query pool occupancy.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  pub fn draw_timestamps(&self) -> DrawTimestampSupport {
    return self.draw_timestamps;
  }

  /// Whether the provided texture format supports the sample count for render attachments.
  pub fn supports_sample_count_for_format(
    &self,
    format: texture::TextureFormat,
    sample_count: u32,
  ) -> bool {
    return self.supports_sample_count(format.to_wgpu(), sample_count);
  }

  /// Whether the provided depth format supports the sample count for render attachments.
  pub fn supports_sample_count_for_depth(
    &self,
    format: texture::DepthFormat,
    sample_count: u32,
  ) -> bool {
    return self.supports_sample_count(format.to_wgpu(), sample_count);
  }

  /// Borrow the adapter used to create the device.
  ///
  /// Crate-visible to avoid exposing raw `wgpu` to higher layers.
  pub(crate) fn adapter(&self) -> &wgpu::Adapter {
    &self.adapter
  }

  /// Borrow the logical device for resource creation.
  ///
  /// Crate-visible to avoid exposing raw `wgpu` to higher layers.
  pub(crate) fn device(&self) -> &wgpu::Device {
    &self.device
  }

  /// Borrow the submission queue for command submission.
  ///
  /// Crate-visible to avoid exposing raw `wgpu` to higher layers.
  pub(crate) fn queue(&self) -> &wgpu::Queue {
    &self.queue
  }

  /// Limits captured at device creation time.
  pub fn limits(&self) -> GpuLimits {
    return GpuLimits {
      max_uniform_buffer_binding_size: self
        .limits
        .max_uniform_buffer_binding_size,
      max_bind_groups: self.limits.max_bind_groups,
      max_vertex_buffers: self.limits.max_vertex_buffers,
      max_vertex_attributes: self.limits.max_vertex_attributes,
      min_uniform_buffer_offset_alignment: self
        .limits
        .min_uniform_buffer_offset_alignment,
    };
  }

  /// Reports the allocation ceilings for a text page and instance buffer.
  ///
  /// # Returns
  /// Maximum two-dimensional texture edge in texels and buffer size in bytes.
  #[cfg(feature = "text-rasterization")]
  pub fn text_limits(&self) -> (u32, u64) {
    return (
      self.limits.max_texture_dimension_2d,
      self.limits.max_buffer_size,
    );
  }

  /// Mark a completed queue write that needs a future submission.
  pub(super) fn mark_upload(&self) {
    self.pending_uploads.store(true, Ordering::Release);
  }

  /// Submit outstanding transfers when a render attempt ends early.
  ///
  /// Native queue writes hold staging allocations until a submission
  /// completes. An empty submission starts the transfers without waiting
  /// for completion or presenting a frame.
  ///
  /// # Returns
  /// True after a successful transfer-only submission. False if no writes
  /// were pending or the queue rejected the flush. Rejected work stays pending.
  pub fn flush_pending_uploads(&self) -> bool {
    return self.try_flush_pending_uploads().unwrap_or(false);
  }

  /// Flush transfers and distinguish an idle queue from a rejected upload.
  ///
  /// # Returns
  /// True for a submitted transfer, false when there were no pending writes.
  ///
  /// # Errors
  /// Reports a rejected native submission and leaves the flush pending.
  pub fn try_flush_pending_uploads(&self) -> Result<bool, &'static str> {
    if !self.pending_uploads.swap(false, Ordering::AcqRel) {
      return Ok(false);
    }
    if !self.submit_raw([]) {
      return Err("The graphics queue rejected pending uploads");
    }
    return Ok(true);
  }

  /// Submit command buffers in order without waiting for completion.
  ///
  /// # Arguments
  /// - `list` - Owned command buffers recorded for this device.
  ///
  /// # Returns
  /// True when the queue accepted the work or browser WebGPU cannot report
  /// an index. False when a native submission failed before reaching the driver.
  pub fn submit<I>(&self, list: I) -> bool
  where
    I: IntoIterator<Item = CommandBuffer>,
  {
    // Clear before submitting so a concurrent write cannot lose its signal.
    self.pending_uploads.store(false, Ordering::Relaxed);
    return self.submit_raw(list.into_iter().map(CommandBuffer::into_raw));
  }

  /// Check the driver handoff for command buffers and transfer-only flushes.
  ///
  /// # Arguments
  /// - `commands` - Command buffers belonging to this queue.
  ///
  /// # Returns
  /// False if a native queue rejected the work. Browser WebGPU has no
  /// submission indices and reports errors through the device instead.
  pub(super) fn submit_raw(
    &self,
    commands: impl IntoIterator<Item = wgpu::CommandBuffer>,
  ) -> bool {
    if self.queue.submit(commands).is_some() {
      return true;
    }
    #[cfg(target_arch = "wasm32")]
    if self.adapter.get_info().backend == wgpu::Backend::BrowserWebGpu {
      return true;
    }

    self.pending_uploads.store(true, Ordering::Release);
    return false;
  }

  fn supports_sample_count(
    &self,
    format: wgpu::TextureFormat,
    sample_count: u32,
  ) -> bool {
    if sample_count <= 1 {
      return true;
    }

    let features = self.adapter.get_texture_format_features(format);
    if !features
      .allowed_usages
      .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
    {
      return false;
    }

    match sample_count {
      2 => features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X2),
      4 => features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4),
      8 => features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X8),
      16 => features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X16),
      _ => false,
    }
  }
}

#[cfg(all(
  test,
  any(feature = "profile-gpu-draw-timestamps", feature = "wgpu-with-gl")
))]
mod headless;

#[cfg(test)]
mod readback;

#[cfg(all(test, feature = "profile-gpu-timestamps"))]
mod timestamp_tests;

#[cfg(test)]
mod tests {
  use super::*;
  use crate::wgpu::{
    instance,
    texture,
  };

  #[test]
  fn gpu_build_error_wraps_request_device_error() {
    // RequestDeviceError is opaque in wgpu 26 (no public constructors or variants).
    // This test previously validated pattern matching on a specific variant; now we
    // simply assert the From<wgpu::RequestDeviceError> implementation exists by
    // checking the trait bound at compile time.
    fn assert_from_impl<T: From<wgpu::RequestDeviceError>>() {}
    assert_from_impl::<GpuBuildError>();
  }

  /// Create an offscreen GPU for sample-count support tests.
  ///
  /// Returns `None` when no compatible adapter is available so tests can be
  /// skipped instead of failing.
  fn create_test_gpu() -> Option<Gpu> {
    let instance = instance::InstanceBuilder::new()
      .with_label("gpu-test-instance")
      .build();
    return GpuBuilder::new()
      .with_label("gpu-test-device")
      .build(&instance, None)
      .ok();
  }

  /// Accepts zero or single-sample attachments for any format.
  #[test]
  fn single_sample_always_supported() {
    let gpu = match create_test_gpu() {
      Some(gpu) => gpu,
      None => {
        eprintln!(
          "Skipping single_sample_always_supported: no compatible GPU adapter"
        );
        return;
      }
    };
    let surface_format =
      texture::TextureFormat::from_wgpu(wgpu::TextureFormat::Bgra8UnormSrgb);
    let depth_format = texture::DepthFormat::Depth32Float;

    assert!(gpu.supports_sample_count_for_format(surface_format, 1));
    assert!(gpu.supports_sample_count_for_format(surface_format, 0));
    assert!(gpu.supports_sample_count_for_depth(depth_format, 1));
    assert!(gpu.supports_sample_count_for_depth(depth_format, 0));
  }

  /// Rejects sample counts that are outside the supported set.
  #[test]
  fn unsupported_sample_count_rejected() {
    let gpu = match create_test_gpu() {
      Some(gpu) => gpu,
      None => {
        eprintln!(
          "Skipping unsupported_sample_count_rejected: no compatible GPU adapter"
        );
        return;
      }
    };
    let surface_format =
      texture::TextureFormat::from_wgpu(wgpu::TextureFormat::Bgra8Unorm);
    let depth_format = texture::DepthFormat::Depth32Float;

    assert!(!gpu.supports_sample_count_for_format(surface_format, 3));
    assert!(!gpu.supports_sample_count_for_depth(depth_format, 3));
  }

  /// Mirrors the adapter's texture feature flags for surface formats.
  #[test]
  fn surface_support_matches_texture_features() {
    let gpu = match create_test_gpu() {
      Some(gpu) => gpu,
      None => {
        eprintln!(
          "Skipping surface_support_matches_texture_features: \
no compatible GPU adapter"
        );
        return;
      }
    };
    let surface_format =
      texture::TextureFormat::from_wgpu(wgpu::TextureFormat::Bgra8UnormSrgb);
    let features = gpu
      .adapter
      .get_texture_format_features(surface_format.to_wgpu());
    let expected = features
      .allowed_usages
      .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
      && features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);

    assert_eq!(
      gpu.supports_sample_count_for_format(surface_format, 4),
      expected
    );
  }

  /// Mirrors the adapter's texture feature flags for depth formats.
  #[test]
  fn depth_support_matches_texture_features() {
    let gpu = match create_test_gpu() {
      Some(gpu) => gpu,
      None => {
        eprintln!(
          "Skipping depth_support_matches_texture_features: \
no compatible GPU adapter"
        );
        return;
      }
    };
    let depth_format = texture::DepthFormat::Depth32Float;
    let features = gpu
      .adapter
      .get_texture_format_features(depth_format.to_wgpu());
    let expected = features
      .allowed_usages
      .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
      && features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);

    assert_eq!(
      gpu.supports_sample_count_for_depth(depth_format, 4),
      expected
    );
  }
}
