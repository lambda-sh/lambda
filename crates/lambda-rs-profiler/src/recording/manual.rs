//! Process-wide manual capture with background finalization.

use std::{
  collections::BTreeMap,
  error::Error,
  fmt,
  io,
  path::PathBuf,
  sync::{
    atomic::{
      AtomicBool,
      AtomicU64,
      Ordering,
    },
    Arc,
    Mutex,
    OnceLock,
  },
  time::{
    Duration,
    Instant,
    SystemTime,
    UNIX_EPOCH,
  },
};

use super::{
  dictionary::Dictionary,
  heap,
  process,
  rolling::{
    History,
    HistoryLimits,
    Output,
    SaveHandle,
  },
  shutdown::Stop,
  snapshot::{
    Aggregates,
    Snapshots,
  },
  trace,
  Event,
  GpuPass,
  GpuSource,
  Observation,
  Producer,
  Recorder,
  RecorderError,
  Sink,
};
use crate::{
  Gap,
  MetricDefinition,
  SessionId,
  Stream,
  Summary,
  SummaryError,
  ThreadId,
  SUMMARY_VERSION,
};

// The upper word identifies the accepting session. A delayed compare and
// exchange must never attribute a rejection to a subsequent recording.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static REJECTED: AtomicU64 = AtomicU64::new(0);
const COUNT_MASK: u64 = u32::MAX as u64;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static LAST_SESSION: AtomicU64 = AtomicU64::new(0);

/// Configuration for an explicit start-to-stop capture.
#[derive(Clone, Debug)]
pub struct ManualConfig {
  /// Parent directory for local sessions.
  pub directory: PathBuf,
  /// Maximum simultaneous thread buffers.
  pub threads: usize,
  /// Fixed entries in each producer buffer.
  pub capacity: usize,
  /// Stream successive segments instead of retaining one manual capture.
  /// Requires the `segments` feature and excludes rolling history.
  pub continuous: bool,
  /// Maximum total published segment bytes, including headers and checksums.
  pub segment_byte_limit: Option<u64>,
  /// Maximum detailed events in a manual capture or continuous batch.
  pub max_events: usize,
  /// Optional application identity and detail settings. Effective limits,
  /// units, platform and stream selections are filled in at startup.
  pub metadata: crate::SessionMetadata,
  /// Definitions registered before the first event.
  pub metrics: Vec<MetricDefinition>,
}

impl Default for ManualConfig {
  fn default() -> Self {
    return Self {
      directory: PathBuf::from(".cache/lambda/profiles"),
      threads: 16,
      capacity: 1024,
      max_events: 65_536,
      continuous: false,
      segment_byte_limit: None,
      metadata: crate::SessionMetadata::default(),
      metrics: Vec::new(),
    };
  }
}

impl ManualConfig {
  /// Check all storage sizes before creating a worker or allocating buffers.
  ///
  /// # Returns
  /// Success for representable capacities within the thread registry limit.
  ///
  /// # Errors
  /// Reports the invalid field and its supported range.
  pub fn validate_limits(&self) -> Result<(), SessionError> {
    if self.segment_byte_limit.is_some()
      && (!self.continuous || self.segment_byte_limit == Some(0))
    {
      return Err(SessionError::Invalid(
        "segment byte limit requires continuous mode and a positive byte count",
      ));
    }
    if !(1..=4096).contains(&self.threads) {
      return Err(SessionError::Invalid("threads must be between 1 and 4096"));
    }
    if self.capacity == 0
      || !super::buffer::Ring::fits(self.threads, self.capacity)
    {
      return Err(SessionError::Invalid(
        "capacity must be positive and all thread buffers \
         must fit in addressable memory",
      ));
    }
    if self.max_events == 0
      || std::alloc::Layout::array::<(ThreadId, Event)>(self.max_events)
        .is_err()
    {
      return Err(SessionError::Invalid(
        "max_events must be positive and fit in addressable memory",
      ));
    }
    return trace::check_dictionary(&self.metrics);
  }

  /// Check the dictionary and storage mode before assigning a session.
  ///
  /// # Arguments
  /// - `rolling` - Whether this recording retains a rolling window.
  ///
  /// # Returns
  /// Success when the configured buffers and dictionary fit the mode.
  ///
  /// # Errors
  /// Reports invalid capacities, incompatible storage modes or a metric
  /// dictionary that the selected recording format cannot represent.
  fn validate_recording(&self, rolling: bool) -> Result<(), SessionError> {
    self.validate_limits()?;
    if self.metrics.len() > 65_536 {
      return Err(SessionError::Invalid("specify at most 65536 metrics"));
    }

    if self.continuous && (!cfg!(feature = "segments") || rolling) {
      return Err(SessionError::Invalid(
        "continuous output requires segments and excludes rolling history",
      ));
    }
    if self.continuous
      && self
        .metrics
        .iter()
        .any(|metric| metric.key.len() > 256 || metric.unit.len() > 256)
    {
      return Err(SessionError::Invalid(
        "continuous metric names and units must fit in 256 bytes each",
      ));
    }

    return Ok(());
  }
}

/// A setup, registration, recording or persistence failure.
#[derive(Debug)]
pub enum SessionError {
  /// A session is already accepting events.
  Busy,
  /// The supplied configuration exceeds a recording limit.
  Invalid(&'static str),
  /// A segment, checkpoint or summary could not be published.
  Continuous {
    /// Original failure including the artifact location.
    cause: Box<SessionError>,
    /// Half-open nanosecond range of the last published file.
    last_saved: Option<(u64, u64)>,
  },
  /// Registration, worker startup or draining failed.
  Recorder(RecorderError),
  /// A measurement cannot be represented in the summary.
  Summary(SummaryError),
  /// Creating or publishing a session file failed.
  Storage {
    /// Directory or file that failed.
    path: PathBuf,
    /// Underlying filesystem error.
    cause: io::Error,
  },
}

impl fmt::Display for SessionError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::Busy => formatter
        .write_str("a recording is active, reuse its handle or stop it first"),
      Self::Invalid(reason) => formatter.write_str(reason),
      Self::Continuous { cause, last_saved } => {
        write!(formatter, "{cause}. ")?;
        if let Some((start, end)) = last_saved {
          write!(formatter, "Last saved range [{start}, {end}) ns. ")?;
        } else {
          formatter.write_str("No segment saved. ")?;
        }
        formatter.write_str(
          "Check the byte limit, free space or choose a writable directory.",
        )
      }
      Self::Recorder(error) => error.fmt(formatter),
      Self::Summary(error) => error.fmt(formatter),
      Self::Storage { path, cause } => write!(
        formatter,
        "cannot save recording at {}: {cause}",
        path.display()
      ),
    };
  }
}

impl Error for SessionError {
  fn source(&self) -> Option<&(dyn Error + 'static)> {
    return match self {
      Self::Storage { cause, .. } => Some(cause),
      Self::Continuous { cause, .. } => Some(cause.as_ref()),
      Self::Recorder(error) => Some(error),
      Self::Summary(error) => Some(error),
      _ => None,
    };
  }
}

/// Release admission on setup failure, explicit stop or early drop.
struct Reservation;

impl Drop for Reservation {
  fn drop(&mut self) {
    REJECTED.store(0, Ordering::Release);
    ACTIVE.store(false, Ordering::Release);
  }
}

pub(super) type Names = Arc<Mutex<BTreeMap<ThreadId, String>>>;
type Outcome = Result<PathBuf, SessionError>;

/// One elapsed-time source shared by producers and session finalization.
#[derive(Clone, Copy)]
pub struct SessionClock {
  /// Monotonic reference for the default session clock.
  origin: Instant,
  /// Optional nanosecond clock and its reading at session start.
  native: Option<(fn() -> u64, u64)>,
}

impl SessionClock {
  /// Anchor the selected source once, before registering producers.
  ///
  /// # Arguments
  /// - `read_nanoseconds` - Optional monotonic nanosecond source used in place
  ///   of `Instant`.
  ///
  /// # Returns
  /// A clock anchored at the current reading of the selected source.
  pub(super) fn new(read_nanoseconds: Option<fn() -> u64>) -> Self {
    return Self {
      origin: Instant::now(),
      native: read_nanoseconds.map(|read| (read, read())),
    };
  }

  /// Read the elapsed nanoseconds on this session's monotonic clock.
  ///
  /// # Returns
  /// An integer offset from the recording origin.
  #[inline]
  pub fn elapsed_ns(&self) -> u64 {
    if let Some((read, origin)) = self.native {
      return read().saturating_sub(origin);
    }
    return self.origin.elapsed().as_nanos() as u64;
  }
}

/// Preallocated observations collected outside registered application threads.
///
/// The consumer owns this source. Its logical track uses identifier zero,
/// separate from application producers which are numbered from one.
pub trait SampleSource: Send {
  /// Name the aggregate track in traces.
  ///
  /// # Returns
  /// A static display label identifying the source.
  fn name(&self) -> &'static str;

  /// Drain a bounded batch of completed measurements on the worker.
  ///
  /// # Arguments
  /// - `submit` - Accept a named event or loss report on track zero.
  ///
  /// # Returns
  /// True when a publication is still in flight at shutdown.
  fn drain(&mut self, submit: &mut dyn FnMut(Observation)) -> bool;
}

/// Exclusive active recording. Each start creates entirely new buffers.
pub struct ManualSession {
  /// Handle for requesting a snapshot of retained rolling history.
  saver: Option<SaveHandle>,
  /// Bounded recorder that admits observations until shutdown.
  recorder: Recorder,
  /// Final path or failure published once by the consumer.
  result: Arc<OnceLock<Outcome>>,
  /// Stop request and closing boundary shared with the consumer.
  stopped: Arc<OnceLock<Stop>>,
  /// Registered producer labels used when writing trace metadata.
  names: Names,
  /// Clock shared by producers and background sample sources.
  clock: SessionClock,
  /// Identity used to keep late work out of subsequent recordings.
  session: SessionId,
  /// Exclusive right to record in this process until the session is released.
  /// Drop the recorder before releasing admission on an implicit stop.
  _reservation: Reservation,
}

impl ManualSession {
  /// Count an unregistered probe without touching its arguments or a queue.
  ///
  /// # Returns
  /// No value. Disabled application streams ignore rejections.
  pub fn reject_unregistered() {
    let mut current = REJECTED.load(Ordering::Relaxed);
    let generation = current & !COUNT_MASK;
    while generation != 0 && current & COUNT_MASK != COUNT_MASK {
      match REJECTED.compare_exchange_weak(
        current,
        current + 1,
        Ordering::Relaxed,
        Ordering::Relaxed,
      ) {
        Ok(_) => return,
        Err(next) if next & !COUNT_MASK == generation => current = next,
        Err(_) => return,
      }
    }
  }

  /// Check whether a session holds the process-wide recording reservation.
  ///
  /// This check only lets idle probes skip thread-local access. A reservation
  /// includes setup time and never grants permission to write. Producers
  /// still need their own registration and the normal admission checks.
  ///
  /// # Returns
  /// True while a session is starting or recording.
  #[inline]
  pub fn is_reserved() -> bool {
    return ACTIVE.load(Ordering::Relaxed);
  }

  /// Start the process's single active manual recording.
  ///
  /// # Arguments
  /// - `config` - Buffer limits, output location and metric dictionary.
  ///
  /// # Returns
  /// The active recording with its own monotonic clock.
  ///
  /// # Errors
  /// Reports competing starts, invalid configuration and setup failures.
  pub fn start(config: ManualConfig) -> Result<Self, SessionError> {
    return Self::start_with_clock(config, None);
  }

  /// Start a recording with a platform time source when available.
  ///
  /// # Arguments
  /// - `config` - Limits, output location and metric dictionary.
  /// - `read_nanoseconds` - Nonblocking monotonic nanosecond reader shared
  ///   by all threads. Pass `None` to measure elapsed time with `Instant`.
  ///
  /// # Returns
  /// An active session whose producers and consumer use the same clock.
  ///
  /// # Errors
  /// Reports competing starts, invalid configuration and setup failures.
  pub fn start_with_clock(
    config: ManualConfig,
    read_nanoseconds: Option<fn() -> u64>,
  ) -> Result<Self, SessionError> {
    return Self::start_with_source(config, read_nanoseconds, None);
  }

  /// Start a recording with an optional asynchronous device source.
  ///
  /// # Arguments
  /// - `config` - Storage limits, location and registered metrics.
  /// - `read_nanoseconds` - Optional host clock for this session.
  /// - `source` - Device results polled exclusively on the worker.
  ///
  /// # Returns
  /// A new session with an independent final drain.
  ///
  /// # Errors
  /// Reports competing starts, invalid configuration and setup failures.
  pub fn start_with_source(
    config: ManualConfig,
    read_nanoseconds: Option<fn() -> u64>,
    source: Option<Box<dyn GpuSource>>,
  ) -> Result<Self, SessionError> {
    return Self::start_publishing(
      config,
      read_nanoseconds,
      source,
      None,
      None,
    );
  }

  /// Start a session that can publish aggregate views to a shared mailbox.
  ///
  /// # Arguments
  /// - `config` - Limits, directory and initial metric definitions.
  /// - `read_nanoseconds` - Optional session clock source.
  /// - `source` - Optional asynchronous device results.
  /// - `snapshots` - Reader mailbox and streams enabled from session start.
  /// - `rolling` - Optional retention bounds for explicit window saves.
  ///
  /// # Returns
  /// A process-exclusive session with its own publication sequence.
  ///
  /// # Errors
  /// Reports competing starts, invalid limits and recorder setup failures.
  pub fn start_publishing(
    config: ManualConfig,
    read_nanoseconds: Option<fn() -> u64>,
    source: Option<Box<dyn GpuSource>>,
    snapshots: Option<(&Snapshots, &[Stream])>,
    rolling: Option<HistoryLimits>,
  ) -> Result<Self, SessionError> {
    return Self::start_with_samples(
      config,
      read_nanoseconds,
      source,
      snapshots,
      rolling,
      heap::BackgroundSources::default(),
    );
  }

  /// Start a session with an optional background measurement source.
  ///
  /// # Arguments
  /// - `config` - Limits, directory and initial metric definitions.
  /// - `read_nanoseconds` - Optional session clock source.
  /// - `source` - Optional asynchronous device results.
  /// - `snapshots` - Reader mailbox and selected streams.
  /// - `rolling` - Optional retention bounds.
  /// - `background` - Optional callback, process and heap sources.
  ///
  /// # Returns
  /// A session that finalizes both ordinary and background measurements.
  ///
  /// # Errors
  /// Reports competing starts, invalid limits and recorder setup failures.
  pub fn start_with_samples(
    config: ManualConfig,
    read_nanoseconds: Option<fn() -> u64>,
    source: Option<Box<dyn GpuSource>>,
    snapshots: Option<(&Snapshots, &[Stream])>,
    rolling: Option<HistoryLimits>,
    background: heap::BackgroundSources,
  ) -> Result<Self, SessionError> {
    ACTIVE
      .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
      .map_err(|_| SessionError::Busy)?;
    let reservation = Reservation;

    config.validate_recording(rolling.is_some())?;

    let session = next_session()?;
    let mut metadata = config.metadata;
    metadata.platform =
      format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    metadata.time_unit = "ns".into();
    metadata.threads = config.threads;
    metadata.capacity = config.capacity;
    metadata.max_events = config.max_events;

    if source.is_some() && !metadata.streams.contains(&Stream::Gpu) {
      metadata.streams.push(Stream::Gpu);
    }
    if config.continuous {
      metadata.mode = "continuous".into();
    } else if metadata.mode.is_empty() {
      metadata.mode = if rolling.is_some() {
        "rolling"
      } else {
        "manual"
      }
      .into();
    }

    if let Some(limits) = rolling {
      metadata.history_ns = Some(limits.duration.as_nanos() as u64);
      metadata.history_bytes = Some(limits.bytes);
    }
    if let Some((_, enabled)) = snapshots {
      for &stream in enabled {
        if !metadata.streams.contains(&stream) {
          metadata.streams.push(stream);
        }
      }
    }

    for metric in &config.metrics {
      if !metadata.streams.contains(&metric.stream) {
        metadata.streams.push(metric.stream);
      }
    }
    let interval_metric = config
      .metrics
      .iter()
      .find(|metric| {
        metric.key == "runtime.interval_ns"
          && metric.stream == Stream::Runtime
          && metric.kind == crate::MetricKind::Counter
          && metric.unit == "ns"
      })
      .map(|metric| metric.id);

    let mut summary = Summary {
      buffers: None,
      metadata: Some(metadata),
      frames: crate::FrameHistory::default(),
      last_publication: None,
      capture_count: 0,
      continuous: None,
      version: SUMMARY_VERSION,
      session,
      elapsed_ns: 0,
      metrics: config.metrics,
      coverage: Vec::new(),
      gaps: Vec::new(),
      scopes: Vec::new(),
      counters: Vec::new(),
      heap: None,
      allocation_scopes: None,
      allocation_stacks: None,
      process_memory: None,
      gpu: BTreeMap::new(),
    };
    summary.validate().map_err(SessionError::Summary)?;

    let result = Arc::new(OnceLock::new());
    let stopped = Arc::new(OnceLock::new());
    let heap::BackgroundSources {
      callbacks: samples,
      process,
      heap,
    } = background;

    let mut tracks = BTreeMap::new();
    let prepare_heap = heap.is_some();
    if prepare_heap {
      tracks.insert(heap::TRACK, "Heap activity".to_owned());
    }

    if let Some(input) = &samples {
      tracks.insert(ThreadId(0), input.name().to_owned());
    }

    let clock = SessionClock::new(read_nanoseconds);
    let process = if let Some(sampler) = process {
      let (memory, worker) = sampler.start(clock, prepare_heap)?;
      summary.process_memory = Some(memory);
      if worker.is_some() {
        tracks.insert(process::TRACK, "Process memory".to_owned());
      }
      worker
    } else {
      None
    };

    let names = Arc::new(Mutex::new(tracks));
    summary.buffers = Some(crate::RecorderBuffers {
      queue_capacity: config.capacity,
      queue_peaks: vec![0; config.threads],
      queue_bytes: super::buffer::Ring::bytes(config.threads, config.capacity),
      detail_capacity: config.max_events,
      detail_peak: 0,
      detail_bytes: 0,
    });
    let (retention, saver) = if let Some(limits) = rolling {
      let (history, saver) =
        History::prepare(limits, config.max_events, clock, prepare_heap)?;

      (Retention::History(Box::new(history)), Some(saver))
    } else if config.continuous {
      #[cfg(not(feature = "segments"))]
      return Err(SessionError::Invalid("continuous output requires segments"));
      #[cfg(feature = "segments")]
      {
        let writer = super::continuous::Continuous::prepare(
          &config.directory,
          names.clone(),
          &mut summary,
          config.max_events,
          config.segment_byte_limit,
          prepare_heap,
        )?;
        (Retention::Continuous(writer), None)
      }
    } else {
      let mut events = Vec::new();
      events.try_reserve_exact(config.max_events).map_err(|_| {
        SessionError::Invalid("reduce the manual capture event limit")
      })?;
      let detail = ManualDetail {
        events,
        limit: config.max_events,
        passes: Vec::new(),
      };
      (Retention::Manual(detail), None)
    };

    let generation = if summary
      .metadata
      .as_ref()
      .is_some_and(|settings| settings.streams.contains(&Stream::Application))
    {
      NEXT_GENERATION.fetch_add(1, Ordering::Relaxed) << 32
    } else {
      0
    };
    let mut sink = Capture {
      generation,
      checked_at: 0,
      interval_metric,
      retention,
      aggregates: snapshots
        .map(|(reader, enabled)| reader.begin(session, enabled))
        .or_else(|| {
          (rolling.is_some() || config.continuous).then(Aggregates::default)
        }),
      dictionary: Dictionary::new(&summary.metrics),
      directory: config.directory,
      names: names.clone(),
      summary,
      samples,
      process,
      heap,
      source,
      result: result.clone(),
      stopped: stopped.clone(),
      clock,
    };

    sink.measure_detail();
    let recorder =
      Recorder::with_sink(config.threads, config.capacity, sink, prepare_heap)
        .map_err(SessionError::Recorder)?;

    REJECTED.store(generation, Ordering::Release);
    return Ok(Self {
      saver,
      recorder,
      result,
      names,
      clock,
      session,
      stopped,
      _reservation: reservation,
    });
  }

  /// Obtain the save endpoint for this session.
  ///
  /// # Returns
  /// A handle for submitting rolling saves, or `None` for manual mode.
  pub fn saver(&self) -> Option<&SaveHandle> {
    return self.saver.as_ref();
  }

  /// Identify the current recording across asynchronous callbacks.
  ///
  /// # Returns
  /// The session identifier also used for the local directory.
  pub fn id(&self) -> SessionId {
    return self.session;
  }

  /// Read the portable clock origin captured at session start.
  ///
  /// # Returns
  /// A reference instant for sessions started with [`Self::start`].
  /// Use [`Self::clock`] for timestamps when a platform clock is selected.
  pub fn origin(&self) -> Instant {
    return self.clock.origin;
  }

  /// Obtain a producer clock anchored to the start of this recording.
  ///
  /// # Returns
  /// A copy of the same clock used to finalize the summary.
  pub fn clock(&self) -> SessionClock {
    return self.clock;
  }

  /// Obtain the registration endpoint for application workers.
  ///
  /// # Returns
  /// A weak handle that cannot retain a stopped session's queues.
  pub fn registrar(&self) -> ThreadRegistrar {
    return ThreadRegistrar {
      shared: Arc::downgrade(&self.recorder.shared),
      names: Arc::downgrade(&self.names),
      session: self.session,
      clock: self.clock,
    };
  }

  /// Register the current thread before it enters measured work.
  ///
  /// # Arguments
  /// - `name` - A nonempty display name up to 256 bytes long.
  ///
  /// # Returns
  /// The thread's exclusive producer.
  ///
  /// # Errors
  /// Reports exhausted registration, invalid names and consumer failures.
  pub fn register(&self, name: &str) -> Result<Producer, SessionError> {
    return self.registrar().register(name);
  }

  /// Close admission immediately and request background finalization.
  ///
  /// # Returns
  /// A completion handle. The next recording may start before it finishes.
  pub fn stop(self) -> Completion {
    let rejected = REJECTED.swap(0, Ordering::AcqRel) & COUNT_MASK;
    let _ = self
      .stopped
      .set(Stop::new(self.clock.elapsed_ns(), rejected));
    self.recorder.shared.stopping.store(true, Ordering::SeqCst);
    return Completion {
      recorder: self.recorder,
      result: self.result,
    };
  }
}

/// Thread registration tied to one session, independent of its owner.
#[derive(Clone)]
pub struct ThreadRegistrar {
  /// Weak reference so a registrar cannot keep an ended recording alive.
  shared: std::sync::Weak<super::Shared>,
  /// Weak access to thread labels for this recording only.
  names: std::sync::Weak<Mutex<BTreeMap<ThreadId, String>>>,
  /// Clock used by every thread in the session.
  pub clock: SessionClock,
  /// Identity used to reject stale guards.
  pub session: SessionId,
}

impl ThreadRegistrar {
  /// Claim an exclusive producer before starting measured work.
  ///
  /// # Arguments
  /// - Name of the registering thread, at most 256 bytes.
  ///
  /// # Returns
  /// The caller's thread-bound producer.
  ///
  /// # Errors
  /// Reports expired sessions, invalid names or exhausted registration.
  pub fn register(&self, name: &str) -> Result<Producer, SessionError> {
    let (Some(shared), Some(names)) =
      (self.shared.upgrade(), self.names.upgrade())
    else {
      return Err(SessionError::Invalid("recording has ended"));
    };
    if name.trim().is_empty() || name.len() > 256 {
      return Err(SessionError::Invalid(
        "supply a nonempty thread name of at most 256 bytes",
      ));
    }
    let mut names = names.lock().map_err(|_| {
      return SessionError::Invalid("thread registry unavailable");
    })?;
    if names.len() >= 4096 {
      return Err(SessionError::Invalid(
        "session has reached its limit of 4096 thread names",
      ));
    }
    let producer =
      Recorder::register_shared(&shared).map_err(SessionError::Recorder)?;
    names.insert(producer.thread(), name.to_owned());
    return Ok(producer);
  }
}

/// Completion of one recording, independent of any subsequent session.
pub struct Completion {
  /// Recorder retained until its worker has finished draining.
  recorder: Recorder,
  /// Single publication of the final session directory or failure.
  result: Arc<OnceLock<Outcome>>,
}

impl Completion {
  /// Poll without waiting for the consumer.
  ///
  /// # Returns
  /// True once finalization has ended, including failures.
  pub fn is_finished(&self) -> bool {
    return self.recorder.worker.as_ref().is_none_or(|worker| {
      return worker.is_finished();
    });
  }

  /// Wait outside latency-sensitive callbacks for all files to be published.
  ///
  /// # Returns
  /// The completed session directory.
  ///
  /// # Errors
  /// Reports invalid data, worker failure or the path and storage error.
  pub fn wait(self) -> Result<PathBuf, SessionError> {
    self.recorder.finish().map_err(SessionError::Recorder)?;
    return Arc::into_inner(self.result)
      .and_then(OnceLock::into_inner)
      .ok_or(SessionError::Recorder(RecorderError::ConsumerFailed))?;
  }
}

/// Use wall time only to name the recording. A clock adjustment cannot
/// reuse a previous identity in this process. Publication rejects collisions.
///
/// # Returns
/// A session identifier greater than the last one issued in this process.
///
/// # Errors
/// Reports exhaustion when the previous identifier cannot be incremented.
fn next_session() -> Result<SessionId, SessionError> {
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_nanos() as u64;
  let previous = LAST_SESSION.load(Ordering::Relaxed);
  let next = previous
    .checked_add(1)
    .ok_or(SessionError::Invalid("session identifiers exhausted"))?
    .max(now);
  // Only the owner of the process-wide reservation reaches this point.
  LAST_SESSION.store(next, Ordering::Relaxed);
  return Ok(SessionId(next));
}

/// Manual capture retains complete observations until reconciliation.
struct ManualDetail {
  /// Thread-tagged host events retained for the final trace.
  events: Vec<(ThreadId, Event)>,
  /// Device measurements sharing the host event limit.
  passes: Vec<GpuPass>,
  /// Maximum number of host and device observations combined.
  limit: usize,
}

/// Exactly one strategy owns all detailed observations for this session.
enum Retention {
  /// Complete trace with reconciliation at stop.
  Manual(ManualDetail),
  /// Rolling window shared by explicit saves and automatic triggers.
  History(Box<History>),
  /// Independently recoverable segments written during recording.
  #[cfg(feature = "segments")]
  Continuous(super::continuous::Continuous),
}

impl Retention {
  /// Check the common host and device event budget.
  ///
  /// # Returns
  /// True once the configured trace capacity has been reached.
  fn full(&self) -> bool {
    return matches!(self, Self::Manual(detail)
      if detail.events.len() + detail.passes.len() >= detail.limit);
  }
}

/// The background consumer aggregates measurements before retaining detail.
struct Capture {
  /// High bits identifying this session's rejected-probe counter.
  generation: u64,
  /// Last rejection check in session nanoseconds, bounding the next gap.
  checked_at: u64,
  /// Exclusive detail storage selected before admission opens.
  retention: Retention,
  /// Registered frame interval metric, when pacing is enabled.
  interval_metric: Option<crate::MetricId>,
  /// Shared interval totals with an optional live snapshot destination.
  aggregates: Option<Aggregates>,
  /// Worker-owned metric registry and counter aggregates.
  dictionary: Dictionary,
  /// Session directory for summaries, captures and the index.
  directory: PathBuf,
  /// Producer labels shared with thread registration.
  names: Names,
  /// Cumulative measurements independent of retained event detail.
  summary: Summary,
  /// Worker for periodic process readings when resources are selected.
  process: Option<process::Worker>,
  /// Optional source of allocation totals, scope attribution and stacks.
  heap: Option<Box<dyn heap::HeapSource>>,
  /// Source of preallocated callback samples outside ordinary thread buffers.
  samples: Option<Box<dyn SampleSource>>,
  /// Asynchronous device results drained by the consumer.
  source: Option<Box<dyn GpuSource>>,
  /// Final outcome shared with the completion handle.
  result: Arc<OnceLock<Outcome>>,
  /// Closing boundary supplied by the recording owner.
  stopped: Arc<OnceLock<Stop>>,
  /// Session time source for samples and publication boundaries.
  clock: SessionClock,
}

impl Capture {
  /// Bound unregistered losses by successive consumer polls. The owner
  /// takes the final batch before releasing the process reservation.
  ///
  /// # Arguments
  /// - `count` - Number of newly rejected probes.
  /// - `now` - Current session time in nanoseconds, closing the rejection
  ///   window.
  fn rejections(&mut self, count: u64, now: u64) {
    if count > 0 {
      self.loss(Gap {
        reason: Some(crate::GapReason::UnregisteredThread),
        stream: Stream::Application,
        thread: ThreadId(0),
        first: crate::Timestamp(self.checked_at.min(now)),
        last: crate::Timestamp(now),
        count,
      });
    }
    self.checked_at = now;
  }

  /// Account for each rejected record, including its original stream
  /// and time, without delaying the next producer drain.
  ///
  /// # Arguments
  /// - `writer` - Segment queue that accepts the observation.
  /// - `summary` - Destination for occupancy and rejected observations.
  /// - `record` - Observation to enqueue for continuous recording or account
  ///   for as lost.
  #[cfg(feature = "segments")]
  fn stream(
    writer: &mut super::continuous::Continuous,
    summary: &mut Summary,
    record: crate::SegmentRecord,
  ) {
    let Some(rejected) = writer.push(record, summary) else {
      return;
    };
    for lost in rejected {
      let (thread, time) = lost.origin();
      let stream = match lost {
        crate::SegmentRecord::Host(_, event) => event.stream,
        crate::SegmentRecord::Device(pass) => {
          if pass.missing() {
            // Missing results have already been counted when observed.
            continue;
          }
          Stream::Gpu
        }
      };
      super::loss::record(
        &mut summary.gaps,
        Gap {
          reason: None,
          thread,
          stream,
          first: time,
          last: time,
          count: 1,
        },
      );
    }
  }

  /// Keep device aggregations separate from host scopes and frame time.
  ///
  /// # Arguments
  /// - `pass` - Device result linked to its original session, frame and
  ///   submission.
  fn pass(&mut self, pass: GpuPass) {
    if pass.session != self.summary.session {
      return;
    }

    let gap = Gap {
      reason: None,
      thread: pass.thread,
      stream: Stream::Gpu,
      first: pass.submitted,
      last: pass.submitted,
      count: 1,
    };
    if !pass.valid_identity() {
      return self.loss(gap);
    }
    if pass.exhausted_draws != 0 {
      self.loss(Gap {
        reason: None,
        count: u64::from(pass.exhausted_draws),
        ..gap
      });
    }

    if self.summary.gpu.len() == 1024
      && !self.summary.gpu.contains_key(&pass.label)
    {
      return self.loss(gap);
    }

    pass.accumulate(&mut self.summary.gpu);
    if let Some(aggregates) = &mut self.aggregates {
      aggregates.pass(&pass);
    }

    let full = self.retention.full();
    if pass.missing() || full {
      self.loss(gap);
    }
    match &mut self.retention {
      Retention::Manual(detail) => {
        if !full {
          detail.passes.push(pass);
        }
      }
      Retention::History(history) => history.pass(
        pass,
        Output {
          root: &self.directory,
          summary: &self.summary,
          names: &self.names,
          gpu_enabled: true,
        },
      ),
      #[cfg(feature = "segments")]
      Retention::Continuous(writer) => Self::stream(
        writer,
        &mut self.summary,
        crate::SegmentRecord::Device(pass),
      ),
    }
  }

  /// Aggregate missed observations independently of the producer queues.
  ///
  /// # Arguments
  /// - `stream` - Heap measurement stream that missed observations.
  /// - `count` - Number of new losses since the last sample.
  fn heap_gap(&mut self, stream: crate::Stream, count: u64) {
    let time = crate::Timestamp(self.stopped.get().map_or_else(
      || self.clock.elapsed_ns(),
      |stop| stop.elapsed.saturating_sub(1),
    ));
    self.loss(crate::Gap {
      reason: None,
      stream,
      thread: heap::TRACK,
      first: time,
      last: time,
      count,
    });
  }

  /// A live view can skip a concurrent update. Only the background worker
  /// retries on shutdown after new allocator observations have been disabled.
  ///
  /// # Returns
  /// True if heap sampling is complete or disabled, false if the worker must
  /// retry.
  fn sample_heap(&mut self) -> bool {
    let Some(source) = &self.heap else {
      return true;
    };

    let previous = self
      .summary
      .allocation_stacks
      .as_ref()
      .map_or(0, crate::StackReport::lost);
    if !source.read_stacks(&mut self.summary.allocation_stacks) {
      return false;
    }

    let lost = self
      .summary
      .allocation_stacks
      .as_ref()
      .map_or(0, crate::StackReport::lost)
      .saturating_sub(previous);
    let sample = source.read();
    if lost != 0 {
      self.heap_gap(crate::Stream::AllocationStacks, lost);
    }

    let Some(sample) = sample else {
      return false;
    };
    if let Some(scopes) = sample.scopes {
      let previous = self
        .summary
        .allocation_scopes
        .as_ref()
        .map_or(0, crate::AllocationReport::skipped);
      let missed = scopes.skipped().saturating_sub(previous);
      self.summary.allocation_scopes = Some(scopes);
      if missed > 0 {
        self.heap_gap(crate::Stream::AllocationScopes, missed);
      }
    }

    let Some(report) = sample.totals else {
      return true;
    };
    let previous = self.summary.heap.replace(report);
    if previous == Some(report) {
      return true;
    }

    if let crate::HeapReport::Measured(totals) = report {
      // A known starting balance alone is not an allocation event.
      if totals.allocations != 0 || totals.frees != 0 || totals.skipped != 0 {
        let time = self.stopped.get().map_or_else(
          || self.clock.elapsed_ns(),
          |stop| stop.elapsed.saturating_sub(1),
        );
        heap::publish(totals, previous, crate::Timestamp(time), |event| {
          self.observe(event);
        });
      }
    }
    return true;
  }

  /// Accept a completed process query without waiting on the operating system.
  fn sample_process(&mut self) {
    if let (Some(worker), Some(memory)) =
      (&mut self.process, &mut self.summary.process_memory)
    {
      let stop = self.stopped.get();
      let now =
        stop.map_or_else(|| self.clock.elapsed_ns(), |stop| stop.elapsed);
      if let Some(observation) = worker.poll(memory, now, stop.is_some()) {
        self.observe(observation);
      }
    }
  }

  /// The worker expands callback summaries through the same dictionary,
  /// window and snapshot paths as ordinary thread observations.
  ///
  /// # Returns
  /// True when the sample source still has work, false when absent or drained.
  fn drain_samples(&mut self) -> bool {
    let Some(mut samples) = self.samples.take() else {
      return false;
    };
    let pending = samples.drain(&mut |observation| self.observe(observation));
    self.samples = Some(samples);
    return pending;
  }

  /// Temporarily move the source out while its callback updates this sink.
  ///
  /// # Arguments
  /// - `expire` - Whether to expire outstanding GPU queries during shutdown.
  ///
  /// # Returns
  /// True if the device source reports pending work, false if absent or
  /// finished.
  fn collect(&mut self, expire: bool) -> bool {
    let Some(mut source) = self.source.take() else {
      return false;
    };
    let pending = source.poll(expire, &mut |pass| self.pass(pass));
    self.source = Some(source);
    return pending;
  }

  /// Keep one bounded loss report for each affected thread and stream.
  ///
  /// # Arguments
  /// - `gap` - Rejected interval and count to merge into the matching loss
  ///   report.
  fn loss(&mut self, gap: Gap) {
    super::loss::record(&mut self.summary.gaps, gap);
  }
}

impl Capture {
  /// Keep name validation and loss reporting identical for static probes
  /// and dynamically labeled passes.
  ///
  /// # Arguments
  /// - `thread` - Producer identity used to attribute invalid definitions.
  /// - `event` - Labeled observation to resolve against this session's
  ///   dictionary.
  ///
  /// # Returns
  /// The resolved event, or `None` after accounting for a rejected definition.
  fn resolve_name(
    &mut self,
    thread: ThreadId,
    event: Event<&str>,
  ) -> Option<Event> {
    let resolved = self.dictionary.resolve(&mut self.summary.metrics, event);
    if let Err(reason) = resolved {
      self.loss(Gap {
        reason: Some(reason),
        thread,
        stream: event.stream,
        first: event.time,
        last: event.time,
        count: 1,
      });
    }
    return resolved.ok();
  }
}

impl Capture {
  /// Capture memory and occupancy before publishing live or final statistics.
  fn measure_detail(&mut self) {
    let Some(buffers) = &mut self.summary.buffers else {
      return;
    };
    match &self.retention {
      Retention::History(history) => history.measure(buffers),
      Retention::Manual(detail) => {
        buffers.detail_peak = detail.events.len() + detail.passes.len();
        buffers.detail_bytes =
          (detail.events.capacity() * size_of::<(ThreadId, Event)>()) as u64
            + (detail.passes.capacity() * size_of::<GpuPass>()) as u64;
      }
      #[cfg(feature = "segments")]
      Retention::Continuous(_) => {}
    }
  }
}

impl Sink for Capture {
  fn sample_queue(
    &mut self,
    index: usize,
    ring: &super::buffer::Ring,
    cursor: usize,
  ) {
    if let Some(buffers) = &mut self.summary.buffers {
      let peak = &mut buffers.queue_peaks[index];
      *peak = ring.sample(cursor, *peak);
    }
  }

  fn observe(&mut self, observation: Observation) {
    let (thread, event) = match observation {
      Observation::Hitch(hitch) => {
        if let Retention::History(history) = &mut self.retention {
          history.trigger(
            hitch,
            Output {
              root: &self.directory,
              summary: &self.summary,
              names: &self.names,
              gpu_enabled: self.source.is_some(),
            },
          );
        }
        return;
      }
      Observation::Gap(gap) => return self.loss(gap),
      Observation::Event(thread, event) => (thread, event),
      Observation::Named(thread, event) => {
        let Some(event) = self.resolve_name(thread, event) else {
          return;
        };
        (thread, event)
      }
      Observation::RenderPass(thread, event) => {
        // Bound formatting work even if the application supplies a very
        // long debug label. The dictionary reports overlong keys as loss.
        let label = if event.metric.len() > 256 {
          String::new()
        } else {
          format!("{}{}", crate::model::RENDER_PASS_PREFIX, event.metric)
        };
        let named = Event {
          metric: label.as_str(),
          stream: event.stream,
          frame: event.frame,
          time: event.time,
          payload: event.payload,
        };
        let Some(event) = self.resolve_name(thread, named) else {
          return;
        };
        (thread, event)
      }
    };
    // Engine sessions already declare their streams. Direct producers
    // can instead introduce their first definition during recording.
    if self.aggregates.is_none() {
      if let Some(metadata) = self.summary.metadata.as_mut() {
        if !metadata.streams.contains(&event.stream) {
          metadata.streams.push(event.stream);
        }
      }
    }
    if !self.dictionary.sample(event) {
      self.loss(Gap {
        reason: Some(crate::GapReason::InvalidProbe),
        thread,
        stream: event.stream,
        first: event.time,
        last: event.time,
        count: 1,
      });
      return;
    }
    // Runtime emits the preceding interval at the following update start.
    // Observe before rolling eviction or a manual retention limit.
    if self.interval_metric == Some(event.metric)
      && event.stream == Stream::Runtime
    {
      if let (Some(frame), super::Payload::Counter(value)) =
        (event.frame, event.payload)
      {
        if value.is_finite()
          && value >= 0.0
          && value <= event.time.0 as f64
          && value.fract() == 0.0
        {
          self.summary.frames.observe(crate::FramePeak {
            frame,
            end_ns: event.time,
            duration_ns: value as u64,
          });
        }
      }
    }

    if self.retention.full() {
      return self.loss(Gap {
        reason: None,
        thread,
        stream: event.stream,
        first: event.time,
        last: event.time,
        count: 1,
      });
    }
    if let Some(aggregates) = &mut self.aggregates {
      if matches!(self.retention, Retention::Manual(_)) {
        aggregates.observe(event);
      } else {
        aggregates.observe_streamed(thread, event);
      }
    }

    match &mut self.retention {
      Retention::Manual(detail) => detail.events.push((thread, event)),
      Retention::History(history) => history.event(
        thread,
        event,
        Output {
          root: &self.directory,
          summary: &self.summary,
          names: &self.names,
          gpu_enabled: self.source.is_some(),
        },
      ),
      #[cfg(feature = "segments")]
      Retention::Continuous(writer) => Self::stream(
        writer,
        &mut self.summary,
        crate::SegmentRecord::Host(thread, event),
      ),
    }
  }

  fn poll(&mut self) {
    if self.generation != 0 {
      let previous = REJECTED.load(Ordering::Acquire);
      if previous & !COUNT_MASK == self.generation
        && REJECTED
          .compare_exchange(
            previous,
            self.generation,
            Ordering::AcqRel,
            Ordering::Relaxed,
          )
          .is_ok()
      {
        self.rejections(previous & COUNT_MASK, self.clock.elapsed_ns());
      }
    }
    self.sample_heap();
    self.sample_process();
    self.drain_samples();
    let pending = self.collect(false);
    self.measure_detail();
    if let Retention::History(history) = &mut self.retention {
      history.poll(
        self
          .stopped
          .get()
          .map_or_else(|| self.clock.elapsed_ns(), |stop| stop.elapsed),
        pending,
        false,
        Output {
          root: &self.directory,
          summary: &self.summary,
          names: &self.names,
          gpu_enabled: self.source.is_some(),
        },
      );
    }
    if self.stopped.get().is_some() {
      return;
    }
    if let Some(aggregates) = &mut self.aggregates {
      aggregates.poll(
        self.clock.elapsed_ns(),
        pending,
        &self.summary,
        &mut self.dictionary,
      );
    }
  }

  fn finish(mut self) {
    // Only this session's worker drains. A new recording can start while
    // the previous device callbacks are still in flight.
    let start = Instant::now();
    // Admission closed before stop. A callback already publishing its
    // fixed record may finish on another core. Only this worker waits.
    while self.drain_samples() {
      std::thread::yield_now();
    }
    self.samples = None;
    while !self.sample_heap() {
      std::thread::yield_now();
    }
    self.heap = None;
    self.sample_process();
    self.process = None;
    while self.collect(false) {
      if start.elapsed() >= Duration::from_millis(250) {
        self.collect(true);
        break;
      }
      std::thread::sleep(Duration::from_millis(1));
    }
    self.measure_detail();
    if let Some(stop) = self.stopped.get() {
      self.rejections(stop.rejected, stop.elapsed.saturating_sub(1));
    }
    self.summary.counters = self.dictionary.counters();
    self.summary.elapsed_ns = self
      .stopped
      .get()
      .map(|stop| stop.elapsed)
      .unwrap_or_else(|| self.clock.elapsed_ns());
    let completion = self.result.clone();
    let stopped = self.stopped.clone();
    let result = self.publish();
    if result.is_ok() {
      if let Some(stop) = stopped.get() {
        stop.published();
      }
    }
    let _ = completion.set(result);
  }
}

impl Capture {
  /// Drain the selected storage strategy, then finalize one shared summary.
  ///
  /// # Returns
  /// The published session directory after all accepted writes finish.
  ///
  /// # Errors
  /// Reports invalid measurements, worker failure or an unavailable file.
  /// Continuous errors retain the last successfully saved interval.
  fn publish(mut self) -> Outcome {
    let (manual, captures, error, tracks) = match self.retention {
      Retention::Manual(mut detail) => {
        detail
          .passes
          .sort_unstable_by_key(|pass| (pass.submission, pass.pass, pass.draw));
        trace::reconcile(&mut self.summary, &detail.events)?;
        (Some(detail), Vec::new(), None, Vec::new())
      }
      Retention::History(mut history) => {
        history.poll(
          self.summary.elapsed_ns,
          false,
          true,
          Output {
            root: &self.directory,
            summary: &self.summary,
            names: &self.names,
            gpu_enabled: self.source.is_some(),
          },
        );
        let catalog = history.finish(&mut self.summary)?;
        (None, catalog.entries, catalog.error, Vec::new())
      }
      #[cfg(feature = "segments")]
      Retention::Continuous(writer) => {
        let catalog = writer.finish(&mut self.summary)?;
        for entry in &catalog.entries {
          self.summary.elapsed_ns = self.summary.elapsed_ns.max(entry.end_ns);
        }
        for gap in catalog.losses.into_values() {
          super::loss::record(&mut self.summary.gaps, gap);
        }
        (None, catalog.entries, catalog.error, catalog.counter_tracks)
      }
    };

    self.summary.capture_count = captures.len() + usize::from(manual.is_some());
    let enabled = if let Some(aggregates) = &self.aggregates {
      if manual.is_none() {
        self.summary.scopes = aggregates.final_scope_totals();
      }
      aggregates.enabled.as_slice()
    } else {
      &[]
    };
    trace::finalize(&mut self.summary, enabled)?;
    if let Some(aggregates) = &mut self.aggregates {
      self.summary.last_publication =
        aggregates.publish(self.summary.clone(), &mut self.dictionary, true);
    }

    if let Some(mut detail) = manual {
      let names = self
        .names
        .lock()
        .map_err(|_| SessionError::Invalid("thread registry unavailable"))?;
      return trace::save(
        &self.directory,
        self.summary,
        &names,
        &mut detail.events,
        &detail.passes,
      );
    }

    // Preserve a storage failure even when the best-effort summary fails too.
    let last_saved =
      captures.last().map(|entry| (entry.start_ns, entry.end_ns));
    let publication =
      trace::save_summary(&self.directory, &self.summary, captures, &tracks);
    if self.summary.continuous.is_some() {
      let failure = |cause| SessionError::Continuous {
        cause: Box::new(cause),
        last_saved,
      };
      if let Some(cause) = error {
        return Err(failure(cause));
      }
      return publication.map_err(failure);
    }
    let directory = publication?;
    if let Some(cause) = error {
      return Err(cause);
    }
    return Ok(directory);
  }
}

/// Stall the real disk worker at name resolution. Both the producer and
/// the consumer must progress before the writer can publish any files.
#[cfg(all(test, feature = "segments"))]
#[test]
fn stalled_disk_preserves_producer_progress_and_bounds_memory() {
  use crate::{
    SessionReader,
    Timestamp,
  };

  let root =
    std::env::temp_dir().join(format!("lambda-stalled-{}", std::process::id()));
  let snapshots = Snapshots::default();
  let session = ManualSession::start_publishing(
    ManualConfig {
      directory: root.clone(),
      continuous: true,
      max_events: 8,
      threads: 1,
      capacity: 1024,
      ..Default::default()
    },
    None,
    None,
    Some((&snapshots, &[Stream::Application])),
    None,
  )
  .unwrap();

  let mut producer = session.register("game").unwrap();
  let lock = session.names.lock().unwrap();

  let start = Instant::now();
  for sample in 1..=512 {
    assert!(producer.record_named(Event {
      metric: "requests",
      stream: Stream::Application,
      frame: None,
      time: Timestamp(sample),
      payload: super::Payload::Counter(sample as f64)
    }));
  }
  let elapsed = start.elapsed();

  let wait = Instant::now();
  let live = loop {
    if let Some(view) = snapshots.latest() {
      if view
        .summary
        .counters
        .first()
        .is_some_and(|counter| counter.samples == 512)
      {
        break view;
      }
    }
    assert!(
      wait.elapsed() < Duration::from_secs(5),
      "consumer waited on writer"
    );
    std::thread::sleep(Duration::from_millis(1));
  };

  let limits = live.summary.continuous.unwrap();
  let retained = 512 - limits.dropped;
  assert_eq!((limits.capacity, limits.queue_capacity), (8, 4));
  assert!((32..=40).contains(&retained));
  let thread = producer.thread();
  let reported: u64 = live.summary.gaps.iter().map(|gap| gap.count).sum();
  assert_eq!(reported, limits.dropped);

  drop(lock);
  // A partial tail still reaches disk after the worker resumes.
  assert!(producer.record_named(Event {
    metric: "resumed",
    stream: Stream::Application,
    frame: None,
    time: Timestamp(513),
    payload: super::Payload::Marker
  }));
  drop(producer);

  let directory = session.stop().wait().unwrap();
  let reader = SessionReader::open(&directory).unwrap();
  let saved = reader.summary().continuous.unwrap();

  assert_eq!(saved.written + saved.dropped, 513);
  assert_eq!(saved.dropped, limits.dropped);
  assert_eq!(reader.summary().counters[0].samples, 512);

  // The writer can dequeue one batch between two overflows. Reconstruct
  // every missing run from saved timestamps, including that possible island.
  let mut expected = Vec::new();
  let mut next = 1;
  for entry in &reader.index().captures {
    let segment = crate::Segment::open(directory.join(&entry.path)).unwrap();
    for record in segment.records {
      let (owner, time) = record.origin();
      assert_eq!(owner, thread);
      assert!((next..=513).contains(&time.0));
      if time.0 > next {
        expected.push(Gap {
          thread,
          stream: Stream::Application,
          reason: None,
          first: Timestamp(next),
          last: Timestamp(time.0 - 1),
          count: time.0 - next,
        });
      }
      next = time.0 + 1;
    }
  }
  assert_eq!(next, 514);
  assert_eq!(live.summary.gaps, expected);
  assert_eq!(reader.summary().gaps, expected);

  let tail = crate::Segment::open(
    directory.join(&reader.index().captures.last().unwrap().path),
  )
  .unwrap();
  assert_eq!(tail.header.first_record, 512);
  assert_eq!(tail.header.metrics[0].key, "resumed");

  println!(
    "512 accepted in {elapsed:?} while blocked, {retained} retained, \
     {} dropped, {} bytes saved with tail",
    limits.dropped, saved.bytes
  );
  std::fs::remove_dir_all(root).unwrap();
}
