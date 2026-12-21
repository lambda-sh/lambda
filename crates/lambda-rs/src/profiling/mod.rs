//! Record engine work and application measurements on one timeline.
//!
//! # Attach a profiler to an application
//!
//! Enable `profiling` on `lambda-rs` for standard instrumentation. Attach
//! the handle before building the runtime so the renderer can negotiate
//! supported pass timestamps. The runtime owns launch recordings and
//! finalizes them on exit. Keep a clone to inspect live snapshots.
//!
//! ```no_run
//! use lambda::{
//!   profiling::{ProfilerBuilder, ProfilerError},
//!   runtimes::ApplicationRuntimeBuilder,
//! };
//!
//! # fn configure(
//! #   builder: ApplicationRuntimeBuilder,
//! # ) -> Result<(), ProfilerError> {
//! let profiler = ProfilerBuilder::from_env().build()?;
//! let runtime = builder.with_profiler(profiler.clone()).build();
//! lambda::runtime::start_runtime(runtime);
//! # return Ok(());
//! # }
//! ```
//!
//! Set `LAMBDA_PROFILE=automatic` to retain a hitch and its surroundings.
//! The default trigger is 50 ms with five seconds of history and a
//! two-second tail, subject to capacity and session boundaries. Use
//! `continuous` to write segments throughout the run, or `rolling` to save
//! recent events with [`Profiler::save_recent`]. Unset the variable or use
//! `off` to keep the attached profiler idle. `LAMBDA_PROFILE_DIR` overrides
//! the local session root, which defaults to `.cache/lambda/profiles/`.
//!
//! # Record an operation without a window
//!
//! [`ProfilerBuilder::new`] uses manual control and ignores launch settings.
//! This example needs only `profiling-core`. Without it, probes skip their
//! arguments and explicit controls report [`ProfilerError::Unavailable`].
//!
//! ```no_run
//! use lambda::profiling::{self, CounterAggregation, ProfilerBuilder};
//!
//! # fn main() -> Result<(), profiling::ProfilerError> {
//! let profiler = ProfilerBuilder::new()
//!   .with_counter("game.uploaded", "bytes", CounterAggregation::Sum)
//!   .build()?;
//! let recording = profiler.start()?;
//! {
//!   let _update = profiling::scope!("game.update");
//!   profiling::counter!("game.uploaded", 128);
//!   profiling::marker!("game.ready");
//! }
//! let directory = recording.stop()?.wait()?;
//! # return Ok(());
//! # }
//! ```
//!
//! Wait for completion outside the update, render and audio callbacks.
//! With `profiling-core`, use `Profiler::snapshot` for live readings and
//! `SessionReader::open(directory)` to inspect the saved session. Match
//! session identifiers and intervals before comparing values. A missing
//! measurement may indicate unavailable hardware or expired history.
//! Check coverage and dropped counts before interpreting a spike.

#[cfg(feature = "profiling-core")]
mod active;
#[cfg(feature = "profiling-allocator")]
mod allocator;
#[cfg(all(
  feature = "audio-output-device",
  feature = "profiling-allocation-stacks"
))]
pub(crate) use allocator::stacks::AudioGuard;
#[cfg(feature = "profiling-allocator")]
pub use allocator::ProfilingAllocator;
#[cfg(feature = "profiling-heap-baseline")]
pub use allocator::StartupHeap;
#[cfg(feature = "profiling-core")]
mod history;
#[cfg(feature = "profiling-core")]
pub use history::{
  FrameDraw,
  FrameEvent,
  FrameInspection,
  FramePass,
  FramePeak,
  FramePercentile,
  FrameTrend,
  PerformanceBaseline,
  PerformanceChange,
  PerformanceComparison,
  RecoveredSession,
  SessionReader,
};
mod launch;
pub use launch::{
  AllocationStackPolicy,
  CaptureMode,
  ProfileStream,
  RecordingLimits,
};
mod probes;
#[cfg(feature = "profiling-core")]
mod snapshot;
#[cfg(all(
  feature = "profiling-audio",
  any(
    feature = "audio-output-device",
    feature = "audio-sound-buffer-wav",
    feature = "audio-sound-buffer-vorbis"
  )
))]
pub(crate) use active::audio;
#[cfg(feature = "profiling-gpu")]
pub(crate) use active::gpu;
#[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
pub(crate) use active::physics;
#[cfg(feature = "profiling-render")]
pub(crate) use active::render;
#[cfg(feature = "profiling-resources")]
pub(crate) use active::resources;
#[cfg(any(
  feature = "profiling-runtime",
  feature = "profiling-render",
  feature = "profiling-gpu",
  all(feature = "physics-2d", feature = "profiling-physics")
))]
pub(crate) use active::RuntimeFrame;
#[cfg(feature = "profiling-core")]
pub use snapshot::{
  AllocationStackSample,
  AllocationStackStatus,
  AllocationStacks,
  AllocationTotals,
  AllocationVolume,
  ContinuousOutput,
  CounterStatistics,
  DrawStatistics,
  GpuDrawSupport,
  PassStatistics,
  ProcessMemory,
  ProcessMemoryStatus,
  ProfileSnapshot,
  ProfilerBuffers,
  ScopeStatistics,
  SnapshotWindow,
  StreamInterval,
  StreamStatus,
};

/// True when this build can time individual 2D substeps and spatial queries.
pub const PHYSICS_DETAIL_COMPILED: bool = cfg!(all(
  feature = "physics-2d",
  feature = "profiling-physics-detail"
));

/// True when Lambda can request pass timing at device creation.
/// Actual availability depends on the selected device.
pub const GPU_TIMING_COMPILED: bool = cfg!(feature = "profiling-gpu");

use std::{
  error::Error,
  fmt,
  marker::PhantomData,
  path::PathBuf,
  rc::Rc,
};

#[cfg(feature = "profiling-core")]
use lambda_profiler::recording::{
  ManualConfig,
  ManualSession,
  SessionError,
};
pub use probes::ScopeGuard;

pub use crate::{
  lambda_profile_counter as counter,
  lambda_profile_marker as marker,
  lambda_profile_scope as scope,
};

/// How a summary combines observations of an application counter.
/// Detailed traces retain each individual sample within the capture limits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CounterAggregation {
  /// Keep the most recent sample by timestamp.
  #[default]
  Last,
  /// Add all observed values.
  Sum,
  /// Keep the largest value.
  Maximum,
  /// Count observations independently of their values.
  Count,
}

/// A configuration, session ownership or capture failure.
#[derive(Debug)]
pub enum ProfilerError {
  /// The application did not compile the required profiling feature.
  Unavailable,
  /// Another recording already owns the process.
  Busy,
  /// The requested configuration is invalid.
  Invalid(String),
  /// A producer, consumer or output file failed.
  Recording(String),
}

impl fmt::Display for ProfilerError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::Unavailable => formatter
        .write_str("enable the lambda-rs profiling-core feature to record"),
      Self::Busy => formatter
        .write_str("a recording is active, stop it before starting another"),
      Self::Invalid(reason) | Self::Recording(reason) => {
        formatter.write_str(reason)
      }
    };
  }
}

impl Error for ProfilerError {}

/// Map session failures to errors an application can handle.
///
/// # Arguments
/// - `error` - Failure reported by the recorder.
///
/// # Returns
/// An explicit busy or configuration error, or a recording diagnostic.
#[cfg(feature = "profiling-core")]
fn translate(error: SessionError) -> ProfilerError {
  return match error {
    SessionError::Busy => ProfilerError::Busy,
    SessionError::Invalid(reason) => ProfilerError::Invalid(reason.into()),
    _ => ProfilerError::Recording(error.to_string()),
  };
}

/// Application context for distinguishing comparable recordings.
///
/// Use stable non-sensitive labels. Missing values remain unknown. The
/// recorder separately supplies the host platform and effective settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionContext {
  /// Revision or build identifier for the running application.
  pub build: Option<String>,
  /// Scene or benchmark name.
  pub workload: Option<String>,
  /// Processor and graphics device description.
  pub hardware: Option<String>,
  /// Initial render size in physical pixels.
  pub resolution: Option<[u32; 2]>,
  /// Actual presentation mode for the workload, when known.
  pub presentation: Option<String>,
}

/// Configure a reusable profiler outside application callbacks.
#[derive(Default)]
pub struct ProfilerBuilder {
  /// Application labels to persist with each session.
  context: SessionContext,
  /// Local recording root, falling back to the project cache.
  directory: Option<PathBuf>,
  /// Requested mode or the launch error retained until validation.
  mode: Option<Result<CaptureMode, String>>,
  /// Explicit stream selection, or the defaults when absent.
  streams: Option<Vec<ProfileStream>>,
  /// Streams that also require their detailed probes.
  detail: Vec<ProfileStream>,
  /// Explicit override for allocation counts and byte totals.
  allocation_totals: Option<bool>,
  /// Filters and sampling rate for allocation stack walks.
  allocation_stacks: Option<AllocationStackPolicy>,
  /// Whether to retain diagnostics from failed rendering operations.
  render_errors: bool,
  /// Capacity limits checked before the session allocates buffers.
  limits: RecordingLimits,
  /// Maximum bytes per continuous recording segment.
  segment_byte_limit: Option<u64>,
  /// Rolling history duration and byte budget, in that order.
  history: Option<(std::time::Duration, usize)>,
  /// Time between process memory samples.
  process_interval: Option<std::time::Duration>,
  /// Minimum frame duration that triggers an automatic capture.
  hitch_threshold: Option<std::time::Duration>,
  /// Time to retain after an automatic trigger.
  capture_tail: Option<std::time::Duration>,
  /// Whether to suppress device timestamp requests during setup.
  #[cfg(feature = "profiling-gpu")]
  disable_timestamps: bool,
  /// Counter names, units and aggregation rules registered at startup.
  counters: Vec<(String, String, CounterAggregation)>,
}

impl ProfilerBuilder {
  /// Identify a workload for saved history and later comparisons.
  ///
  /// # Arguments
  /// - `context` - Optional build, scene, device, and display information.
  ///   Each supplied label must be nonblank and at most 256 bytes.
  ///
  /// # Returns
  /// The builder with the replacement context.
  pub fn with_session_context(mut self, context: SessionContext) -> Self {
    self.context = context;
    return self;
  }

  /// Prepare default settings for manual recording.
  ///
  /// # Returns
  /// A builder using `.cache/lambda/profiles` as the session root.
  pub fn new() -> Self {
    return Self::default();
  }

  /// Control optional device timestamp negotiation for attached runtimes.
  ///
  /// # Arguments
  /// - `enabled` - Request timestamps when compiled in (the default).
  ///   Disable to keep recording host events on an uninstrumented device.
  ///
  /// # Returns
  /// The updated builder. This never enables a compiled-out capability.
  pub fn with_gpu_timestamps(self, enabled: bool) -> Self {
    #[cfg(feature = "profiling-gpu")]
    return Self {
      disable_timestamps: !enabled,
      ..self
    };
    #[cfg(not(feature = "profiling-gpu"))]
    {
      let _ = enabled;
      return self;
    }
  }

  /// Choose where to create session directories.
  ///
  /// # Arguments
  /// - `directory` - Parent directory for local recordings.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_output_directory(
    mut self,
    directory: impl Into<PathBuf>,
  ) -> Self {
    self.directory = Some(directory.into());
    return self;
  }

  /// Override the unit and summary rule for one static counter label.
  ///
  /// # Arguments
  /// - `name` - Unique label used in `counter!`.
  /// - `unit` - Measurement unit, such as `bytes`.
  /// - `aggregation` - How to combine samples in the summary.
  ///
  /// # Returns
  /// The updated builder. Other counters keep the last sample in `count` units.
  pub fn with_counter(
    mut self,
    name: &str,
    unit: &str,
    aggregation: CounterAggregation,
  ) -> Self {
    self
      .counters
      .push((name.to_owned(), unit.to_owned(), aggregation));
    return self;
  }

  /// Validate settings without starting a session or touching the filesystem.
  ///
  /// # Returns
  /// A reusable handle for the selected capture mode. In manual mode,
  /// call [`Profiler::start`] to begin recording. An attached runtime starts
  /// rolling, automatic and continuous recordings at launch unless the
  /// application has already started one with this handle.
  /// [`CaptureMode::Off`] keeps probes idle and rejects explicit starts.
  ///
  /// # Errors
  /// Reports missing build support, duplicate names or invalid settings.
  pub fn build(self) -> Result<Profiler, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
    #[cfg(feature = "profiling-core")]
    return active::build(self);
  }
}

/// A reusable configuration. Attach a clone to the runtime and retain
/// the original handle for manual recording control.
#[derive(Clone)]
pub struct Profiler {
  /// Validated settings shared by handles across successive recordings.
  #[cfg(feature = "profiling-core")]
  config: std::sync::Arc<ManualConfig>,
  /// Shared slot for the current session's background workers.
  #[cfg(feature = "profiling-core")]
  workers: std::sync::Arc<std::sync::Mutex<Option<active::Workers>>>,
  /// Shared source of immutable snapshots for live readers.
  #[cfg(feature = "profiling-core")]
  snapshots: lambda_profiler::recording::Snapshots,
  /// Retention bounds for modes that keep recent event history.
  #[cfg(feature = "profiling-core")]
  history: Option<lambda_profiler::recording::HistoryLimits>,
  /// Validated capture mode used when a recording starts.
  mode: CaptureMode,
  /// Whether application scopes, counters and markers are active.
  #[cfg(feature = "profiling-core")]
  application: bool,
  /// Whether the allocator should count requests and bytes.
  #[cfg(feature = "profiling-allocations")]
  allocation_totals: bool,
  /// Whether to attribute allocation volume to the active scope.
  #[cfg(feature = "profiling-allocation-scopes")]
  allocation_scopes: bool,
  /// Active stack selection policy, absent when stack collection is off.
  #[cfg(feature = "profiling-allocation-stacks")]
  allocation_stacks: Option<AllocationStackPolicy>,
  /// Process sampling interval, absent when sampling is disabled.
  #[cfg(feature = "profiling-resources")]
  process_interval: Option<std::time::Duration>,
  /// Whether to collect rendering measurements on the calling thread.
  #[cfg(feature = "profiling-render")]
  render: bool,
  /// Whether to record audio activity for this configuration.
  #[cfg(all(
    feature = "profiling-audio",
    any(
      feature = "audio-output-device",
      feature = "audio-sound-buffer-wav",
      feature = "audio-sound-buffer-vorbis"
    )
  ))]
  audio: bool,
  /// Whether to time individual playback operations.
  #[cfg(all(feature = "profiling-audio-detail", feature = "audio-playback"))]
  audio_detail: bool,
  /// Whether to record simulation steps and collision statistics.
  #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
  physics: bool,
  /// Whether to time physics substeps and queries.
  #[cfg(all(feature = "physics-2d", feature = "profiling-physics-detail"))]
  physics_detail: bool,
  /// Whether to record individual rendering commands.
  #[cfg(feature = "profiling-render-detail")]
  render_detail: bool,
  /// Whether to retain render error diagnostics.
  #[cfg(feature = "profiling-render-errors")]
  render_errors: bool,
  /// Whether to measure frame pacing and component phases.
  #[cfg(feature = "profiling-runtime")]
  runtime: bool,
  /// Whether to time individual runtime operations.
  #[cfg(feature = "profiling-runtime-detail")]
  runtime_detail: bool,
  /// Trigger settings for automatic capture, absent in other modes.
  #[cfg(feature = "profiling-runtime")]
  automatic: Option<active::HitchPolicy>,
  /// Whether to collect device timings for submitted work.
  #[cfg(feature = "profiling-gpu")]
  gpu: bool,
  /// Whether device setup should request optional timestamp features.
  #[cfg(feature = "profiling-gpu")]
  pub(crate) request_timestamps: bool,
  /// Whether to request and record individual draw timestamps.
  #[cfg(feature = "profiling-gpu-detail")]
  pub(crate) gpu_detail: bool,
}

/// Registration for the calling worker. Drop it after the last probe on
/// this thread and before stopping the session.
#[must_use]
pub struct ThreadRegistration {
  /// Session that owns this registration, even if another starts later.
  #[cfg(feature = "profiling-core")]
  session: lambda_profiler::SessionId,
  /// Keep the registration on the thread whose local state it clears.
  local: PhantomData<Rc<()>>,
}

#[cfg(feature = "profiling-core")]
impl Drop for ThreadRegistration {
  fn drop(&mut self) {
    active::release_worker(self.session);
  }
}

impl Profiler {
  /// Register the calling worker for application probes in the active session.
  ///
  /// Call once per worker outside measured work. Keep the returned guard
  /// until all scopes have closed. Register again for each new recording.
  ///
  /// # Returns
  /// A thread-bound registration for this session.
  ///
  /// # Errors
  /// Reports unavailable profiling, inactive sessions, duplicate registration
  /// or exhausted thread capacity.
  pub fn register_thread(&self) -> Result<ThreadRegistration, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
    #[cfg(feature = "profiling-core")]
    return Ok(ThreadRegistration {
      session: active::register_worker(self)?,
      local: PhantomData,
    });
  }

  /// Read the effective launch policy after applying explicit settings.
  ///
  /// # Returns
  /// The policy validated by the builder.
  pub fn mode(&self) -> CaptureMode {
    return self.mode;
  }

  /// Check for a missing allocator before starting a heap recording.
  ///
  /// Availability means that at least one request has passed through
  /// `ProfilingAllocator` in this process. This check cannot prove that
  /// every external library routes its allocations through the wrapper.
  /// Process and logical resource measurements remain independent.
  ///
  /// # Returns
  /// Installation guidance if a requested heap stream has no observed
  /// wrapper, or `None` when no wrapper is required or one was observed.
  pub fn allocator_diagnostic(&self) -> Option<&'static str> {
    #[cfg(any(
      feature = "profiling-allocations",
      feature = "profiling-allocation-scopes",
      feature = "profiling-allocation-stacks"
    ))]
    if self.track_heap() {
      return allocator::totals::diagnostic();
    }
    return None;
  }

  /// Request recent history from the attached runtime on its recording thread.
  ///
  /// # Returns
  /// A handle that remains usable while the runtime continues recording.
  ///
  /// # Errors
  /// Reports missing support, a different active owner or a pending save.
  pub fn save_recent(&self) -> Result<CaptureCompletion, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
    #[cfg(feature = "profiling-core")]
    return active::save_recent(self);
  }

  /// Start an attached launch session only when the host has not already
  /// started this handle. Explicit host recordings remain host-owned.
  ///
  /// # Returns
  /// A runtime-owned recording, or `None` in off or manual mode or when this
  /// handle already owns the session.
  ///
  /// # Errors
  /// Propagates startup errors such as an occupied recorder or unavailable
  /// worker resources.
  #[cfg(feature = "profiling-core")]
  pub(crate) fn launch(&self) -> Result<Option<Recording>, ProfilerError> {
    if matches!(self.mode, CaptureMode::Off | CaptureMode::Manual)
      || active::owns(self)
    {
      return Ok(None);
    }
    return self.start().map(Some);
  }

  /// Check whether this build and session both select heap totals.
  ///
  /// # Returns
  /// True when allocation counts and byte totals are enabled.
  #[cfg(any(
    feature = "profiling-allocations",
    feature = "profiling-allocation-stacks",
    feature = "profiling-allocation-scopes"
  ))]
  fn track_totals(&self) -> bool {
    #[cfg(feature = "profiling-allocations")]
    return self.allocation_totals;
    #[cfg(not(feature = "profiling-allocations"))]
    return false;
  }

  /// Check whether the session needs the allocator hook.
  ///
  /// # Returns
  /// True if totals, scope attribution or stack sampling are active.
  #[cfg(any(
    feature = "profiling-allocations",
    feature = "profiling-allocation-stacks",
    feature = "profiling-allocation-scopes"
  ))]
  fn track_heap(&self) -> bool {
    #[cfg(feature = "profiling-allocation-scopes")]
    if self.allocation_scopes {
      return true;
    }
    #[cfg(feature = "profiling-allocation-stacks")]
    if self.allocation_stacks.is_some() {
      return true;
    }
    return self.track_totals();
  }

  /// Start a recording and attach the calling thread.
  ///
  /// With heap totals selected, setup waits for profiler threads to mark
  /// themselves as internal before counting application allocations. Start
  /// outside time-sensitive callbacks. Setup never waits for a sample.
  ///
  /// # Returns
  /// A thread-bound owner of the active recording.
  ///
  /// # Errors
  /// Reports an unavailable recorder, competing start or setup failure.
  pub fn start(&self) -> Result<Recording, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);

    #[cfg(feature = "profiling-core")]
    {
      if self.mode == CaptureMode::Off {
        return Err(ProfilerError::Invalid(
          "profiling is off, select manual to start a recording".into(),
        ));
      }

      // Take the opening balance before preparing recorder-owned storage.
      #[cfg(all(
        feature = "profiling-heap-baseline",
        any(
          feature = "profiling-allocations",
          feature = "profiling-allocation-stacks",
          feature = "profiling-allocation-scopes"
        )
      ))]
      let opening = allocator::startup::STARTUP.read();

      #[cfg(feature = "profiling-allocation-scopes")]
      let names = self.allocation_scopes.then(allocator::scopes::names);
      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes"
      ))]
      let (heap_ticket, heap) = if self.track_heap() {
        let (ticket, source) = allocator::totals::prepare(
          self.track_totals(),
          #[cfg(feature = "profiling-heap-baseline")]
          opening,
          #[cfg(feature = "profiling-allocation-scopes")]
          names.clone(),
          #[cfg(feature = "profiling-allocation-stacks")]
          self.allocation_stacks,
        )?;
        (ticket, Some(source))
      } else {
        (0, None)
      };
      #[cfg(not(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes"
      )))]
      let heap = None;

      let clock = lambda_platform::time::nanosecond_clock();
      #[cfg(feature = "profiling-gpu")]
      let (sender, source) = self.gpu.then(gpu::channel).unzip();
      #[cfg(feature = "profiling-gpu")]
      let source = source.map(|source| {
        Box::new(source) as Box<dyn lambda_profiler::recording::GpuSource>
      });
      #[cfg(not(feature = "profiling-gpu"))]
      let source = None;

      let streams: Vec<_> = [
        (ProfileStream::Application, self.application),
        #[cfg(feature = "profiling-allocations")]
        (ProfileStream::Allocations, self.allocation_totals),
        #[cfg(feature = "profiling-allocation-scopes")]
        (ProfileStream::AllocationScopes, self.allocation_scopes),
        #[cfg(feature = "profiling-allocation-stacks")]
        (
          ProfileStream::AllocationStacks,
          self.allocation_stacks.is_some(),
        ),
        #[cfg(feature = "profiling-resources")]
        (ProfileStream::Resources, self.process_interval.is_some()),
        #[cfg(all(
          feature = "profiling-audio",
          any(
            feature = "audio-output-device",
            feature = "audio-sound-buffer-wav",
            feature = "audio-sound-buffer-vorbis"
          )
        ))]
        (ProfileStream::Audio, self.audio),
        #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
        (ProfileStream::Physics, self.physics),
        #[cfg(feature = "profiling-render")]
        (ProfileStream::Render, self.render),
        #[cfg(feature = "profiling-runtime")]
        (ProfileStream::Runtime, self.runtime),
        #[cfg(feature = "profiling-gpu")]
        (ProfileStream::Gpu, self.gpu),
      ]
      .into_iter()
      .filter(|(_, enabled)| *enabled)
      .map(|(stream, _)| snapshot::source(stream))
      .collect();

      #[cfg(all(feature = "profiling-audio", feature = "audio-output-device"))]
      let (registration, samples) = if self.audio {
        let (registration, source) = audio::callback::prepare()?;
        (Some(registration), Some(source))
      } else {
        (None, None)
      };
      #[cfg(not(all(
        feature = "profiling-audio",
        feature = "audio-output-device"
      )))]
      let samples = None;

      #[cfg(feature = "profiling-resources")]
      let process = self.process_interval.map(|interval| {
        return lambda_profiler::recording::ProcessSampler::new(
          lambda_platform::process_memory::MEASURE,
          interval,
          lambda_platform::process_memory::sample,
        );
      });
      #[cfg(not(feature = "profiling-resources"))]
      let process = None;

      let session = ManualSession::start_with_samples(
        (*self.config).clone(),
        clock,
        source,
        Some((&self.snapshots, &streams)),
        self.history,
        lambda_profiler::recording::BackgroundSources {
          callbacks: samples,
          process,
          heap,
        },
      )
      .map_err(translate)?;

      active::attach(
        &session,
        self,
        #[cfg(feature = "profiling-allocation-scopes")]
        names,
        #[cfg(feature = "profiling-gpu")]
        sender,
      )?;

      #[cfg(all(feature = "profiling-audio", feature = "audio-output-device"))]
      if let Some(registration) = registration {
        registration.activate(session.clock());
      }
      // Release setup storage before opening the heap measurement window.
      drop(streams);

      #[cfg(any(
        feature = "profiling-allocations",
        feature = "profiling-allocation-stacks",
        feature = "profiling-allocation-scopes"
      ))]
      allocator::totals::activate(heap_ticket);

      return Ok(Recording {
        session: Some(session),
        local: PhantomData,
      });
    }
  }
}

/// The calling thread's active recording. Stop explicitly to observe errors.
#[must_use]
pub struct Recording {
  /// Active session consumed exactly once when stopping the recording.
  #[cfg(feature = "profiling-core")]
  session: Option<ManualSession>,
  /// Keep shutdown on the thread registered by the start operation.
  local: PhantomData<Rc<()>>,
}

impl Recording {
  /// Save the retained history without stopping this recording.
  ///
  /// # Returns
  /// A completion for this specific save.
  ///
  /// # Errors
  /// Reports an unavailable recorder, missing history or a pending save.
  pub fn save_recent(&self) -> Result<CaptureCompletion, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
    #[cfg(feature = "profiling-core")]
    return CaptureCompletion::request(
      self.session.as_ref().and_then(ManualSession::saver),
    );
  }

  /// Read the number of submitted passes still awaiting worker processing.
  ///
  /// # Returns
  /// A provisional count for this session, zero without GPU profiling.
  pub fn pending_gpu_passes(&self) -> usize {
    #[cfg(feature = "profiling-gpu")]
    return gpu::pending();
    #[cfg(not(feature = "profiling-gpu"))]
    return 0;
  }

  /// Stop collecting and schedule file publication on the consumer.
  ///
  /// # Returns
  /// A handle for polling or waiting outside application callbacks.
  ///
  /// # Errors
  /// Reports missing build support or a recording that has already ended.
  pub fn stop(self) -> Result<Completion, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
    #[cfg(feature = "profiling-core")]
    {
      let mut recording = self;
      let session = recording.session.take().ok_or_else(|| {
        return ProfilerError::Recording("recording has ended".into());
      })?;
      active::detach();
      return Ok(Completion {
        inner: session.stop(),
      });
    }
  }
}

#[cfg(feature = "profiling-core")]
impl Drop for Recording {
  fn drop(&mut self) {
    if let Some(session) = self.session.take() {
      active::detach();
      drop(session.stop());
    }
  }
}

/// Background publication of one rolling window.
#[must_use]
pub struct CaptureCompletion {
  /// Pending save operation for the selected capture window.
  #[cfg(feature = "profiling-core")]
  inner: lambda_profiler::recording::SavedCapture,
}

impl CaptureCompletion {
  /// Submit a timestamp without reading or copying the retained detail.
  ///
  /// # Arguments
  /// - `handle` - Current thread's rolling or automatic save endpoint, when
  ///   available.
  ///
  /// # Returns
  /// A pending completion for the requested capture.
  ///
  /// # Errors
  /// Reports a missing save endpoint or rejection of the save request.
  #[cfg(feature = "profiling-core")]
  fn request(
    handle: Option<&lambda_profiler::recording::SaveHandle>,
  ) -> Result<Self, ProfilerError> {
    let saver = handle.ok_or_else(|| {
      ProfilerError::Invalid(
        "start rolling or automatic recording on this thread \
         before saving history"
          .into(),
      )
    })?;
    return Ok(Self {
      inner: saver.save_recent().map_err(translate)?,
    });
  }

  /// Poll without waiting for disk activity.
  ///
  /// # Returns
  /// True after the writer finishes or encounters an error.
  pub fn is_finished(&self) -> bool {
    #[cfg(feature = "profiling-core")]
    return self.inner.is_finished();
    #[cfg(not(feature = "profiling-core"))]
    return true;
  }

  /// Wait for this capture outside application callbacks.
  ///
  /// # Returns
  /// The capture directory containing `trace.json`.
  ///
  /// # Errors
  /// Reports a failed publication or interrupted writer.
  pub fn wait(self) -> Result<PathBuf, ProfilerError> {
    #[cfg(feature = "profiling-core")]
    return self.inner.wait().map_err(translate);
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
  }
}

/// The background completion of a single session.
pub struct Completion {
  /// Finalization handle for the stopped session.
  #[cfg(feature = "profiling-core")]
  inner: lambda_profiler::recording::Completion,
}

impl Completion {
  /// Poll background work without waiting.
  ///
  /// # Returns
  /// True after completion, including a failed write.
  pub fn is_finished(&self) -> bool {
    #[cfg(not(feature = "profiling-core"))]
    return true;
    #[cfg(feature = "profiling-core")]
    return self.inner.is_finished();
  }

  /// Wait for publication outside latency-sensitive callbacks.
  ///
  /// # Returns
  /// The session directory with `summary.json` and any retained captures.
  ///
  /// # Errors
  /// Reports an unavailable recorder, invalid data or a failed write.
  pub fn wait(self) -> Result<PathBuf, ProfilerError> {
    #[cfg(not(feature = "profiling-core"))]
    return Err(ProfilerError::Unavailable);
    #[cfg(feature = "profiling-core")]
    return self.inner.wait().map_err(translate);
  }
}
