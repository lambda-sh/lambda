//! All probe state belongs to the registered thread. No global lock, name
//! lookup or allocation is needed when entering or leaving an operation.

#[cfg(all(
  feature = "profiling-audio",
  any(
    feature = "audio-output-device",
    feature = "audio-sound-buffer-wav",
    feature = "audio-sound-buffer-vorbis"
  )
))]
pub(crate) mod audio;
#[cfg(feature = "profiling-gpu")]
pub(crate) mod gpu;
#[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
pub(crate) mod physics;
#[cfg(feature = "profiling-render")]
pub(crate) mod render;
#[cfg(feature = "profiling-resources")]
pub(crate) mod resources;

#[cfg(feature = "profiling-runtime")]
mod pacing;
#[cfg(feature = "profiling-runtime")]
mod runtime;
use std::{
  cell::RefCell,
  collections::HashSet,
  num::NonZeroU64,
  thread,
};

#[cfg(any(
  feature = "profiling-runtime",
  feature = "profiling-render",
  feature = "profiling-gpu",
  all(feature = "physics-2d", feature = "profiling-physics")
))]
use lambda_platform::winit::EventLoopPolicy;
use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    Producer,
    SessionClock,
  },
  Aggregation,
  FrameId,
  MetricDefinition,
  MetricId,
  MetricKind,
  ScopeId,
  SessionId,
  Stream,
  Timestamp,
};
#[cfg(feature = "profiling-runtime")]
pub(super) use pacing::HitchPolicy;

use super::{
  translate,
  CounterAggregation,
  ProfileStream,
  Profiler,
  ProfilerBuilder,
  ProfilerError,
};

/// Check the labels and dimensions used to compare recordings.
///
/// # Arguments
/// - `context` - Optional application identity and presentation settings.
///
/// # Returns
/// Success if every supplied label and dimension fits the session format.
///
/// # Errors
/// Reports a blank or oversized label or a zero resolution dimension.
fn validate_context(
  context: &super::SessionContext,
) -> Result<(), ProfilerError> {
  for label in [
    &context.build,
    &context.workload,
    &context.hardware,
    &context.presentation,
  ]
  .into_iter()
  .flatten()
  {
    if label.trim().is_empty() || label.len() > 256 {
      return Err(ProfilerError::Invalid(
        "session labels must be nonblank and at most 256 bytes".into(),
      ));
    }
  }

  if context.resolution.is_some_and(|size| size.contains(&0)) {
    return Err(ProfilerError::Invalid(
      "session resolution must have positive width and height".into(),
    ));
  }

  return Ok(());
}

/// Reserve custom names before registering the engine's built-in counters.
///
/// # Arguments
/// - `config` - Dictionary receiving enabled application measurements.
/// - `names` - Names to check for collisions with engine metrics.
/// - `counters` - Application definitions in registration order.
/// - `application` - Whether to emit the validated definitions.
///
/// # Returns
/// Success after validating all definitions, including disabled counters.
///
/// # Errors
/// Reports excess definitions, invalid labels or units, or a duplicate key.
fn register_counters(
  config: &mut ManualConfig,
  names: &mut HashSet<String>,
  counters: Vec<(String, String, CounterAggregation)>,
  application: bool,
) -> Result<(), ProfilerError> {
  if counters.len() > 65_536 {
    return Err(ProfilerError::Invalid(
      "at most 65536 counters are supported".into(),
    ));
  }

  for (name, unit, rule) in counters {
    if name.trim().is_empty()
      || name.len() > 256
      || unit.trim().is_empty()
      || unit.len() > 256
    {
      return Err(ProfilerError::Invalid(
        "use nonempty counter names and units up to 256 bytes".into(),
      ));
    }

    if !names.insert(name.clone()) {
      return Err(ProfilerError::Invalid(format!(
        "counter {name} has multiple definitions"
      )));
    }
    if !application {
      continue;
    }

    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: name,
      unit,
      stream: Stream::Application,
      kind: MetricKind::Counter,
      aggregation: match rule {
        CounterAggregation::Last => Aggregation::Last,
        CounterAggregation::Sum => Aggregation::Sum,
        CounterAggregation::Maximum => Aggregation::Maximum,
        CounterAggregation::Count => Aggregation::Count,
      },
    });
  }

  return Ok(());
}

/// Resolve capture settings and register metrics before recording begins.
///
/// # Arguments
/// - `builder` - Application configuration with launch settings applied.
///
/// # Returns
/// A reusable profiler with matching runtime policy and session metadata.
///
/// # Errors
/// Reports invalid settings, unsupported probes, conflicting metric
/// definitions or storage limits the recorder cannot satisfy.
pub(super) fn build(
  builder: ProfilerBuilder,
) -> Result<Profiler, ProfilerError> {
  let mode = builder.validate_launch()?;

  let (duration, bytes) = builder
    .history
    .unwrap_or((std::time::Duration::from_secs(5), 16 * 1024 * 1024));
  let limits = lambda_profiler::recording::HistoryLimits { duration, bytes };
  let history = matches!(
    mode,
    super::CaptureMode::Rolling | super::CaptureMode::Automatic
  );
  if builder.history.is_some() || history {
    limits
      .capacity(builder.limits.max_events)
      .map_err(translate)?;
  }

  let context = &builder.context;
  validate_context(context)?;

  let application = builder.selected(ProfileStream::Application);
  #[cfg(feature = "profiling-allocation-stacks")]
  let allocation_stacks = builder.allocation_stacks.or_else(|| {
    return (builder.streams.is_some()
      && builder.selected(ProfileStream::AllocationStacks))
    .then(super::AllocationStackPolicy::default);
  });
  #[cfg(feature = "profiling-allocation-scopes")]
  let allocation_scopes = builder.streams.is_some()
    && builder.selected(ProfileStream::AllocationScopes);
  #[cfg(feature = "profiling-allocations")]
  let allocation_totals = builder.allocation_totals.unwrap_or_else(|| {
    return builder.streams.is_some()
      && builder.selected(ProfileStream::Allocations);
  });

  #[cfg(all(
    feature = "profiling-audio",
    any(
      feature = "audio-output-device",
      feature = "audio-sound-buffer-wav",
      feature = "audio-sound-buffer-vorbis"
    )
  ))]
  let audio = builder.selected(ProfileStream::Audio);
  #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
  let physics = builder.selected(ProfileStream::Physics);
  #[cfg(feature = "profiling-render")]
  let render = builder.selected(ProfileStream::Render);
  #[cfg(feature = "profiling-runtime")]
  let runtime = builder.selected(ProfileStream::Runtime);
  #[cfg(feature = "profiling-gpu")]
  let gpu = builder.selected(ProfileStream::Gpu);

  #[cfg(feature = "profiling-resources")]
  let process_interval =
    builder.selected(ProfileStream::Resources).then(|| {
      return builder
        .process_interval
        .unwrap_or(std::time::Duration::from_secs(1));
    });

  #[cfg(feature = "profiling-runtime")]
  let automatic =
    (mode == super::CaptureMode::Automatic).then(|| HitchPolicy {
      threshold_ns: builder
        .hitch_threshold
        .unwrap_or(std::time::Duration::from_millis(50))
        .as_nanos() as u64,
      tail_ns: builder
        .capture_tail
        .unwrap_or(std::time::Duration::from_secs(2))
        .as_nanos() as u64,
    });

  let mut config = ManualConfig {
    continuous: mode == super::CaptureMode::Continuous,
    segment_byte_limit: builder.segment_byte_limit,
    metadata: lambda_profiler::SessionMetadata {
      build: context.build.clone(),
      workload: context.workload.clone(),
      hardware: context.hardware.clone(),
      resolution: context.resolution,
      presentation: context.presentation.clone(),
      mode: format!("{mode:?}").to_ascii_lowercase(),
      detail: builder
        .detail
        .iter()
        .copied()
        .map(super::snapshot::source)
        .collect(),
      #[cfg(feature = "profiling-runtime")]
      threshold_ns: automatic.map(|policy| policy.threshold_ns),
      #[cfg(feature = "profiling-runtime")]
      tail_ns: automatic.map(|policy| policy.tail_ns),
      ..Default::default()
    },
    threads: builder.limits.threads,
    capacity: builder.limits.capacity,
    max_events: builder.limits.max_events,
    ..ManualConfig::default()
  };

  if let Some(directory) = builder.directory {
    if directory.as_os_str().is_empty() {
      return Err(ProfilerError::Invalid(
        "LAMBDA_PROFILE_DIR requires a nonempty output directory".into(),
      ));
    }
    config.directory = directory;
  }

  let mut names = HashSet::new();
  register_counters(&mut config, &mut names, builder.counters, application)?;

  #[cfg(feature = "profiling-runtime")]
  if runtime {
    runtime::register(&mut config, &names)?;
  }

  #[cfg(feature = "profiling-render")]
  if render {
    render::register(&mut config, &names)?;
  }

  #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
  if physics {
    physics::register(&mut config, &names)?;
  }

  #[cfg(all(feature = "profiling-audio", feature = "audio-output-device"))]
  if audio {
    audio::register(&mut config, &names)?;
  }

  #[cfg(feature = "profiling-resources")]
  if process_interval.is_some() {
    resources::register(&mut config, &names)?;
  }

  #[cfg(feature = "profiling-resources")]
  if let (Some(_), Some(key)) =
    (process_interval, lambda_platform::process_memory::MEASURE)
  {
    if names.contains(key)
      || names.contains("memory.process.unavailable")
      || config.metrics.len() == 65_536
    {
      return Err(ProfilerError::Invalid(format!(
        "reserve a free process memory definition for {key} \
         and memory.process.unavailable"
      )));
    }
    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: key.into(),
      unit: "bytes".into(),
      stream: Stream::Resources,
      kind: MetricKind::Counter,
      aggregation: Aggregation::Last,
    });
  }

  #[cfg(feature = "profiling-allocations")]
  if allocation_totals {
    for (key, unit) in lambda_profiler::recording::HEAP_METRICS {
      if names.contains(key) || config.metrics.len() == 65_536 {
        return Err(ProfilerError::Invalid(format!(
          "reserve a free heap counter definition for {key}"
        )));
      }
      config.metrics.push(MetricDefinition {
        id: MetricId(config.metrics.len() as u32 + 1),
        key: key.into(),
        unit: unit.into(),
        stream: Stream::Allocations,
        kind: MetricKind::Counter,
        aggregation: Aggregation::Last,
      });
    }
  }

  config.validate_limits().map_err(translate)?;

  return Ok(Profiler {
    #[cfg(feature = "profiling-allocations")]
    allocation_totals,
    #[cfg(feature = "profiling-allocation-scopes")]
    allocation_scopes,
    #[cfg(feature = "profiling-allocation-stacks")]
    allocation_stacks,
    #[cfg(feature = "profiling-resources")]
    process_interval,
    #[cfg(all(
      feature = "profiling-audio",
      any(
        feature = "audio-output-device",
        feature = "audio-sound-buffer-wav",
        feature = "audio-sound-buffer-vorbis"
      )
    ))]
    audio,
    #[cfg(all(
      feature = "profiling-audio-detail",
      feature = "audio-playback"
    ))]
    audio_detail: builder.detail.contains(&ProfileStream::Audio),
    #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
    physics,
    #[cfg(all(feature = "physics-2d", feature = "profiling-physics-detail"))]
    physics_detail: builder.detail.contains(&ProfileStream::Physics),
    #[cfg(feature = "profiling-render")]
    render,
    #[cfg(feature = "profiling-render-detail")]
    render_detail: builder.detail.contains(&ProfileStream::Render),
    #[cfg(feature = "profiling-render-errors")]
    render_errors: builder.render_errors,
    #[cfg(feature = "profiling-runtime-detail")]
    runtime_detail: builder.detail.contains(&ProfileStream::Runtime),
    config: config.into(),
    workers: Default::default(),
    snapshots: lambda_profiler::recording::Snapshots::default(),
    history: history.then_some(limits),
    #[cfg(feature = "profiling-runtime")]
    automatic,
    mode,
    application,
    #[cfg(feature = "profiling-runtime")]
    runtime,
    #[cfg(feature = "profiling-gpu")]
    gpu,
    #[cfg(feature = "profiling-gpu")]
    request_timestamps: gpu
      && mode != super::CaptureMode::Off
      && !builder.disable_timestamps,
    #[cfg(feature = "profiling-gpu-detail")]
    gpu_detail: builder.detail.contains(&ProfileStream::Gpu),
  });
}

/// Identity retained by the guard across early returns and session changes.
/// Scope numbers start at one, leaving zero for an inactive guard without
/// carrying an extra tag across every instrumented call.
pub(super) struct Token {
  /// Recording that opened the scope, checked when the guard drops.
  session: SessionId,
  /// Nonzero scope identifier unique on its originating thread.
  scope: NonZeroU64,
}

/// One active scope retained on the producer's nesting stack.
struct OpenScope {
  /// Allocation attribution slot restored as nested scopes close.
  #[cfg(feature = "profiling-allocation-scopes")]
  allocation_slot: usize,
  /// Whether this scope also records elapsed time.
  timed: bool,
  /// Shared pass name retained until the consumer can resolve it.
  #[cfg(feature = "profiling-render-detail")]
  pass_label: Option<std::sync::Arc<str>>,
  /// Static metric key supplied by the probe.
  label: &'static str,
  /// Thread-local identifier used to match the closing guard.
  identity: NonZeroU64,
  /// Session timestamp at scope entry.
  start: Timestamp,
  /// Direct children expected when calculating self time.
  children: u32,
  /// Subsystem that owns this measurement.
  stream: Stream,
  /// One-based component instance when the scope belongs to a callback.
  component: Option<usize>,
}

/// Registration may allocate, so it runs only outside application probes.
#[derive(Clone)]
pub(super) struct Workers {
  /// Weak registration endpoint for the active recording.
  endpoint: lambda_profiler::recording::ThreadRegistrar,
  /// Shared allocation labels used by each worker's local registry.
  #[cfg(feature = "profiling-allocation-scopes")]
  names: Option<super::allocator::scopes::Names>,
}

/// Thread-local recording state owned by one registered producer.
struct State {
  /// Whether the thread joined as a worker rather than the recording owner.
  worker: bool,
  /// Local mapping from active scope labels to attribution slots.
  #[cfg(feature = "profiling-allocation-scopes")]
  registry: Option<super::allocator::scopes::Registry>,
  /// Live logical resource bytes tracked for this recording.
  #[cfg(feature = "profiling-resources")]
  resources: resources::Totals,
  /// Component currently preparing or encoding render commands.
  #[cfg(feature = "profiling-render-detail")]
  render_component: Option<usize>,
  /// Handle identifying the configuration that owns this producer.
  owner: Profiler,
  /// Endpoint for saving recent detail when history is enabled.
  saver: Option<lambda_profiler::recording::SaveHandle>,
  /// Open work interval for the current update, if runtime timing is active.
  #[cfg(feature = "profiling-runtime")]
  frame_scope: Option<Token>,
  /// Update and wait boundaries used to measure frame pacing.
  #[cfg(feature = "profiling-runtime")]
  pacing: pacing::Pacing,
  /// Runtime event and rendering counts awaiting publication.
  #[cfg(feature = "profiling-runtime")]
  activity: runtime::Activity,
  /// Identifier assigned at the next attached update.
  #[cfg(any(
    feature = "profiling-runtime",
    feature = "profiling-render",
    feature = "profiling-gpu",
    all(feature = "physics-2d", feature = "profiling-physics")
  ))]
  next_frame: u64,
  /// Session-local sequence linking submitted work and device results.
  #[cfg(any(feature = "profiling-runtime", feature = "profiling-gpu"))]
  submission: u64,
  /// Bounded handoff for timestamp batches when device profiling is active.
  #[cfg(feature = "profiling-gpu")]
  sender: Option<gpu::Sender>,
  /// Current update identity, absent outside the frame callbacks.
  frame: Option<FrameId>,
  /// Session identity checked before accepting delayed guards.
  session: SessionId,
  /// Monotonic clock shared with the other producers in this recording.
  clock: SessionClock,
  /// Exclusive write endpoint for this thread's preallocated queue.
  producer: Producer,
  /// Active scopes in entry order, with the innermost scope last.
  stack: Vec<OpenScope>,
  /// Sequence used to allocate thread-local scope identities.
  next: u64,
}

thread_local! {
  static CURRENT: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Allocate the bounded stack during thread registration.
///
/// # Arguments
/// - `session` - Active recording to register on the calling thread.
/// - `profiler` - Handle owning the selected streams and worker registrations.
/// - `names` - Optional allocation scope registry for builds with attribution.
/// - `sender` - Optional endpoint for handing device submissions to the worker.
///
/// # Returns
/// Success after installing the owner and publishing worker registration state.
///
/// # Errors
/// Reports failure to register a producer or initialize its thread state.
pub(super) fn attach(
  session: &ManualSession,
  profiler: &Profiler,
  #[cfg(feature = "profiling-allocation-scopes")] names: Option<
    super::allocator::scopes::Names,
  >,
  #[cfg(feature = "profiling-gpu")] sender: Option<gpu::Sender>,
) -> Result<(), ProfilerError> {
  let workers = Workers {
    endpoint: session.registrar(),
    #[cfg(feature = "profiling-allocation-scopes")]
    names,
  };
  workers.install(
    profiler,
    Some(session),
    #[cfg(feature = "profiling-gpu")]
    sender,
  )?;
  *profiler
    .workers
    .lock()
    .unwrap_or_else(|error| error.into_inner()) = Some(workers);
  #[cfg(feature = "profiling-resources")]
  if profiler.process_interval.is_some() {
    resources::begin();
  }
  return Ok(());
}

/// Claim a producer without exposing the owner or its shutdown controls.
///
/// # Arguments
/// - `profiler` - Handle for the active session the worker should join.
///
/// # Returns
/// Identity used to release this worker's registration.
///
/// # Errors
/// Reports an existing registration, an inactive session or a producer
/// registration failure.
pub(super) fn register_worker(
  profiler: &Profiler,
) -> Result<SessionId, ProfilerError> {
  if CURRENT.with(|current| current.borrow().is_some()) {
    return Err(ProfilerError::Invalid(
      "thread is already registered".into(),
    ));
  }
  let workers = profiler
    .workers
    .lock()
    .unwrap_or_else(|error| error.into_inner())
    .clone()
    .ok_or_else(|| {
      ProfilerError::Recording(
        "start a recording before registering workers".into(),
      )
    })?;
  workers.install(
    profiler,
    None,
    #[cfg(feature = "profiling-gpu")]
    None,
  )?;
  return Ok(workers.endpoint.session);
}

/// Retire a worker without disabling the session's allocator or audio hooks.
///
/// # Arguments
/// - `session` - Identity of the recording whose worker registration should be
///   retired.
pub(super) fn release_worker(session: SessionId) {
  let _ = CURRENT.try_with(|current| {
    let mut current = current.borrow_mut();
    if current
      .as_ref()
      .is_some_and(|state| state.worker && state.session == session)
    {
      if let Some(mut state) = current.take() {
        state.abandon(0, state.now());
      }
      #[cfg(feature = "profiling-allocation-scopes")]
      super::allocator::scopes::select(0);
      #[cfg(feature = "profiling-allocation-stacks")]
      super::allocator::stacks::select(false);
    }
  });
}

impl Workers {
  /// Initialize one bounded thread-local stack using the shared clock.
  ///
  /// # Arguments
  /// - `profiler` - Owner of the stream selections used on this thread.
  /// - `session` - Recording supplied when installing the session owner.
  /// - `sender` - Optional endpoint for GPU measurements on supported builds.
  ///
  /// # Returns
  /// Success after initializing the producer and its local scope stack.
  ///
  /// # Errors
  /// Reports a producer registration failure.
  fn install(
    &self,
    profiler: &Profiler,
    session: Option<&ManualSession>,
    #[cfg(feature = "profiling-gpu")] sender: Option<gpu::Sender>,
  ) -> Result<(), ProfilerError> {
    let name = thread::current();
    let producer = self
      .endpoint
      .register(name.name().unwrap_or("application"))
      .map_err(translate)?;

    CURRENT.replace(Some(State {
      worker: session.is_none(),
      #[cfg(feature = "profiling-allocation-scopes")]
      registry: self
        .names
        .clone()
        .map(super::allocator::scopes::Registry::new),
      #[cfg(feature = "profiling-resources")]
      resources: resources::Totals::default(),
      owner: profiler.clone(),
      #[cfg(feature = "profiling-render-detail")]
      render_component: None,
      saver: session.and_then(ManualSession::saver).cloned(),
      #[cfg(feature = "profiling-runtime")]
      frame_scope: None,
      #[cfg(feature = "profiling-runtime")]
      pacing: pacing::Pacing::default(),
      #[cfg(feature = "profiling-runtime")]
      activity: runtime::Activity::default(),
      #[cfg(any(
        feature = "profiling-runtime",
        feature = "profiling-render",
        feature = "profiling-gpu",
        all(feature = "physics-2d", feature = "profiling-physics")
      ))]
      next_frame: 1,
      #[cfg(any(feature = "profiling-runtime", feature = "profiling-gpu"))]
      submission: 0,
      #[cfg(feature = "profiling-gpu")]
      sender,
      frame: None,
      session: self.endpoint.session,
      clock: self.endpoint.clock,
      producer,
      stack: Vec::with_capacity(128),
      next: 1,
    }));

    return Ok(());
  }
}

/// Unfinished guards cannot provide valid durations. Account for them before
/// the recorder closes admission, then retire the producer.
pub(super) fn detach() {
  #[cfg(any(
    feature = "profiling-allocations",
    feature = "profiling-allocation-stacks",
    feature = "profiling-allocation-scopes"
  ))]
  super::allocator::totals::deactivate();
  #[cfg(feature = "profiling-allocation-scopes")]
  super::allocator::scopes::select(0);
  #[cfg(feature = "profiling-allocation-stacks")]
  super::allocator::stacks::select(false);
  if let Some(mut state) = CURRENT.take() {
    #[cfg(all(feature = "profiling-audio", feature = "audio-output-device"))]
    if state.owner.audio {
      audio::callback::deactivate();
    }
    let time = state.now();
    #[cfg(feature = "profiling-runtime")]
    state.flush_dispatch(time);
    state.abandon(0, time);
  }
}

/// Only the attached owner can submit a save for this recording.
///
/// # Arguments
/// - `profiler` - Handle requesting access to the active recording.
///
/// # Returns
/// True only for the owner thread of a recording started with this handle or
/// its clone.
pub(super) fn owns(profiler: &Profiler) -> bool {
  return with_state(|state| {
    !state.worker
      && std::sync::Arc::ptr_eq(&state.owner.config, &profiler.config)
  })
  .unwrap_or(false);
}

/// Clone only the control endpoint. Release the thread-local borrow before
/// submitting a request that can allocate a completion handle.
///
/// # Arguments
/// - `profiler` - Handle requesting a save on the recording thread.
///
/// # Returns
/// A completion handle for the requested history window.
///
/// # Errors
/// Reports missing ownership or history support, an inactive session or a
/// pending save.
pub(super) fn save_recent(
  profiler: &Profiler,
) -> Result<super::CaptureCompletion, ProfilerError> {
  let saver = with_state(|state| {
    if !std::sync::Arc::ptr_eq(&state.owner.config, &profiler.config) {
      return None;
    }
    return state.saver.clone();
  })
  .flatten();
  return super::CaptureCompletion::request(saver.as_ref());
}

/// An inactive thread must skip even the evaluation of probe arguments.
///
/// # Returns
/// True if the current registration accepts application counters and markers.
pub(super) fn enabled() -> bool {
  return application_state(|state| state.owner.application).unwrap_or(false);
}

/// Scope labels can be active independently of application
/// counters and markers.
///
/// # Returns
/// True if application timing or heap attribution requires scope labels on this
/// thread.
pub(super) fn scopes_enabled() -> bool {
  return application_state(|state| {
    state.owner.application || state.attributing()
  })
  .unwrap_or(false);
}

/// Count rejected application probes only. Engine callback paths may run
/// legitimately without an application producer.
///
/// # Arguments
/// - `operation` - Probe callback borrowing the current registration.
///
/// # Returns
/// The callback result, or `None` if recording is unavailable or the local
/// state is busy.
fn application_state<Value>(
  operation: impl FnOnce(&mut State) -> Value,
) -> Option<Value> {
  return CURRENT
    .try_with(|current| {
      let mut current = current.try_borrow_mut().ok()?;
      let Some(state) = current.as_mut() else {
        if !lambda_profiler::recording::is_recorder_thread() {
          ManualSession::reject_unregistered();
        }
        return None;
      };
      if state.worker && !state.producer.is_active() {
        return None;
      }
      return Some(operation(state));
    })
    .ok()
    .flatten();
}

/// A thread in teardown or already inside a probe cannot record recursively.
///
/// # Arguments
/// - `operation` - Operation borrowing the current thread's probe state.
///
/// # Returns
/// The operation result, or `None` if state is absent, already borrowed or
/// being destroyed.
fn with_state<ResultValue>(
  operation: impl FnOnce(&mut State) -> ResultValue,
) -> Option<ResultValue> {
  return CURRENT
    .try_with(|current| {
      let mut state = current.try_borrow_mut().ok()?;
      return state.as_mut().map(operation);
    })
    .ok()
    .flatten();
}

impl State {
  /// Read the timestamp relative to this recording's origin.
  ///
  /// # Returns
  /// Elapsed session time in nanoseconds.
  fn now(&self) -> Timestamp {
    return Timestamp(self.clock.elapsed_ns());
  }

  /// The recorder accounts for rejected writes in its loss report.
  ///
  /// # Arguments
  /// - `stream` - Measurement stream receiving the event.
  /// - `label` - Static metric key.
  /// - `time` - Session timestamp of the observation.
  /// - `payload` - Measured value, marker or completed scope.
  fn emit(
    &mut self,
    stream: Stream,
    label: &'static str,
    time: Timestamp,
    payload: Payload,
  ) {
    let _ = self.producer.record_named(Event {
      metric: label,
      stream,
      frame: self.frame,
      time,
      payload,
    });
  }

  /// A manually dropped outer guard invalidates its unfinished children.
  ///
  /// # Arguments
  /// - `index` - Stack index of the prematurely closed scope.
  /// - `time` - Session time used to report the affected observations.
  ///
  /// # Panics
  /// If the dropped scope index exceeds the current stack length.
  fn abandon(&mut self, index: usize, time: Timestamp) {
    for scope in self.stack.drain(index..) {
      if scope.timed {
        self.producer.report_loss(scope.stream, time);
      }
    }
    self.restore_origin();
  }
}

/// Publish one instantaneous probe on the current thread.
///
/// # Arguments
/// - `label` - Static application metric name.
/// - `value` - Counter reading, or `None` to record an instant marker.
pub(super) fn sample(label: &'static str, value: Option<f64>) {
  with_state(|state| {
    if !state.owner.application {
      return;
    }
    let payload = value.map_or(Payload::Marker, Payload::Counter);
    state.emit(Stream::Application, label, state.now(), payload);
  });
}

/// Start an application measurement, inheriting its component if present.
///
/// # Arguments
/// - `label` - Static scope name for timing or allocation attribution.
///
/// # Returns
/// A session-bound guard token, or `None` when inactive or unable to reserve a
/// scope.
pub(super) fn enter(label: &'static str) -> Option<Token> {
  return application_state(|state| {
    let component = state.stack.last().and_then(|scope| scope.component);
    return state.open_selected(
      label,
      Stream::Application,
      component,
      state.owner.application,
    );
  })
  .flatten();
}

impl State {
  /// Attribution and a scope filter can both need untimed labels.
  ///
  /// # Returns
  /// True when the active allocation policy needs scope names even without
  /// timing.
  fn attributing(&self) -> bool {
    #[cfg(feature = "profiling-allocation-stacks")]
    if self
      .owner
      .allocation_stacks
      .and_then(|policy| policy.scope)
      .is_some()
    {
      return true;
    }
    #[cfg(feature = "profiling-allocation-scopes")]
    return self.registry.is_some();
    #[cfg(not(feature = "profiling-allocation-scopes"))]
    return false;
  }

  /// Compare names at scope boundaries, outside the allocator hook.
  #[cfg(feature = "profiling-allocation-stacks")]
  fn update_filter(&self) {
    if let Some(label) =
      self.owner.allocation_stacks.and_then(|policy| policy.scope)
    {
      super::allocator::stacks::select(
        self.stack.last().is_some_and(|scope| scope.label == label),
      );
    }
  }

  /// Restore the previous exclusive origin without consulting the allocator.
  fn restore_origin(&self) {
    #[cfg(feature = "profiling-allocation-stacks")]
    self.update_filter();
    #[cfg(feature = "profiling-allocation-scopes")]
    if self.registry.is_some() {
      super::allocator::scopes::select(
        self.stack.last().map_or(0, |scope| scope.allocation_slot),
      );
    }
  }

  /// Reserve one entry without growing the preallocated stack. Only timed
  /// scopes affect the CPU parent chain, child counts or elapsed time.
  ///
  /// # Arguments
  /// - `label` - Static name for the new scope.
  /// - `stream` - Subsystem that owns the measurement.
  /// - `component` - Optional one-based component instance associated with this
  ///   work.
  /// - `timed` - Whether to collect a duration and link this scope to a timed
  ///   parent.
  ///
  /// # Returns
  /// A token for closing the scope, or `None` when unused or the stack or
  /// identifier space is exhausted.
  fn open_selected(
    &mut self,
    label: &'static str,
    stream: Stream,
    component: Option<usize>,
    timed: bool,
  ) -> Option<Token> {
    if !timed && !self.attributing() {
      return None;
    }

    let start = if timed { self.now() } else { Timestamp(0) };
    if timed {
      if let Some(parent) =
        self.stack.iter_mut().rev().find(|scope| scope.timed)
      {
        parent.children = parent.children.saturating_add(1);
      }
    }

    let Some(identity) = NonZeroU64::new(self.next)
      .filter(|_| self.stack.len() < self.stack.capacity())
    else {
      if timed {
        self.producer.report_loss(stream, start);
      }
      #[cfg(feature = "profiling-allocation-scopes")]
      if self.registry.is_some() {
        super::allocator::scopes::select(usize::MAX);
        let time = self.now();
        self.producer.report_loss(Stream::AllocationScopes, time);
      }
      #[cfg(feature = "profiling-allocation-stacks")]
      if self
        .owner
        .allocation_stacks
        .and_then(|policy| policy.scope)
        .is_some()
      {
        super::allocator::stacks::select(false);
        let time = self.now();
        self.producer.report_loss(Stream::AllocationStacks, time);
      }
      return None;
    };
    // If the identifier space is exhausted, reject subsequent scopes
    // instead of reusing identifiers referenced by live guards.
    self.next = self.next.wrapping_add(1);

    self.stack.push(OpenScope {
      timed,
      #[cfg(feature = "profiling-allocation-scopes")]
      allocation_slot: self
        .registry
        .as_mut()
        .map_or(0, |registry| registry.enter(stream, label)),
      #[cfg(feature = "profiling-render-detail")]
      pass_label: None,
      label,
      identity,
      start,
      stream,
      component,
      children: 0,
    });
    #[cfg(feature = "profiling-allocation-stacks")]
    self.update_filter();

    return Some(Token {
      session: self.session,
      scope: identity,
    });
  }

  /// Finish the top scope or account for an out-of-order drop.
  ///
  /// # Arguments
  /// - `token` - Identity of the scope whose guard is leaving the stack.
  #[inline]
  fn close(&mut self, token: Token) {
    let time = if self
      .stack
      .last()
      .is_some_and(|scope| scope.timed || token.scope != scope.identity)
    {
      self.now()
    } else {
      Timestamp(0)
    };
    self.close_at(token, time);
  }

  /// Reuse the frame completion timestamp for the work-only trigger.
  ///
  /// # Arguments
  /// - `token` - Identity of the scope being closed.
  /// - `time` - Session timestamp to use as the end of the scope.
  fn close_at(&mut self, token: Token, time: Timestamp) {
    if self.stack.last().map(|scope| scope.identity) != Some(token.scope) {
      if let Some(index) = self
        .stack
        .iter()
        .position(|scope| scope.identity == token.scope)
      {
        self.abandon(index, time);
      }
      return;
    }

    if let Some(scope) = self.stack.pop() {
      self.restore_origin();
      if !scope.timed {
        return;
      }
      let payload = Payload::Scope {
        id: ScopeId(scope.identity.get()),
        parent: self
          .stack
          .iter()
          .rev()
          .find(|parent| parent.timed)
          .map(|parent| ScopeId(parent.identity.get())),
        start: scope.start,
        child_count: scope.children,
        component: scope.component,
      };
      #[cfg(feature = "profiling-render-detail")]
      if let Some(label) = scope.pass_label {
        let _ = self.producer.record_render_pass(Event {
          metric: label,
          stream: scope.stream,
          frame: self.frame,
          time,
          payload,
        });
        return;
      }
      self.emit(scope.stream, scope.label, time, payload);
    }
  }
}

/// Complete only a scope owned by this registration and session.
///
/// # Arguments
/// - `token` - Guard identity to match against the active session and scope
///   stack.
pub(super) fn exit(token: Token) {
  with_state(|state| {
    if state.session == token.session {
      state.close(token);
    }
  });
}

/// One logical update across the component stack. This scope measures
/// active work only. Pacing uses the time between successive starts.
#[cfg(any(
  feature = "profiling-runtime",
  feature = "profiling-render",
  feature = "profiling-gpu",
  all(feature = "physics-2d", feature = "profiling-physics")
))]
pub(crate) struct RuntimeFrame {
  /// Session to close on drop, absent for an inactive or unrelated runtime.
  session: Option<SessionId>,
}

#[cfg(any(
  feature = "profiling-runtime",
  feature = "profiling-render",
  feature = "profiling-gpu",
  all(feature = "physics-2d", feature = "profiling-physics")
))]
impl RuntimeFrame {
  /// Number successful queue submissions once, before asynchronous work
  /// can leave the render thread. Offscreen lists also consume a number.
  #[cfg(any(feature = "profiling-runtime", feature = "profiling-gpu"))]
  pub(crate) fn submitted() {
    if !ManualSession::is_reserved() {
      return;
    }
    with_state(|state| {
      if state.frame.is_some() {
        state.submission += 1;
        #[cfg(feature = "profiling-runtime")]
        if state.owner.runtime {
          state.submitted();
        }
      }
    });
  }

  /// Set the frame identity before entering any component. A separately
  /// configured runtime must never contribute to another handle's capture.
  ///
  /// # Arguments
  /// - `profiler` - Handle attached to this runtime, if profiling is
  ///   configured.
  /// - `policy` - Event loop policy governing the preceding wait.
  ///
  /// # Returns
  /// A guard for the new frame, inert when the runtime has no matching
  /// recording.
  ///
  /// # Panics
  /// In checked builds if the session runs out of frame identifiers.
  pub(crate) fn begin(
    profiler: Option<&Profiler>,
    policy: EventLoopPolicy,
  ) -> Self {
    #[cfg(not(feature = "profiling-runtime"))]
    let _ = policy;
    let session = profiler.and_then(|profiler| {
      if !ManualSession::is_reserved() {
        return None;
      }
      return with_state(|state| {
        if !std::sync::Arc::ptr_eq(&profiler.config, &state.owner.config)
          || state.frame.is_some()
          || state.worker
        {
          return None;
        }
        #[cfg(feature = "profiling-runtime")]
        {
          state.frame_scope = state.open_selected(
            "runtime.frame_work",
            Stream::Runtime,
            None,
            state.owner.runtime,
          );
          if state.owner.runtime {
            state.start_update(policy);
          }
        }
        state.frame = Some(FrameId(state.next_frame));
        state.next_frame += 1;
        return Some(state.session);
      })
      .flatten();
    });
    return Self { session };
  }

  /// Discard intervals across suspension and restart at a fresh boundary.
  ///
  /// # Arguments
  /// - `profiler` - Profiler attached to the runtime receiving the
  ///   notification.
  /// - `suspended` - True on suspension, false on resume.
  #[cfg(feature = "profiling-runtime")]
  pub(crate) fn suspend(profiler: Option<&Profiler>, suspended: bool) {
    if let Some(profiler) = profiler {
      with_state(|state| {
        if std::sync::Arc::ptr_eq(&profiler.config, &state.owner.config)
          && state.owner.runtime
        {
          state.pacing.suspend(suspended);
          let label = if suspended {
            "runtime.suspended"
          } else {
            "runtime.resumed"
          };
          state.emit(Stream::Runtime, label, state.now(), Payload::Marker);
        }
      });
    }
  }

  /// Measure one callback with a stable one-based component instance.
  ///
  /// # Arguments
  /// - `index` - Zero-based position of the component in the runtime stack.
  /// - `name` - Static metric identifying the callback phase.
  ///
  /// # Returns
  /// A guard that closes the phase on exit or stays inert if the frame is
  /// inactive.
  #[cfg(feature = "profiling-runtime")]
  pub(crate) fn phase(
    &self,
    index: usize,
    name: &'static str,
  ) -> super::ScopeGuard {
    let token = self.session.and_then(|session| {
      return with_state(|state| {
        if state.session != session || state.frame_scope.is_none() {
          return None;
        }
        return state.open_selected(
          name,
          Stream::Runtime,
          Some(index + 1),
          state.owner.runtime,
        );
      })
      .flatten();
    });
    return super::ScopeGuard::from_token(token);
  }
}

#[cfg(any(
  feature = "profiling-runtime",
  feature = "profiling-render",
  feature = "profiling-gpu",
  all(feature = "physics-2d", feature = "profiling-physics")
))]
impl Drop for RuntimeFrame {
  fn drop(&mut self) {
    // Frame identity also links selected device or application events
    // when the host timing stream is disabled.
    if let Some(session) = self.session {
      with_state(|state| {
        if state.session == session {
          #[cfg(feature = "profiling-runtime")]
          if let Some(token) = state.frame_scope.take() {
            if state.owner.runtime {
              let end = state.now();
              state.pacing.complete(end.0);
              state.close_at(token, end);
              state.finish_update(end);
            } else {
              state.close(token);
            }
          }
          state.frame = None;
        }
      });
    }
  }
}

#[cfg(all(test, feature = "profiling-runtime"))]
mod tests {
  use std::fs;

  use serde_json::Value;

  use super::*;
  use crate::profiling;

  /// Keep default and custom trigger durations identical in frame pacing
  /// and in the metadata that explains a capture after the session ends.
  #[test]
  fn automatic_policy_matches_session_metadata() {
    use std::time::Duration;

    let defaults =
      ProfilerBuilder::new().with_mode(profiling::CaptureMode::Automatic);
    let custom = ProfilerBuilder::new()
      .with_mode(profiling::CaptureMode::Automatic)
      .with_hitch_threshold(Duration::from_millis(15))
      .with_capture_tail(Duration::ZERO);

    for (builder, threshold_ns, tail_ns) in [
      (defaults, 50_000_000, 2_000_000_000),
      (custom, 15_000_000, 0),
    ] {
      let profiler = builder.build().unwrap();
      let policy = profiler.automatic.unwrap();
      let metadata = &profiler.config.metadata;

      assert_eq!(policy.threshold_ns, threshold_ns);
      assert_eq!(policy.tail_ns, tail_ns);
      assert_eq!(metadata.threshold_ns, Some(threshold_ns));
      assert_eq!(metadata.tail_ns, Some(tail_ns));
    }
  }

  /// Trigger settings must leave rolling saves under manual control.
  #[test]
  fn rolling_history_omits_automatic_settings() {
    let profiler = ProfilerBuilder::new()
      .with_mode(profiling::CaptureMode::Rolling)
      .with_hitch_threshold(std::time::Duration::from_millis(15))
      .with_capture_tail(std::time::Duration::ZERO)
      .build()
      .unwrap();

    assert!(profiler.automatic.is_none());
    assert!(profiler.config.metadata.threshold_ns.is_none());
    assert!(profiler.config.metadata.tail_ns.is_none());
  }

  /// A guard fits the two identifiers it carries, including the idle case.
  #[test]
  fn guards_do_not_store_an_extra_activity_flag() {
    let identities = std::mem::size_of::<(SessionId, ScopeId)>();
    assert_eq!(std::mem::size_of::<profiling::ScopeGuard>(), identities);
    assert_eq!(std::mem::size_of::<RuntimeFrame>(), identities);
  }

  /// A short-circuiting callback must close both its own and its caller's
  /// guards, so that later frames cannot inherit their parent or identity.
  ///
  /// # Arguments
  /// - `frame` - Frame that owns the simulated component update.
  ///
  /// # Returns
  /// This fixture has no success path.
  ///
  /// # Errors
  /// Always returns the injected failure after both guards close on return.
  fn failed_update(frame: &RuntimeFrame) -> Result<(), &'static str> {
    let _update = frame.phase(0, "runtime.component.update");
    let _child = profiling::scope!("test.child");
    return Err("deliberate failure");
  }

  /// Exercise standard and detailed dispatch with the same handler order.
  /// Use the existing process-exclusive test to avoid competing starts.
  ///
  /// # Arguments
  /// - `root` - Recording root for this dispatch fixture.
  /// - `detail` - Whether to enable per-operation runtime timings.
  ///
  /// # Panics
  /// If the session fails or the saved dispatch events differ from the expected
  /// order or detail.
  fn check_dispatch(root: &std::path::Path, detail: bool) {
    let mut builder = ProfilerBuilder::new().with_output_directory(root);
    if detail {
      builder = builder.with_detail(&[ProfileStream::Runtime]);
    }
    let profiler = builder.build().unwrap();
    let recording = profiler.start().unwrap();

    {
      let _startup = RuntimeFrame::startup(Some(&profiler));
    }

    let event = crate::events::Events::Runtime {
      event: crate::events::RuntimeEvent::Shutdown,
      issued_at: std::time::Instant::now(),
    };
    {
      let _dispatch = RuntimeFrame::dispatch(Some(&profiler), &event);
      for (index, marker) in
        ["listener.one", "listener.two"].into_iter().enumerate()
      {
        #[cfg(feature = "profiling-runtime-detail")]
        let _listener = RuntimeFrame::operation(
          Some(&profiler),
          "runtime.component.event",
          Some(index),
        );
        #[cfg(not(feature = "profiling-runtime-detail"))]
        let _ = index;
        profiling::marker!(marker);
      }
    }

    let path = recording.stop().unwrap().wait().unwrap();
    let trace: Value =
      serde_json::from_reader(fs::File::open(path.join("trace.json")).unwrap())
        .unwrap();
    let events = trace["traceEvents"].as_array().unwrap();

    let matching =
      |name: &str| events.iter().filter(|event| event["name"] == name).count();
    assert_eq!(matching("runtime.startup"), 1);
    assert_eq!(matching("runtime.dispatch_ns"), 1);
    assert_eq!(matching("runtime.events"), 1);
    assert_eq!(matching("runtime.event.runtime"), usize::from(detail));
    assert_eq!(
      matching("runtime.component.event"),
      if detail { 2 } else { 0 }
    );

    let markers: Vec<_> = events
      .iter()
      .filter(|event| event["ph"] == "I")
      .map(|event| event["name"].as_str().unwrap())
      .collect();
    assert_eq!(markers, ["listener.one", "listener.two"]);
    assert!(events
      .iter()
      .all(|event| event["lambda"]["frame"].is_null()));
    assert!(trace["lambda"]["gaps"].as_array().unwrap().is_empty());
  }

  /// Check attachment identity, unwinding on early return and frame cleanup.
  #[test]
  fn only_attached_frames_label_application_work() {
    #[cfg(feature = "profiling-render")]
    let _reservation = render::TEST_SESSION.lock().unwrap();
    let root = std::env::temp_dir()
      .join(format!("lambda-frames-{}", std::process::id()));
    fs::create_dir(&root).unwrap();

    let context = profiling::SessionContext {
      workload: Some("test.level".into()),
      resolution: Some([1024, 768]),
      ..Default::default()
    };
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_session_context(context.clone())
      .build()
      .unwrap();
    let other = ProfilerBuilder::new().build().unwrap();
    let attached = profiler.clone();

    let inactive = RuntimeFrame::begin(Some(&attached), EventLoopPolicy::Poll);
    assert!(inactive.session.is_none());

    let previous = profiler.start().unwrap();
    let stale = RuntimeFrame::begin(Some(&attached), EventLoopPolicy::Poll);
    let completion = previous.stop().unwrap();

    let recording = profiler.start().unwrap();
    {
      let unrelated = RuntimeFrame::begin(Some(&other), EventLoopPolicy::Poll);
      let _ignored = unrelated.phase(0, "unrelated");
    }

    {
      let frame = RuntimeFrame::begin(Some(&attached), EventLoopPolicy::Poll);
      // A delayed drop must leave the new session's first frame intact.
      drop(stale);
      drop(inactive);
      assert!(failed_update(&frame).is_err());
    }

    {
      let frame = RuntimeFrame::begin(Some(&attached), EventLoopPolicy::Poll);
      let _render = frame.phase(1, "runtime.component.render");
      // Offscreen submission one has no presentation. The remaining two
      // surface submissions must link to presentations one and two.
      RuntimeFrame::submitted();
      for _ in 0..2 {
        RuntimeFrame::submitted();
        RuntimeFrame::presented();
      }
      profiling::marker!("test.ready");
    }

    profiling::marker!("test.outside");
    let directory = recording.stop().unwrap().wait().unwrap();
    completion.wait().unwrap();

    let trace: Value = serde_json::from_reader(
      fs::File::open(directory.join("trace.json")).unwrap(),
    )
    .unwrap();
    let events = trace["traceEvents"].as_array().unwrap();
    let metadata = |name: &str| {
      return &events.iter().find(|event| event["name"] == name).unwrap()
        ["lambda"];
    };
    assert!(!events.iter().any(|event| event["name"] == "unrelated"));

    let update = metadata("runtime.component.update");
    assert_eq!(update["frame"], 1);
    assert_eq!(update["component"], 1);
    assert_eq!(metadata("test.child")["parent"], update["scope"]);
    assert_eq!(metadata("runtime.component.render")["component"], 2);
    assert_eq!(metadata("test.ready")["frame"], 2);
    assert_eq!(metadata("runtime.interval_ns")["frame"], 1);

    let links: Vec<_> = events
      .iter()
      .filter(|event| event["name"] == "runtime.presented")
      .map(|event| {
        (
          event["lambda"]["submission"].as_u64().unwrap(),
          event["lambda"]["presentation"].as_u64().unwrap(),
        )
      })
      .collect();
    assert_eq!(links, [(2, 1), (3, 2)]);

    for (counter, total) in
      [("runtime.submissions", 3.0), ("runtime.presentations", 2.0)]
    {
      let values: Vec<_> = events
        .iter()
        .filter(|event| event["name"] == counter)
        .map(|event| event["args"]["value"].as_f64().unwrap())
        .collect();
      assert_eq!(values, [0.0, total]);
    }

    let snapshot = profiler.snapshot().unwrap();
    let window = profiling::SnapshotWindow::Cumulative;
    let elapsed = snapshot.interval_ns(window).end;
    assert_eq!(
      snapshot.counter("runtime.updates", window).unwrap().value,
      2.0
    );
    assert_eq!(
      snapshot.presentation_rate(window),
      Some(2_000_000_000.0 / elapsed as f64)
    );

    // Final history must preserve the exact last publication, even after
    // reopening the saved session without a running application.
    let reader = profiling::SessionReader::open(&directory).unwrap();
    let inspected = reader.frame(snapshot.session_id(), 2).unwrap();
    let presented: Vec<_> = inspected
      .events
      .iter()
      .filter_map(|event| {
        event.presentation.map(|number| (event.submission, number))
      })
      .collect();
    assert_eq!(presented, [(Some(2), 1), (Some(3), 2)]);

    let saved = reader.snapshot();
    assert_eq!(saved.session_context(), Some(context));
    assert_eq!(saved.session_id(), snapshot.session_id());
    assert_eq!(saved.sequence(), snapshot.sequence());
    assert_eq!(saved.frame_trends().len(), 1);
    assert_eq!(saved.frame_peak(), snapshot.frame_peak());

    // An independent reference must yield the same comparison after the
    // application reopens the recording, using only the public facade.
    let path = root.join("reference.json");
    let reference =
      lambda_profiler::Baseline::from_summary(&snapshot.0.summary).unwrap();
    reference.write(fs::File::create(&path).unwrap()).unwrap();
    let baseline = profiling::PerformanceBaseline::open(&path).unwrap();
    let report = baseline.compare(&snapshot).unwrap();
    assert_eq!(report, baseline.compare(&saved).unwrap());
    assert!(!report.changes.is_empty());
    assert!(report.changes.iter().all(|row| row.change == 0.0));

    let peak = saved.frame_peak().unwrap();
    assert_eq!(peak.frame, 1);
    assert_eq!(
      reader.exact_frame_percentile(99).unwrap(),
      Some(peak.duration_ns)
    );
    assert_eq!(
      saved.frame_percentile(99).unwrap().duration_ns,
      peak.duration_ns
    );

    for range in [window, profiling::SnapshotWindow::Recent] {
      assert_eq!(snapshot.interval_ns(range), saved.interval_ns(range));
      assert_eq!(
        snapshot.counter("runtime.updates", range),
        saved.counter("runtime.updates", range)
      );
    }

    let update = reader.frame(saved.session_id(), 1).unwrap();
    assert!(update.detail_available);
    assert!(update
      .events
      .iter()
      .any(|event| event.name == "runtime.component.update"
        && event.component == Some(1)));

    let second = reader.frame(saved.session_id(), 2).unwrap();
    assert!(second.events.iter().any(|event| event.name == "test.ready"));
    assert!(second
      .events
      .iter()
      .all(|event| event.name != "test.outside"));

    assert!(metadata("test.outside")["frame"].is_null());
    assert!(trace["lambda"]["gaps"].as_array().unwrap().is_empty());
    // Use the same process reservation for the stream matrix so a parallel
    // unit test cannot create an unrelated competing session.
    for stream in [ProfileStream::Application, ProfileStream::Runtime] {
      let selected = ProfilerBuilder::new()
        .with_streams(&[stream])
        .with_output_directory(&root)
        .build()
        .unwrap();
      #[cfg(feature = "profiling-gpu")]
      assert!(!selected.request_timestamps);
      let recording = selected.start().unwrap();
      let evaluated = std::cell::Cell::new(false);
      {
        let frame = RuntimeFrame::begin(Some(&selected), EventLoopPolicy::Poll);
        let _phase = frame.phase(0, "runtime.component.update");
        let _application = profiling::scope!("app.only");
        profiling::counter!("app.value", {
          evaluated.set(true);
          1
        });
      }
      let saved = recording.stop().unwrap().wait().unwrap();
      let trace = fs::read_to_string(saved.join("trace.json")).unwrap();
      let application = stream == ProfileStream::Application;
      assert_eq!(evaluated.get(), application);
      assert_eq!(trace.contains("app.only"), application);
      assert_eq!(trace.contains("runtime.component.update"), !application);
      assert_eq!(trace.contains("runtime.frame_work"), !application);
    }

    check_dispatch(&root, false);
    #[cfg(feature = "profiling-runtime-detail")]
    check_dispatch(&root, true);
    fs::remove_dir_all(root).unwrap();
  }
}
