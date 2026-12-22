//! Bounded transport for enabled probes. Prepare the recorder and register
//! each producer outside measured work. Only the consumer invokes the sink.

mod buffer;
#[cfg(feature = "segments")]
mod continuous;
mod dictionary;
mod gpu;
mod heap;
mod loss;
mod manual;
mod process;
mod rolling;
mod shutdown;
mod snapshot;
mod trace;

use std::{
  cell::Cell,
  error::Error,
  fmt,
  io,
  marker::PhantomData,
  rc::Rc,
  sync::{
    atomic::{
      AtomicBool,
      AtomicU32,
      AtomicU8,
      Ordering,
    },
    Arc,
  },
  thread::{
    self,
    JoinHandle,
  },
  time::Duration,
};

use buffer::{
  Loss,
  Ring,
};
pub use gpu::{
  GpuPass,
  GpuSource,
  PassResult,
};
pub use heap::{
  BackgroundSources,
  HeapSample,
  HeapSource,
  HEAP_METRICS,
};
pub use manual::{
  Completion,
  ManualConfig,
  ManualSession,
  SampleSource,
  SessionClock,
  SessionError,
  ThreadRegistrar,
};
pub use process::ProcessSampler;
pub use rolling::{
  HistoryLimits,
  Hitch,
  HitchBasis,
  SaveHandle,
  SavedCapture,
};
pub use shutdown::finish_on_return;
pub use snapshot::{
  Recent,
  Snapshot,
  Snapshots,
};

pub use crate::{
  event::{
    Event,
    Payload,
  },
  Gap,
};
use crate::{
  Stream,
  ThreadId,
  Timestamp,
};

/// The consumer receives events in producer order. Loss reports travel
/// independently and carry their original timestamps.
#[derive(Clone, Debug, PartialEq)]
pub enum Observation {
  /// Accepted measurement and its registered owner.
  Event(ThreadId, Event),
  /// Static label resolved by the consumer outside measured callbacks.
  Named(ThreadId, Event<&'static str>),
  /// A named CPU pass sharing immutable label storage with its descriptor.
  RenderPass(ThreadId, Event<Arc<str>>),
  /// A frame crossed the configured threshold on the runtime thread.
  Hitch(Hitch),
  /// Affected interval and count, even if no further event fits.
  Gap(Gap),
}

/// Failures during setup, registration or final draining.
#[derive(Debug)]
pub enum RecorderError {
  /// A limit was zero or storage could not be reserved.
  Capacity,
  /// No drained thread slot remains.
  Full,
  /// The consumer cannot become a source of observations.
  InternalThread,
  /// Producer identifiers cannot be reused within a recording.
  IdentifiersExhausted,
  /// The operating system could not start the consumer.
  Spawn(io::Error),
  /// The sink panicked during processing.
  ConsumerFailed,
}

impl fmt::Display for RecorderError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::Capacity => formatter.write_str(
        "choose positive thread and event limits that fit in memory",
      ),
      Self::Full => formatter.write_str(
        "no free producer slot, drain retired threads or raise the limit",
      ),
      Self::InternalThread => formatter.write_str(
        "register application threads outside the profiler consumer",
      ),
      Self::IdentifiersExhausted => formatter
        .write_str("thread identifiers exhausted, start a new recording"),
      Self::Spawn(error) => write!(formatter, "cannot start consumer: {error}"),
      Self::ConsumerFailed => formatter
        .write_str("profiler consumer panicked, recording is incomplete"),
    };
  }
}

impl Error for RecorderError {}

thread_local! {
  static INTERNAL: Cell<bool> = const { Cell::new(false) };
}

/// Identify work performed by the recorder itself.
///
/// # Returns
/// True on internal workers, where probes must skip instrumentation.
pub fn is_recorder_thread() -> bool {
  return INTERNAL.try_with(Cell::get).unwrap_or(true);
}

/// Rust can allocate thread-local destructor storage before entering the
/// closure. When measuring the heap, finish this bootstrap and install the
/// exclusion flag before the application opens its measurement window.
/// A disconnected worker fails preparation instead of stranding the caller.
/// Neither the allocator nor an active producer takes part in this handshake.
///
/// # Arguments
/// - `name` - Name assigned to the background thread.
/// - `prepare_heap` - Whether to wait for heap accounting isolation before
///   returning.
/// - `run` - Worker body executed after initialization.
///
/// # Returns
/// Handle for joining the worker and retrieving its result.
///
/// # Errors
/// Reports thread creation failure or termination before the startup signal.
fn spawn_worker<Value: Send + 'static>(
  name: &str,
  prepare_heap: bool,
  run: impl FnOnce() -> Value + Send + 'static,
) -> Result<JoinHandle<Value>, RecorderError> {
  let (ready, started) = prepare_heap
    .then(|| std::sync::mpsc::sync_channel(0))
    .unzip();
  let worker = thread::Builder::new()
    .name(name.into())
    .spawn(move || {
      INTERNAL.set(true);
      if let Some(ready) = ready {
        let _ = ready.send(());
      }
      return run();
    })
    .map_err(RecorderError::Spawn)?;
  if let Some(started) = started {
    started.recv().map_err(|_| RecorderError::ConsumerFailed)?;
  }
  return Ok(worker);
}

// The registering thread exclusively claims a free slot. On exit it
// hands ownership to the reader, which drains before allowing reuse.
const FREE: u8 = 0;
const REGISTERING: u8 = 1;
const ACTIVE: u8 = 2;
const WRITING: u8 = 3;
const RETIRED: u8 = 4;

/// Keep the loss array in stream discriminant order.
const STREAMS: [Stream; 10] = [
  Stream::Application,
  Stream::Runtime,
  Stream::Render,
  Stream::Gpu,
  Stream::Physics,
  Stream::Audio,
  Stream::Resources,
  Stream::Allocations,
  Stream::AllocationScopes,
  Stream::AllocationStacks,
];

/// Storage lives through thread exit so a stalled reader can still drain it.
struct Slot {
  /// Registration and drain state governing when the slot can be reused.
  state: AtomicU8,
  /// Identifier of the current producer, retained until its events drain.
  thread: AtomicU32,
  /// Fixed queue with a single writer and a single reader.
  ring: Ring,
  /// Overflow statistics kept outside the ring, indexed in stream order.
  losses: [Loss; STREAMS.len()],
}

/// State shared by the recorder, registered producers and consumer.
struct Shared {
  /// Fixed set of producer queues allocated before accepting events.
  slots: Box<[Slot]>,
  /// Source of session-local identifiers for new registrations.
  next_thread: AtomicU32,
  /// Shutdown flag that prevents new work while the consumer drains.
  stopping: AtomicBool,
  /// Number of event entries reserved in each ring.
  capacity: usize,
}

/// One thread's exclusive write endpoint. Dropping it retires its slot.
pub struct Producer {
  /// Keeps the recording's storage alive while this producer owns a slot.
  shared: Arc<Shared>,
  /// Index of the slot leased to this producer.
  slot: usize,
  /// Stable origin of the events and loss reports in this lease.
  thread: ThreadId,
  /// Next write position, advanced only after successful publication.
  cursor: usize,
  /// Thread affinity marker for the exclusive write endpoint.
  local: PhantomData<Rc<()>>,
}

impl Producer {
  /// Check whether this endpoint still belongs to an active recording.
  ///
  /// # Returns
  /// False after this session closes, including across restarts.
  pub fn is_active(&self) -> bool {
    return !self.shared.stopping.load(Ordering::Acquire);
  }

  /// Identify the owner of observations emitted by this endpoint.
  ///
  /// # Returns
  /// A stable identifier never reassigned during the recording.
  pub fn thread(&self) -> ThreadId {
    return self.thread;
  }

  /// Attempt one write without allocating, waiting or calling the sink.
  ///
  /// # Arguments
  /// - `event` - A prepared measurement on the session clock.
  ///
  /// # Returns
  /// True on admission. Full rings count losses. A closed recorder ignores
  /// stale producers without changing the completed recording.
  #[must_use]
  pub fn record(&mut self, event: Event) -> bool {
    return self.submit(
      Some(Observation::Event(self.thread, event)),
      event.stream,
      event.time,
    );
  }

  /// Submit a measurement with a static label for background resolution.
  ///
  /// # Arguments
  /// - `event` - A measurement whose name outlives the recording.
  ///
  /// # Returns
  /// True when the buffer accepts the event.
  #[must_use]
  #[inline]
  pub fn record_named(&mut self, event: Event<&'static str>) -> bool {
    return self.submit(
      Some(Observation::Named(self.thread, event)),
      event.stream,
      event.time,
    );
  }

  /// Transfer one completed render pass without copying the label bytes.
  ///
  /// # Arguments
  /// - `event` - Timed pass with a shared, preallocated name.
  ///
  /// # Returns
  /// True when accepted. Rejected passes contribute to stream loss.
  #[must_use]
  pub fn record_render_pass(&mut self, event: Event<Arc<str>>) -> bool {
    let stream = event.stream;
    let time = event.time;
    return self.submit(
      Some(Observation::RenderPass(self.thread, event)),
      stream,
      time,
    );
  }

  /// Arm or extend a capture in producer order without copying history.
  ///
  /// # Arguments
  /// - `hitch` - Completed frame and its measured trigger condition.
  ///
  /// # Returns
  /// True on admission. A full ring reports runtime loss independently.
  #[must_use]
  pub fn trigger(&mut self, hitch: Hitch) -> bool {
    return self.submit(
      Some(Observation::Hitch(hitch)),
      Stream::Runtime,
      Timestamp(hitch.at_ns),
    );
  }

  /// Account for a measurement that could not complete.
  ///
  /// # Arguments
  /// - `stream` - The affected coverage domain.
  /// - `time` - When collection failed.
  ///
  /// # Returns
  /// No value. The loss reaches the consumer outside the event buffer.
  pub fn report_loss(&mut self, stream: Stream, time: Timestamp) {
    self.submit(None, stream, time);
  }

  /// Share the close handshake across accepted events and explicit losses.
  ///
  /// # Arguments
  /// - `observation` - Event to publish, or `None` to report a rejected
  ///   observation.
  /// - `stream` - Stream charged for a rejected write.
  /// - `time` - Session time used for gap accounting.
  ///
  /// # Returns
  /// True for an accepted event, false for a rejection or a closing session.
  #[inline]
  fn submit(
    &mut self,
    observation: Option<Observation>,
    stream: Stream,
    time: Timestamp,
  ) -> bool {
    if self.shared.stopping.load(Ordering::Relaxed) {
      return false;
    }
    let slot = &self.shared.slots[self.slot];
    // Pair with the stop flag and the consumer's final state check. Either
    // the consumer observes this writer, or the writer observes closure.
    slot.state.store(WRITING, Ordering::SeqCst);
    let mut accepted = false;
    if !self.shared.stopping.load(Ordering::SeqCst) {
      // SAFETY: Registration assigned this slot exclusively to this
      // thread-bound endpoint. Retirement happens only after its last use.
      if let Some(observation) = observation {
        accepted = unsafe { slot.ring.push(&mut self.cursor, observation) };
      }
      if !accepted {
        slot.losses[stream as usize].reject(time);
      }
    }
    slot.state.store(ACTIVE, Ordering::Release);
    return accepted;
  }
}

impl Drop for Producer {
  fn drop(&mut self) {
    self.shared.slots[self.slot]
      .state
      .store(RETIRED, Ordering::Release);
  }
}

/// Allow a background sink to finalize once the final drain is complete.
trait Sink: Send + 'static {
  fn observe(&mut self, observation: Observation);

  /// Sample the ring once per nonempty drain, before
  /// dispatching the first record.
  fn sample_queue(&mut self, _index: usize, _ring: &Ring, _cursor: usize) {}

  fn poll(&mut self) {}

  fn finish(self)
  where
    Self: Sized,
  {
  }
}

impl<Callback: FnMut(Observation) + Send + 'static> Sink for Callback {
  fn observe(&mut self, observation: Observation) {
    self(observation);
  }
}

/// Fixed-capacity per-thread buffers and their single background consumer.
/// Drop requests asynchronous shutdown. Use `finish` outside callbacks to
/// wait for all accepted events and trailing losses.
pub struct Recorder {
  /// Registration and shutdown state shared with the worker.
  shared: Arc<Shared>,
  /// Consumer handle taken once when waiting for finalization.
  worker: Option<JoinHandle<()>>,
}

impl Recorder {
  /// Reserve all thread slots and start the isolated consumer.
  ///
  /// # Arguments
  /// - `threads` - Maximum simultaneous producers, including draining slots.
  /// - `capacity` - Event entries per producer.
  /// - `sink` - Invoked only by the background thread.
  ///
  /// # Returns
  /// A recorder ready for registration.
  ///
  /// # Errors
  /// Rejects invalid capacities, failed reservations and thread spawn errors.
  pub fn new(
    threads: usize,
    capacity: usize,
    sink: impl FnMut(Observation) + Send + 'static,
  ) -> Result<Self, RecorderError> {
    return Self::with_sink(threads, capacity, sink, false);
  }

  /// Use a sink with optional finalization on the consumer thread.
  ///
  /// # Arguments
  /// - `threads` - Maximum number of simultaneous producers.
  /// - `capacity` - Ring entries reserved per producer.
  /// - `sink` - Consumer of observations and finalization requests.
  /// - `prepare_heap` - Whether to prepare the worker for heap tracking.
  ///
  /// # Returns
  /// A recorder with allocated producer slots and a running consumer.
  ///
  /// # Errors
  /// Reports invalid capacities, reservation failure or worker startup failure.
  fn with_sink(
    threads: usize,
    capacity: usize,
    sink: impl Sink,
    prepare_heap: bool,
  ) -> Result<Self, RecorderError> {
    if threads == 0 || capacity == 0 || threads > u32::MAX as usize {
      return Err(RecorderError::Capacity);
    }
    let mut slots = Vec::new();
    slots
      .try_reserve_exact(threads)
      .map_err(|_| RecorderError::Capacity)?;
    for _ in 0..threads {
      slots.push(Slot {
        state: AtomicU8::new(FREE),
        thread: AtomicU32::new(0),
        ring: Ring::new(capacity)?,
        losses: std::array::from_fn(|_| Loss::default()),
      });
    }
    let shared = Arc::new(Shared {
      slots: slots.into_boxed_slice(),
      next_thread: AtomicU32::new(1),
      stopping: AtomicBool::new(false),
      capacity,
    });
    let mut cursors = vec![0; threads];
    let consumer = shared.clone();
    let worker = spawn_worker("lambda-profiler", prepare_heap, move || {
      consume(&consumer, &mut cursors, sink);
    })?;
    return Ok(Self {
      shared,
      worker: Some(worker),
    });
  }

  /// Register a producer on the current thread outside measured callbacks.
  ///
  /// # Returns
  /// A thread-bound endpoint with an empty ring and a fresh identifier.
  ///
  /// # Errors
  /// Reports registry exhaustion, attempted self-instrumentation or a
  /// failed consumer.
  pub fn register(&self) -> Result<Producer, RecorderError> {
    if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
      return Err(RecorderError::ConsumerFailed);
    }
    return Self::register_shared(&self.shared);
  }

  /// Claim one preallocated slot for the registering thread.
  ///
  /// # Arguments
  /// - `shared` - Recorder state that owns the producer registry.
  ///
  /// # Returns
  /// A thread-bound endpoint with a unique recording identity.
  ///
  /// # Errors
  /// Reports internal thread registration, a stopped consumer, exhausted
  /// identities or a full registry.
  fn register_shared(shared: &Arc<Shared>) -> Result<Producer, RecorderError> {
    if is_recorder_thread() {
      return Err(RecorderError::InternalThread);
    }
    if shared.stopping.load(Ordering::Acquire) {
      return Err(RecorderError::ConsumerFailed);
    }

    for (index, slot) in shared.slots.iter().enumerate() {
      if slot
        .state
        .compare_exchange(
          FREE,
          REGISTERING,
          Ordering::Acquire,
          Ordering::Relaxed,
        )
        .is_err()
      {
        continue;
      }

      let Ok(identity) = shared.next_thread.try_update(
        Ordering::Relaxed,
        Ordering::Relaxed,
        |current| {
          // The top two identifiers belong to the process and heap tracks.
          return current.checked_add(1).filter(|next| *next <= heap::TRACK.0);
        },
      ) else {
        slot.state.store(FREE, Ordering::Release);
        return Err(RecorderError::IdentifiersExhausted);
      };

      slot.thread.store(identity, Ordering::Relaxed);
      slot.state.store(ACTIVE, Ordering::Release);
      return Ok(Producer {
        shared: shared.clone(),
        slot: index,
        thread: ThreadId(identity),
        cursor: 0,
        local: PhantomData,
      });
    }

    return Err(RecorderError::Full);
  }

  /// Close admission and join the consumer after the final drain.
  ///
  /// # Returns
  /// Success once the sink has processed every admitted event and gap.
  ///
  /// # Errors
  /// Reports a consumer panic.
  pub fn finish(mut self) -> Result<(), RecorderError> {
    self.shared.stopping.store(true, Ordering::SeqCst);
    if let Some(worker) = self.worker.take() {
      worker.join().map_err(|_| RecorderError::ConsumerFailed)?;
    }
    return Ok(());
  }
}

impl Drop for Recorder {
  fn drop(&mut self) {
    self.shared.stopping.store(true, Ordering::SeqCst);
  }
}

/// Limit each pass to one ring per producer so a busy thread cannot starve
/// its peers. Polling avoids waking a sleeping thread from an audio callback.
///
/// # Arguments
/// - `shared` - Producer slots and shutdown state shared with the consumer.
/// - `cursors` - One mutable read position per producer ring.
/// - `sink` - Handler receiving observations, polling callbacks and the final
///   drain.
fn consume(shared: &Shared, cursors: &mut [usize], mut sink: impl Sink) {
  loop {
    let stopping = shared.stopping.load(Ordering::SeqCst);
    let mut pending = false;
    let mut progress = false;

    for (index, (slot, cursor)) in
      shared.slots.iter().zip(cursors.iter_mut()).enumerate()
    {
      let state = slot.state.load(Ordering::SeqCst);
      if state == FREE || state == REGISTERING {
        continue;
      }
      pending |= state == WRITING;
      let thread = ThreadId(slot.thread.load(Ordering::Relaxed));
      for position in 0..shared.capacity {
        // SAFETY: This worker owns the sole read cursor for this slot.
        let Some(event) = (unsafe { slot.ring.pop(cursor) }) else {
          break;
        };
        if position == 0 {
          sink.sample_queue(index, &slot.ring, *cursor);
        }
        progress = true;
        sink.observe(event);
      }
      for stream in STREAMS {
        if let Some(gap) = slot.losses[stream as usize].take(thread, stream) {
          progress = true;
          sink.observe(Observation::Gap(gap));
        }
      }
      if state == RETIRED {
        *cursor = 0;
        slot.state.store(FREE, Ordering::Release);
      }
    }

    sink.poll();
    if stopping && !pending {
      sink.finish();
      return;
    }

    if !progress {
      thread::sleep(Duration::from_millis(1));
    }
  }
}
