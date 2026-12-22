//! Device callbacks may outlive any number of sessions. They borrow only
//! static atomics and a copyable clock. The worker owns all aggregation.

use std::sync::{
  atomic::{
    AtomicBool,
    AtomicU64,
    AtomicUsize,
    Ordering,
  },
  OnceLock,
};

use lambda_profiler::{
  recording::{
    Event,
    Observation,
    Payload,
    SampleSource,
    SessionClock,
  },
  Gap,
  Stream,
  ThreadId,
  Timestamp,
};

use crate::profiling::ProfilerError;

// Each recording leases a separate bank until its worker drains. Static
// storage keeps a delayed callback safe even across a stop and restart.
const BANK_COUNT: usize = 4;
const CAPACITY: usize = 128;
static BANKS: [Bank; BANK_COUNT] = [const { Bank::new() }; BANK_COUNT];
static CLOCK: OnceLock<SessionClock> = OnceLock::new();
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// One completed device callback, measured without retaining audio samples.
struct Sample {
  /// Callback completion time in session nanoseconds.
  time: u64,
  /// Callback execution time in nanoseconds.
  elapsed: u64,
  /// Number of sample frames in the device buffer.
  frames: u64,
  /// Device sample rate in frames per second.
  rate: u64,
}

/// One writer claims an empty cell without retrying. The worker acquires
/// the completed fields before returning the cell to the pool.
struct Cell {
  /// Ownership state moving from empty to writing to ready and back.
  state: AtomicUsize,
  /// Callback completion time in nanoseconds relative to the recording.
  time: AtomicU64,
  /// Measured duration in nanoseconds, published with the ready state.
  elapsed: AtomicU64,
  /// Sample frames processed by the callback.
  frames: AtomicU64,
  /// Sample frames per second used to calculate the buffer deadline.
  rate: AtomicU64,
}

impl Cell {
  const EMPTY: usize = 0;
  const WRITING: usize = 1;
  const READY: usize = 2;

  /// Initialize a reusable callback cell without allocating storage.
  ///
  /// # Returns
  /// An empty cell with no published sample.
  const fn new() -> Self {
    return Self {
      state: AtomicUsize::new(Self::EMPTY),
      time: AtomicU64::new(0),
      elapsed: AtomicU64::new(0),
      frames: AtomicU64::new(0),
      rate: AtomicU64::new(0),
    };
  }

  /// Try to claim the cell and publish all four measurements together.
  ///
  /// # Arguments
  /// - `sample` - Completed callback data copied into this cell.
  ///
  /// # Returns
  /// False if a writer or an unread sample already owns the cell.
  fn put(&self, sample: Sample) -> bool {
    if self
      .state
      .compare_exchange(
        Self::EMPTY,
        Self::WRITING,
        Ordering::Acquire,
        Ordering::Relaxed,
      )
      .is_err()
    {
      return false;
    }
    self.time.store(sample.time, Ordering::Relaxed);
    self.elapsed.store(sample.elapsed, Ordering::Relaxed);
    self.frames.store(sample.frames, Ordering::Relaxed);
    self.rate.store(sample.rate, Ordering::Relaxed);
    self.state.store(Self::READY, Ordering::Release);
    return true;
  }

  /// Copy a published sample before releasing the cell to the next writer.
  ///
  /// # Returns
  /// The completed sample, or no value while the cell is empty or being
  /// written.
  fn take(&self) -> Option<Sample> {
    if self.state.load(Ordering::Acquire) != Self::READY {
      return None;
    }
    let sample = Sample {
      time: self.time.load(Ordering::Relaxed),
      elapsed: self.elapsed.load(Ordering::Relaxed),
      frames: self.frames.load(Ordering::Relaxed),
      rate: self.rate.load(Ordering::Relaxed),
    };
    self.state.store(Self::EMPTY, Ordering::Release);
    return Some(sample);
  }
}

/// Static storage leased to a recording until its audio source finishes.
struct Bank {
  /// Whether this bank is reserved by a recording.
  leased: AtomicBool,
  /// Session start in nanoseconds on the shared callback clock.
  origin: AtomicU64,
  /// Callbacks still accessing this storage during shutdown or reuse.
  writers: AtomicUsize,
  /// Sequence used to choose the next candidate cell.
  next: AtomicUsize,
  /// Total samples rejected because a cell was unavailable.
  lost: AtomicU64,
  /// Earliest rejected completion time in session nanoseconds.
  first_rejected: AtomicU64,
  /// Latest rejected completion time in session nanoseconds.
  last_rejected: AtomicU64,
  /// Fixed handoff storage shared by callbacks and one draining worker.
  cells: [Cell; CAPACITY],
}

impl Bank {
  /// Prepare a bank before any device callback can register.
  ///
  /// # Returns
  /// An unleased bank with empty cells and no pending losses.
  const fn new() -> Self {
    return Self {
      leased: AtomicBool::new(false),
      origin: AtomicU64::new(0),
      writers: AtomicUsize::new(0),
      next: AtomicUsize::new(0),
      lost: AtomicU64::new(0),
      first_rejected: AtomicU64::new(u64::MAX),
      last_rejected: AtomicU64::new(0),
      cells: [const { Cell::new() }; CAPACITY],
    };
  }

  /// A full cell or invalid device configuration loses one summary.
  ///
  /// # Arguments
  /// - `sample` - Completed callback measurement to publish without blocking.
  fn publish(&self, sample: Sample) {
    let time = sample.time;
    let index = self.next.fetch_add(1, Ordering::Relaxed) % CAPACITY;
    if sample.rate == 0 || sample.frames == 0 || !self.cells[index].put(sample)
    {
      self.first_rejected.fetch_min(time, Ordering::Relaxed);
      self.last_rejected.fetch_max(time, Ordering::Relaxed);
      self.lost.fetch_add(1, Ordering::Release);
    }
  }

  /// The summary merges gaps by stream and thread. Keep the full range
  /// across device writers, but add each rejected buffer only once.
  ///
  /// # Arguments
  /// - `reported` - Cumulative losses already delivered, updated when a gap is
  ///   claimed.
  ///
  /// # Returns
  /// New losses with the accumulated time bounds, or `None` when the count has
  /// not increased.
  fn gap_after(&self, reported: &mut u64) -> Option<Gap> {
    let total = self.lost.load(Ordering::Acquire);
    let count = total - *reported;
    if count == 0 {
      return None;
    }
    *reported = total;
    return Some(Gap {
      reason: None,
      thread: ThreadId(0),
      stream: Stream::Audio,
      first: Timestamp(self.first_rejected.load(Ordering::Relaxed)),
      last: Timestamp(self.last_rejected.load(Ordering::Relaxed)),
      count,
    });
  }
}

/// A fresh identity separates sessions even when they reuse the same bank.
#[derive(Clone, Copy)]
pub(crate) struct Registration(u64);

impl Registration {
  /// Resolve the storage assigned to this registration generation.
  ///
  /// # Returns
  /// The static bank selected by the registration index.
  fn bank(self) -> &'static Bank {
    return &BANKS[self.0 as usize % BANK_COUNT];
  }

  /// Anchor the shared clock before admitting device callbacks.
  ///
  /// # Arguments
  /// - `clock` - Session clock used to relate device callbacks to the
  ///   recording.
  pub(crate) fn activate(self, clock: SessionClock) {
    let base = CLOCK.get_or_init(|| clock);
    let origin = base.elapsed_ns().saturating_sub(clock.elapsed_ns());
    self.bank().origin.store(origin, Ordering::Relaxed);
    ACTIVE.store(self.0, Ordering::SeqCst);
  }
}

/// Claim storage outside playback. A draining session retains its own bank.
///
/// # Returns
/// A registration and consumer source sharing an exclusive callback bank.
///
/// # Errors
/// Reports that all banks are still leased by earlier recordings.
pub(crate) fn prepare(
) -> Result<(Registration, Box<dyn SampleSource>), ProfilerError> {
  let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
  for (index, bank) in BANKS.iter().enumerate() {
    if bank
      .leased
      .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
      .is_ok()
    {
      let registration =
        Registration(generation.wrapping_mul(BANK_COUNT as u64) + index as u64);
      // Only the new owner can reset the range. No callback can
      // publish to this bank until registration is activated.
      bank.lost.store(0, Ordering::Relaxed);
      bank.first_rejected.store(u64::MAX, Ordering::Relaxed);
      bank.last_rejected.store(0, Ordering::Relaxed);
      return Ok((
        registration,
        Box::new(Source {
          registration,
          reported: 0,
        }),
      ));
    }
  }
  return Err(ProfilerError::Recording(
    "audio buffers are still draining, wait for a previous recording to finish"
      .into(),
  ));
}

/// Close admission before the session clock stops, without waiting on audio.
pub(crate) fn deactivate() {
  ACTIVE.store(0, Ordering::SeqCst);
}

/// Two clock reads bracket only the user's work. An inactive callback
/// reads a single flag and never touches the clock or worker.
pub(crate) struct Callback {
  /// Generation that must still be active when the callback completes.
  registration: Registration,
  /// Shared time source that remains valid across session changes.
  clock: SessionClock,
  /// Callback entry in nanoseconds on the shared clock.
  start: u64,
}

impl Callback {
  /// Begin timing only when an active session accepts callback samples.
  ///
  /// # Returns
  /// The registration and start time, or no value when disabled.
  pub(crate) fn begin() -> Option<Self> {
    let token = ACTIVE.load(Ordering::Acquire);
    if token == 0 {
      return None;
    }
    let clock = *CLOCK.get()?;
    return Some(Self {
      registration: Registration(token),
      clock,
      start: clock.elapsed_ns(),
    });
  }

  /// Enroll only during the bounded publication, never across user code.
  /// Either the final worker sees this writer or the writer sees closure.
  ///
  /// # Arguments
  /// - `frames` - Number of sample frames in the completed buffer.
  /// - `rate` - Device sample rate in frames per second.
  pub(crate) fn finish(self, frames: usize, rate: u32) {
    let end = self.clock.elapsed_ns();
    let bank = self.registration.bank();
    bank.writers.fetch_add(1, Ordering::SeqCst);
    if ACTIVE.load(Ordering::SeqCst) == self.registration.0 {
      bank.publish(Sample {
        time: end.saturating_sub(bank.origin.load(Ordering::Relaxed)),
        elapsed: end.saturating_sub(self.start),
        frames: frames as u64,
        rate: u64::from(rate),
      });
    }
    bank.writers.fetch_sub(1, Ordering::SeqCst);
  }
}

/// Consumer endpoint for completed audio measurements from one generation.
struct Source {
  /// Bank lease retained until the worker has drained the recording.
  registration: Registration,
  /// Cumulative loss count already sent to the consumer.
  reported: u64,
}

impl Drop for Source {
  fn drop(&mut self) {
    let _ = ACTIVE.compare_exchange(
      self.registration.0,
      0,
      Ordering::SeqCst,
      Ordering::Relaxed,
    );
    self
      .registration
      .bank()
      .leased
      .store(false, Ordering::Release);
  }
}

impl SampleSource for Source {
  fn name(&self) -> &'static str {
    return "Audio callbacks";
  }

  fn drain(&mut self, submit: &mut dyn FnMut(Observation)) -> bool {
    let bank = self.registration.bank();
    let pending = bank.writers.load(Ordering::SeqCst) != 0;
    for cell in &bank.cells {
      if let Some(sample) = cell.take() {
        sample.report(submit);
      }
    }
    if let Some(gap) = bank.gap_after(&mut self.reported) {
      submit(Observation::Gap(gap));
    }
    return pending;
  }
}

impl Sample {
  /// Compare exact products before rounding a fractional nanosecond.
  /// A missed budget alone provides no evidence of a device underrun.
  ///
  /// # Arguments
  /// - `submit` - Consumer receiving the callback metrics and deadline
  ///   assessment.
  fn report(&self, submit: &mut dyn FnMut(Observation)) {
    let limit = u128::from(self.frames) * 1_000_000_000;
    let rate = u128::from(self.rate);
    let risk = u128::from(self.elapsed) * rate > limit;
    for (metric, value) in [
      ("audio.callbacks", 1.0),
      ("audio.callback_ns", self.elapsed as f64),
      ("audio.budget_ns", (limit / rate) as f64),
      ("audio.overrun_risks", f64::from(u8::from(risk))),
    ] {
      submit(Observation::Named(
        ThreadId(0),
        Event {
          metric,
          stream: Stream::Audio,
          frame: None,
          time: Timestamp(self.time),
          payload: Payload::Counter(value),
        },
      ));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Crossing the deadline is a risk. Exactly meeting it is on time.
  #[test]
  fn deadline_uses_frames_and_sample_rate() {
    for elapsed in [9_999_999, 10_000_000, 10_000_001] {
      let sample = Sample {
        time: 20_000_000,
        elapsed,
        frames: 480,
        rate: 48_000,
      };
      let mut measurements = Vec::new();
      sample.report(&mut |event| {
        let Observation::Named(ThreadId(0), event) = event else {
          panic!("unexpected output")
        };
        let Payload::Counter(value) = event.payload else {
          panic!("expected a counter")
        };
        measurements.push((event.metric, value));
      });
      assert_eq!(
        measurements,
        [
          ("audio.callbacks", 1.0),
          ("audio.callback_ns", elapsed as f64),
          ("audio.budget_ns", 10_000_000.0),
          (
            "audio.overrun_risks",
            if elapsed > 10_000_000 { 1.0 } else { 0.0 }
          ),
        ]
      );
    }
  }

  /// A stalled consumer must never force a callback to wait or overwrite
  /// unconsumed data. An invalid sample rate cannot enter division.
  #[test]
  fn overflow_preserves_unread_samples() {
    let bank = Bank::new();
    for time in 0..=CAPACITY {
      bank.publish(Sample {
        time: time as u64,
        elapsed: 25,
        frames: 480,
        rate: 48_000,
      });
    }

    assert_eq!(bank.lost.load(Ordering::Relaxed), 1);
    for (time, cell) in bank.cells.iter().enumerate() {
      assert_eq!(cell.take().unwrap().time, time as u64);
      assert!(cell.take().is_none());
    }

    bank.publish(Sample {
      time: 200,
      elapsed: 25,
      frames: 480,
      rate: 0,
    });
    let mut reported = 0;
    let gap = bank.gap_after(&mut reported).unwrap();
    assert_eq!(gap.count, 2);
    assert_eq!(gap.first, Timestamp(CAPACITY as u64));
    assert_eq!(gap.last, Timestamp(200));
    assert!(bank.gap_after(&mut reported).is_none());

    bank.publish(Sample {
      time: 300,
      elapsed: 25,
      frames: 480,
      rate: 48_000,
    });
    assert_eq!(bank.cells[2].take().unwrap().time, 300);

    // A second device may publish an earlier timestamp after a drain.
    bank.publish(Sample {
      time: 10,
      elapsed: 5,
      frames: 0,
      rate: 48_000,
    });
    let gap = bank.gap_after(&mut reported).unwrap();
    assert_eq!(gap.count, 1);
    assert_eq!(gap.first, Timestamp(10));
    assert_eq!(gap.last, Timestamp(200));
  }
}
