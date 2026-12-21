//! Capture settings are read once, before any recording or device setup.

use super::ProfilerBuilder;
#[cfg(feature = "profiling-core")]
use super::ProfilerError;

/// How an attached profiler begins collecting measurements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
  /// Leave all probes idle and reject explicit starts.
  Off,
  /// Wait for the application to start and stop the recording.
  #[default]
  Manual,
  /// Retain recent detail for an explicit save.
  Rolling,
  /// Save history and a tail when a complete frame meets the threshold.
  /// Requires `profiling-runtime` and the runtime stream.
  Automatic,
  /// Write detail to a sequence of bounded segments. Requires
  /// `profiling-continuous`.
  Continuous,
}

/// A source of measurements selected before a session starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileStream {
  /// Application scopes, counters and markers.
  Application,
  /// Runtime frame work and component callbacks.
  Runtime,
  /// CPU rendering phases and command counts.
  Render,
  /// Render pass durations and device capability reports.
  Gpu,
  /// World steps, body counts and collision events with `physics-2d`.
  Physics,
  /// Enabled decode, device and playback paths.
  Audio,
  /// Process memory and logical buffers and textures with
  /// `profiling-resources`.
  /// Logical counts cover new resources on the recording thread only.
  Resources,
  /// Requested heap activity observed through the application's allocator.
  Allocations,
  /// Exclusive requested bytes and counts by innermost active scope.
  AllocationScopes,
  /// Native stacks of selected successful requests through the wrapper.
  AllocationStacks,
}

/// Choose allocation sites to retain in a session.
///
/// Size and innermost scope filters run before sampling. The seed selects
/// the zero-based position within each block of eligible requests. Order
/// across threads depends on their arrival at the allocator hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocationStackPolicy {
  /// Select one in this many eligible requests. Set to one for all.
  pub every: u64,
  /// Select position `seed % every` in each block.
  pub seed: u64,
  /// Smallest eligible size in bytes, at least one.
  pub minimum_bytes: u64,
  /// Largest eligible size in bytes, inclusive.
  pub maximum_bytes: u64,
  /// Optional exact name of the innermost scope, up to 256 bytes.
  pub scope: Option<&'static str>,
  /// Maximum return addresses per walk, from one to 32.
  pub depth: usize,
  /// Maximum attempts in one recording, from one to 256.
  pub capacity: usize,
}

impl Default for AllocationStackPolicy {
  fn default() -> Self {
    return Self {
      every: 1024,
      seed: 0,
      minimum_bytes: 1,
      maximum_bytes: u64::MAX,
      scope: None,
      depth: 32,
      capacity: 256,
    };
  }
}

/// Fixed capacities reserved when a manual recording starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingLimits {
  /// Maximum simultaneous thread registrations, from one to 4096.
  pub threads: usize,
  /// Positive number of queued events per thread.
  pub capacity: usize,
  /// Positive number of retained events across all streams. In continuous
  /// mode this limits each segment to at most 4,096 events.
  pub max_events: usize,
}

impl Default for RecordingLimits {
  fn default() -> Self {
    return Self {
      threads: 16,
      capacity: 1024,
      max_events: 65_536,
    };
  }
}

impl ProfilerBuilder {
  /// Read optional launch settings without starting a recording.
  ///
  /// `LAMBDA_PROFILE` defaults to `off`. `LAMBDA_PROFILE_DIR` sets the
  /// output root. Explicit settings replace these values before validation.
  /// Use [`Self::new`] for manual control independent of the environment.
  ///
  /// # Returns
  /// A builder with the settings observed at the time of this call.
  pub fn from_env() -> Self {
    let mode = match std::env::var("LAMBDA_PROFILE") {
      Err(std::env::VarError::NotPresent) => Ok(CaptureMode::Off),
      Ok(value) => match value.as_str() {
        "off" => Ok(CaptureMode::Off),
        "manual" => Ok(CaptureMode::Manual),
        "rolling" => Ok(CaptureMode::Rolling),
        "automatic" => Ok(CaptureMode::Automatic),
        "continuous" => Ok(CaptureMode::Continuous),
        _ => Err(format!("unknown LAMBDA_PROFILE value {value:?}")),
      },
      Err(std::env::VarError::NotUnicode(_)) => {
        Err("LAMBDA_PROFILE must be valid Unicode".into())
      }
    };
    return Self {
      mode: Some(mode),
      directory: std::env::var_os("LAMBDA_PROFILE_DIR").map(Into::into),
      ..Self::default()
    };
  }

  /// Choose how recording begins, overriding any launch mode.
  ///
  /// # Arguments
  /// - `mode` - Requested recording policy. Build rejects unavailable modes.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_mode(mut self, mode: CaptureMode) -> Self {
    self.mode = Some(Ok(mode));
    return self;
  }

  /// Enable or disable process-wide allocation totals for this recording.
  ///
  /// # Arguments
  /// - `enabled` - Require `profiling-allocations` and request totals from
  ///   the installed profiling allocator. Tracking is opt-in.
  ///
  /// # Returns
  /// The updated builder. An explicit stream list must include
  /// [`ProfileStream::Allocations`] when enabling this option.
  pub fn with_allocation_totals(mut self, enabled: bool) -> Self {
    self.allocation_totals = Some(enabled);
    return self;
  }

  /// Request native call stacks independently of heap totals and timings.
  ///
  /// # Arguments
  /// - `policy` - Validated by [`ProfilerBuilder::build`]. Requires
  ///   `profiling-allocation-stacks` and an installed profiling allocator.
  ///   Include [`ProfileStream::AllocationStacks`] in explicit stream lists.
  ///
  /// # Returns
  /// The updated builder. Selecting the stream alone samples the first
  /// request of every 1024 and retains up to 256 attempts at depth 32.
  pub fn with_allocation_stacks(
    mut self,
    policy: AllocationStackPolicy,
  ) -> Self {
    self.allocation_stacks = Some(policy);
    return self;
  }

  /// Configure the delay between process memory queries on a worker.
  ///
  /// # Arguments
  /// - `interval` - At least one millisecond, representable as a `u64`
  ///   nanosecond count. Defaults to one second.
  ///
  /// # Returns
  /// The updated builder. Requires `profiling-resources` and the resources
  /// stream. Slow queries skip missed periods without queuing more work.
  pub fn with_process_memory_interval(
    mut self,
    interval: std::time::Duration,
  ) -> Self {
    self.process_interval = Some(interval);
    return self;
  }

  /// Set the inclusive frame threshold for automatic captures.
  ///
  /// # Arguments
  /// - `threshold` - Positive duration, defaulting to 50 milliseconds.
  ///   Intentional waits are excluded from the trigger.
  ///
  /// # Returns
  /// The updated builder. This setting alone does not enable recording.
  pub fn with_hitch_threshold(
    mut self,
    threshold: std::time::Duration,
  ) -> Self {
    self.hitch_threshold = Some(threshold);
    return self;
  }

  /// Set how long to keep recording after each automatic trigger.
  ///
  /// # Arguments
  /// - `tail` - Additional recording time, defaulting to two seconds.
  ///   Zero closes the window at the trigger.
  ///
  /// # Returns
  /// The updated builder. Overlapping windows share a capture identity.
  pub fn with_capture_tail(mut self, tail: std::time::Duration) -> Self {
    self.capture_tail = Some(tail);
    return self;
  }

  /// Limit the combined size of a continuous recording's segment files.
  ///
  /// The writer stops before the first segment that would exceed this
  /// limit. Completion reports the last saved range. The summary and index
  /// use additional space. By default only the segment count is capped.
  ///
  /// # Arguments
  /// - `bytes` - Positive budget including headers and checksums.
  ///
  /// # Returns
  /// The updated builder. Select [`CaptureMode::Continuous`] before building.
  pub fn with_segment_byte_limit(mut self, bytes: u64) -> Self {
    self.segment_byte_limit = Some(bytes);
    return self;
  }

  /// Set the retained time and storage budget for rolling or automatic capture.
  ///
  /// # Arguments
  /// - `duration` - Desired history before each request.
  ///   Defaults to five seconds.
  /// - `bytes` - Per-window detail budget. Defaults to 16 MiB. The event
  ///   limit also applies. Each frozen part has the same bound.
  ///
  /// # Returns
  /// The updated builder. This setting alone does not select rolling mode.
  pub fn with_history(
    mut self,
    duration: std::time::Duration,
    bytes: usize,
  ) -> Self {
    self.history = Some((duration, bytes));
    return self;
  }

  /// Select the complete set of streams for each recording.
  ///
  /// # Arguments
  /// - `streams` - A nonempty list of compiled measurement sources.
  ///   Heap probes require explicit selection here or through their
  ///   individual options. Select `ProfileStream::AllocationScopes` with
  ///   `profiling-allocation-scopes` to retain scope identities independently
  ///   of timing. Other compiled streams participate by default.
  ///
  /// # Returns
  /// The updated builder. A later call replaces the previous selection.
  pub fn with_streams(mut self, streams: &[ProfileStream]) -> Self {
    self.streams = Some(streams.to_vec());
    return self;
  }

  /// Select additional measurements for specific streams.
  ///
  /// Detail is off by default. Runtime detail measures each dispatched
  /// event and its listener callbacks with `profiling-runtime-detail`.
  /// Render detail times individual commands and resource uploads with
  /// `profiling-render-detail`. GPU detail times nonempty draws
  /// with `profiling-gpu-detail` on capable devices and preserves
  /// pass measurements when draw queries are unavailable. Physics detail
  /// times substeps and spatial queries with `physics-2d` and
  /// `profiling-physics-detail`. Each selection requires its standard
  /// stream. Audio detail measures
  /// playback controls with `audio-playback` and `profiling-audio-detail`.
  ///
  /// # Arguments
  /// - `streams` - Enabled streams with compiled detail support.
  ///
  /// # Returns
  /// The updated builder. An empty list restores standard measurements.
  pub fn with_detail(mut self, streams: &[ProfileStream]) -> Self {
    self.detail = streams.to_vec();
    return self;
  }

  /// Collect backend error reports during encoding and submission.
  ///
  /// Requires `profiling-render-errors` and the render stream. Captured
  /// errors reach the renderer instead of the default backend handler.
  /// This option is off by default, including in full profiler builds.
  ///
  /// # Arguments
  /// - `enabled` - Whether to check both phases for backend reports.
  ///
  /// # Returns
  /// The updated builder. A clean check cannot prove device completion.
  pub fn with_render_error_tracking(mut self, enabled: bool) -> Self {
    self.render_errors = enabled;
    return self;
  }

  /// Set bounded recording storage before reserving any buffers.
  ///
  /// # Arguments
  /// - `limits` - Thread, queue and retained-event limits.
  ///
  /// # Returns
  /// The updated builder. Validation occurs in [`Self::build`].
  pub fn with_limits(mut self, limits: RecordingLimits) -> Self {
    self.limits = limits;
    return self;
  }
}

#[cfg(feature = "profiling-core")]
impl ProfilerBuilder {
  /// Validate launch settings before reserving the process for recording.
  ///
  /// # Returns
  /// The selected capture mode, defaulting to manual for a new builder.
  ///
  /// # Errors
  /// Returns `ProfilerError::Invalid` for a malformed launch setting,
  /// incompatible options, invalid limits or a missing build feature.
  pub(super) fn validate_launch(&self) -> Result<CaptureMode, ProfilerError> {
    let mode = match &self.mode {
      None => CaptureMode::Manual,
      Some(Ok(mode)) => *mode,
      Some(Err(reason)) => {
        return Err(ProfilerError::Invalid(format!(
          "{reason}, choose off, manual, rolling, automatic or continuous"
        )));
      }
    };

    if mode == CaptureMode::Automatic
      && (!cfg!(feature = "profiling-runtime")
        || !self.selected(ProfileStream::Runtime))
    {
      return Err(ProfilerError::Invalid(
        "LAMBDA_PROFILE=automatic requires profiling-runtime \
         and the runtime stream"
          .into(),
      ));
    }

    self.validate_memory_settings()?;
    self.validate_capture_settings(mode)?;
    self.validate_detail_settings()?;
    self.validate_streams()?;

    return Ok(mode);
  }

  /// Check heap instrumentation and process sampling independently.
  ///
  /// # Returns
  /// Success when every requested memory option has a compatible stream.
  ///
  /// # Errors
  /// Reports unsupported streams, conflicting settings, invalid stack
  /// filters or a sampling interval outside the supported range.
  fn validate_memory_settings(&self) -> Result<(), ProfilerError> {
    if let Some(policy) = self.allocation_stacks {
      if !cfg!(feature = "profiling-allocation-stacks")
        || !self.selected(ProfileStream::AllocationStacks)
      {
        return Err(ProfilerError::Invalid(
          "enable profiling-allocation-stacks and include the \
           allocation stacks stream"
            .into(),
        ));
      }

      if policy.every == 0
        || policy.minimum_bytes == 0
        || policy.maximum_bytes < policy.minimum_bytes
      {
        return Err(ProfilerError::Invalid(
          "allocation stacks require every >= 1 and 1 <= \
           minimum_bytes <= maximum_bytes"
            .into(),
        ));
      }

      if !(1..=32).contains(&policy.depth)
        || !(1..=256).contains(&policy.capacity)
      {
        return Err(ProfilerError::Invalid(
          "allocation stacks require depth 1..=32 and capacity 1..=256".into(),
        ));
      }

      if policy
        .scope
        .is_some_and(|label| label.trim().is_empty() || label.len() > 256)
      {
        return Err(ProfilerError::Invalid(
          "allocation stack scope must be nonblank and at most 256 bytes"
            .into(),
        ));
      }
    }

    if self.allocation_totals == Some(true)
      && (!cfg!(feature = "profiling-allocations")
        || !self.selected(ProfileStream::Allocations))
    {
      return Err(ProfilerError::Invalid(
        "enable profiling-allocations and include the allocations stream"
          .into(),
      ));
    }

    if self.allocation_totals == Some(false)
      && self.streams.is_some()
      && self.selected(ProfileStream::Allocations)
    {
      return Err(ProfilerError::Invalid(
        "remove the explicitly disabled allocations stream from with_streams"
          .into(),
      ));
    }

    if let Some(interval) = self.process_interval {
      if !cfg!(feature = "profiling-resources")
        || !self.selected(ProfileStream::Resources)
      {
        return Err(ProfilerError::Invalid(
          "enable profiling-resources and select the resources \
           stream for process memory"
            .into(),
        ));
      }
      if interval < std::time::Duration::from_millis(1)
        || u64::try_from(interval.as_nanos()).is_err()
      {
        return Err(ProfilerError::Invalid(
          "process memory interval must fit in 1 millisecond to \
           u64::MAX nanoseconds"
            .into(),
        ));
      }
    }

    return Ok(());
  }

  /// Check capture durations and continuous recording support.
  ///
  /// # Arguments
  /// - `mode` - Mode resolved from the builder and launch settings.
  ///
  /// # Returns
  /// Success when the selected mode and both durations are representable.
  ///
  /// # Errors
  /// Reports an invalid threshold or tail, or missing segment support.
  fn validate_capture_settings(
    &self,
    mode: CaptureMode,
  ) -> Result<(), ProfilerError> {
    if self.hitch_threshold.is_some_and(|duration| {
      duration.is_zero() || duration.as_nanos() > i64::MAX as u128
    }) {
      return Err(ProfilerError::Invalid(
        "hitch threshold must fit in 1 to i64::MAX nanoseconds".into(),
      ));
    }
    if self
      .capture_tail
      .is_some_and(|duration| duration.as_nanos() > i64::MAX as u128)
    {
      return Err(ProfilerError::Invalid(
        "capture tail must fit in 0 to i64::MAX nanoseconds".into(),
      ));
    }

    if mode == CaptureMode::Continuous
      && !cfg!(feature = "profiling-continuous")
    {
      return Err(ProfilerError::Invalid(
        "LAMBDA_PROFILE=continuous requires profiling-continuous".into(),
      ));
    }

    return Ok(());
  }

  /// Check diagnostics and detailed probes against the selected streams.
  ///
  /// # Returns
  /// Success when each requested probe can run with this configuration.
  ///
  /// # Errors
  /// Identifies the first missing stream, feature or subsystem.
  fn validate_detail_settings(&self) -> Result<(), ProfilerError> {
    if self.render_errors
      && (!cfg!(feature = "profiling-render-errors")
        || !self.selected(ProfileStream::Render))
    {
      return Err(ProfilerError::Invalid(
        "enable profiling-render-errors and select the render \
         stream for backend reports"
          .into(),
      ));
    }

    for stream in &self.detail {
      if !self.selected(*stream) {
        return Err(ProfilerError::Invalid(format!(
          "select the {stream:?} stream before requesting detail"
        )));
      }

      match stream {
        ProfileStream::Audio
          if cfg!(all(
            feature = "profiling-audio-detail",
            feature = "audio-playback"
          )) => {}
        ProfileStream::Audio => {
          return Err(ProfilerError::Invalid(
            "enable audio-playback and profiling-audio-detail for \
             playback operations"
              .into(),
          ));
        }
        ProfileStream::Physics if super::PHYSICS_DETAIL_COMPILED => {}
        ProfileStream::Physics => {
          return Err(ProfilerError::Invalid(
            "enable physics-2d and profiling-physics-detail for \
             substeps and queries"
              .into(),
          ));
        }
        ProfileStream::Gpu if cfg!(feature = "profiling-gpu-detail") => {}
        ProfileStream::Gpu => {
          return Err(ProfilerError::Invalid(
            "enable profiling-gpu-detail to request GPU draw timing".into(),
          ));
        }
        ProfileStream::Render if cfg!(feature = "profiling-render-detail") => {}
        ProfileStream::Render => {
          return Err(ProfilerError::Invalid(
            "enable profiling-render-detail for individual commands and uploads"
              .into(),
          ));
        }
        ProfileStream::Runtime
          if cfg!(feature = "profiling-runtime-detail") => {}
        ProfileStream::Runtime => {
          return Err(ProfilerError::Invalid(
            "enable profiling-runtime-detail for individual runtime operations"
              .into(),
          ));
        }
        _ => {
          return Err(ProfilerError::Invalid(format!(
            "detail is unavailable for {stream:?}"
          )));
        }
      }
    }

    return Ok(());
  }

  /// Check explicit stream selections against the compiled subsystems.
  ///
  /// # Returns
  /// Success for the implicit defaults or a supported nonempty selection.
  ///
  /// # Errors
  /// Reports an empty selection or the first unavailable stream.
  fn validate_streams(&self) -> Result<(), ProfilerError> {
    if let Some(selected) = &self.streams {
      if selected.is_empty() {
        return Err(ProfilerError::Invalid(
          "select at least one profiling stream".into(),
        ));
      }

      for stream in selected {
        let missing = match stream {
          ProfileStream::AllocationStacks
            if !cfg!(feature = "profiling-allocation-stacks") =>
          {
            "profiling-allocation-stacks"
          }
          ProfileStream::AllocationScopes
            if !cfg!(feature = "profiling-allocation-scopes") =>
          {
            "profiling-allocation-scopes"
          }
          ProfileStream::Allocations
            if !cfg!(feature = "profiling-allocations") =>
          {
            "profiling-allocations"
          }
          ProfileStream::Resources
            if !cfg!(feature = "profiling-resources") =>
          {
            "profiling-resources"
          }
          ProfileStream::Audio if !cfg!(feature = "profiling-audio") => {
            "profiling-audio"
          }
          ProfileStream::Audio
            if !cfg!(any(
              feature = "audio-output-device",
              feature = "audio-sound-buffer-wav",
              feature = "audio-sound-buffer-vorbis",
            )) =>
          {
            return Err(ProfilerError::Invalid(
              "select an audio path with audio-output-device, \
               audio-sound-buffer-wav or audio-sound-buffer-vorbis"
                .into(),
            ));
          }
          ProfileStream::Physics if !cfg!(feature = "physics-2d") => {
            "physics-2d"
          }
          ProfileStream::Physics if !cfg!(feature = "profiling-physics") => {
            "profiling-physics"
          }
          ProfileStream::Runtime if !cfg!(feature = "profiling-runtime") => {
            "profiling-runtime"
          }
          ProfileStream::Render if !cfg!(feature = "profiling-render") => {
            "profiling-render"
          }
          ProfileStream::Gpu if !cfg!(feature = "profiling-gpu") => {
            "profiling-gpu"
          }
          _ => continue,
        };

        return Err(ProfilerError::Invalid(format!(
          "enable the lambda-rs {missing} feature to record {stream:?}"
        )));
      }
    }

    return Ok(());
  }

  /// With no list, availability is implicit. Heap streams still need opt-in.
  ///
  /// # Arguments
  /// - `stream` - Stream whose inclusion is being checked.
  ///
  /// # Returns
  /// True when the selection is implicit or explicitly contains this stream.
  pub(super) fn selected(&self, stream: ProfileStream) -> bool {
    return self
      .streams
      .as_ref()
      .is_none_or(|list| list.contains(&stream));
  }
}
