//! A single writer and a single reader share each fixed-size ring.

use std::{
  cell::UnsafeCell,
  sync::atomic::{
    AtomicBool,
    AtomicU64,
    Ordering,
  },
};

use super::{
  Observation,
  RecorderError,
};
use crate::{
  Gap,
  Stream,
  ThreadId,
  Timestamp,
};

/// Each cell changes ownership twice per trip around the ring.
struct Entry {
  /// Release and acquire operations transfer payload ownership between threads.
  ready: AtomicBool,
  /// Single observation accessed only by the current owner of the cell.
  event: UnsafeCell<Option<Observation>>,
}

// SAFETY: Only the registered producer writes an empty cell. Only the
// consumer reads a ready cell. Release/acquire transfers ownership of the
// payload in both directions. Taking the Option transfers a shared label to
// the consumer. Dropping an undrained ring releases any remaining labels.
unsafe impl Sync for Entry {}

/// Allocate the full capacity before any producer can register.
pub(super) struct Ring(Box<[Entry]>);

impl Ring {
  /// Include the ready flag and alignment in the combined producer budget.
  ///
  /// # Arguments
  /// - `threads` - Number of producer rings.
  /// - `capacity` - Entries per ring.
  ///
  /// # Returns
  /// True if the complete ring layout fits in addressable memory.
  pub(super) fn fits(threads: usize, capacity: usize) -> bool {
    return threads.checked_mul(capacity).is_some_and(|entries| {
      std::alloc::Layout::array::<Entry>(entries).is_ok()
    });
  }

  /// Count the fixed ring cells after validating the combined layout.
  ///
  /// # Arguments
  /// - `threads` - Validated producer count.
  /// - `capacity` - Validated entries per ring.
  ///
  /// # Returns
  /// Combined size of all fixed ring cells in bytes.
  ///
  /// # Panics
  /// In checked builds if the caller supplies a layout that overflows ~usize~.
  pub(super) fn bytes(threads: usize, capacity: usize) -> u64 {
    return (threads * capacity * size_of::<Entry>()) as u64;
  }

  /// Sample once per drain after removing its first event. Remaining ready
  /// cells form a contiguous prefix because there is only one writer.
  /// Probe beyond the previous peak first, then search only on growth.
  /// No producer-side counter, synchronization or clock read is needed.
  ///
  /// # Arguments
  /// - `cursor` - Next read position after removing the first observation.
  /// - `peak` - Largest occupancy sampled on earlier drains.
  ///
  /// # Returns
  /// Updated peak occupancy in entries, including the observation just removed.
  pub(super) fn sample(&self, cursor: usize, peak: usize) -> usize {
    let capacity = self.0.len();
    let ready = |offset: usize| {
      self.0[(cursor + offset) % capacity]
        .ready
        .load(Ordering::Acquire)
    };
    if peak == capacity || (peak > 0 && !ready(peak - 1)) {
      return peak;
    }
    let mut lower = peak + 1;
    let mut upper = capacity;
    while lower < upper {
      let middle = lower + (upper - lower) / 2;
      if ready(middle - 1) {
        lower = middle + 1;
      } else {
        upper = middle;
      }
    }
    return lower;
  }

  /// Reserve the complete ring or reject an unrepresentable allocation.
  ///
  /// # Arguments
  /// - `capacity` - Number of cells to reserve for one producer.
  ///
  /// # Returns
  /// An empty ring with the requested capacity.
  ///
  /// # Errors
  /// `RecorderError::Capacity` if the cells cannot be reserved.
  pub(super) fn new(capacity: usize) -> Result<Self, RecorderError> {
    let mut entries = Vec::new();
    entries
      .try_reserve_exact(capacity)
      .map_err(|_| RecorderError::Capacity)?;
    entries.resize_with(capacity, || Entry {
      ready: AtomicBool::new(false),
      event: UnsafeCell::new(None),
    });
    return Ok(Self(entries.into_boxed_slice()));
  }

  /// Publish a single event, leaving the cursor unchanged on overflow.
  ///
  /// # Arguments
  /// - `cursor` - Producer position advanced only on success.
  /// - `event` - Observation to transfer to the consumer.
  ///
  /// # Returns
  /// True if the observation was published, false if the cell was busy.
  ///
  /// # Panics
  /// If the cursor is outside the ring.
  ///
  /// # Safety
  /// Only the current producer may call this with its private cursor.
  pub(super) unsafe fn push(
    &self,
    cursor: &mut usize,
    event: Observation,
  ) -> bool {
    let entry = &self.0[*cursor];
    if entry.ready.load(Ordering::Acquire) {
      return false;
    }
    // SAFETY: The sole writer has acquired an empty entry. The reader
    // cannot access its payload until publication below.
    unsafe { *entry.event.get() = Some(event) };
    entry.ready.store(true, Ordering::Release);
    *cursor = self.next(*cursor);
    return true;
  }

  /// Move one initialized event before releasing its entry to the producer.
  ///
  /// # Arguments
  /// - `cursor` - Consumer position advanced only on success.
  ///
  /// # Returns
  /// The next published observation, or `None` if its cell is empty.
  ///
  /// # Panics
  /// If the cursor is outside the ring.
  ///
  /// # Safety
  /// Only the single consumer may advance the read cursor.
  pub(super) unsafe fn pop(&self, cursor: &mut usize) -> Option<Observation> {
    let entry = &self.0[*cursor];
    if !entry.ready.load(Ordering::Acquire) {
      return None;
    }
    // SAFETY: The acquire observed publication of an initialized event.
    // The writer cannot reuse this cell until the release below.
    let event = unsafe { (*entry.event.get()).take() };
    entry.ready.store(false, Ordering::Release);
    *cursor = self.next(*cursor);
    return event;
  }

  /// Wrap at the configured capacity, including non-power-of-two sizes.
  ///
  /// # Arguments
  /// - `cursor` - Current position within the ring.
  ///
  /// # Returns
  /// Following cell index, wrapping to zero after the last cell.
  fn next(&self, cursor: usize) -> usize {
    return if cursor + 1 == self.0.len() {
      0
    } else {
      cursor + 1
    };
  }
}

/// Keep each stream's loss window outside the saturated ring. A producer
/// never has to enqueue a gap or wait for the reader to acknowledge it.
#[derive(Default)]
pub(super) struct Loss {
  /// Twice the pending loss count. An odd value marks a write in progress.
  sequence: AtomicU64,
  /// Session time of the first pending rejection in nanoseconds.
  first: AtomicU64,
  /// Session time of the most recent rejection in nanoseconds.
  last: AtomicU64,
}

impl Loss {
  /// Append one rejection. Only the registered producer writes timestamps.
  ///
  /// # Arguments
  /// - `time` - Session timestamp of the rejected observation.
  pub(super) fn reject(&self, time: Timestamp) {
    let previous = self.sequence.fetch_add(1, Ordering::AcqRel);
    if previous == 0 {
      self.first.store(time.0, Ordering::Release);
    }
    self.last.store(time.0, Ordering::Release);
    self
      .sequence
      .store(previous.wrapping_add(2), Ordering::Release);
  }

  /// Claim a consistent snapshot or leave it intact for the next pass.
  /// The single reader resets the count only if no update intervened.
  ///
  /// # Arguments
  /// - `thread` - Producer responsible for the rejected observations.
  /// - `stream` - Stream whose rejection window is being drained.
  ///
  /// # Returns
  /// A claimed gap, or `None` if empty or concurrently updated.
  pub(super) fn take(&self, thread: ThreadId, stream: Stream) -> Option<Gap> {
    let sequence = self.sequence.load(Ordering::Acquire);
    if sequence == 0 || sequence & 1 != 0 {
      return None;
    }
    let gap = Gap {
      reason: None,
      thread,
      stream,
      first: Timestamp(self.first.load(Ordering::Acquire)),
      last: Timestamp(self.last.load(Ordering::Acquire)),
      count: sequence / 2,
    };
    self
      .sequence
      .compare_exchange(sequence, 0, Ordering::AcqRel, Ordering::Relaxed)
      .ok()?;
    return Some(gap);
  }
}

/// A rejected or abandoned pass must release its label exactly once, just
/// like a pass that the consumer receives and finishes processing.
#[test]
fn pass_labels_follow_ring_ownership() {
  use std::sync::Arc;

  use super::{
    Event,
    Payload,
  };

  let label: Arc<str> = Arc::from("grid");
  let pass = || {
    Observation::RenderPass(
      ThreadId(1),
      Event {
        stream: Stream::Render,
        metric: label.clone(),
        frame: None,
        time: Timestamp(2),
        payload: Payload::Marker,
      },
    )
  };
  let ring = Ring::new(1).unwrap();
  let mut write = 0;
  let mut read = 0;
  // SAFETY: This test is the only producer and consumer. Each has its
  // own cursor and all operations run on one thread.
  unsafe {
    assert!(ring.push(&mut write, pass()));
    assert!(!ring.push(&mut write, pass()));
    assert_eq!(Arc::strong_count(&label), 2);
    let received = ring.pop(&mut read).unwrap();
    assert_eq!(Arc::strong_count(&label), 2);
    drop(received);
    assert_eq!(Arc::strong_count(&label), 1);
    assert!(ring.push(&mut write, pass()));
  }
  drop(ring);
  assert_eq!(Arc::strong_count(&label), 1);
}

/// A full queue can wrap around the backing array. Its sampled peak must
/// survive the subsequent drain, even if that producer slot is reused.
#[test]
fn occupancy_survives_wrap_and_drain() {
  use super::{
    Event,
    Payload,
  };
  let ring = Ring::new(5).unwrap();
  let marker = || {
    Observation::Named(
      ThreadId(1),
      Event {
        stream: Stream::Application,
        metric: "test.tick",
        time: Timestamp(1),
        frame: None,
        payload: Payload::Marker,
      },
    )
  };
  let (mut write, mut read) = (0, 0);
  // SAFETY: One thread exercises both endpoints with independent cursors.
  unsafe {
    for count in [1, 2, 3, 4, 5] {
      for _ in 0..count {
        assert!(ring.push(&mut write, marker()));
      }
      assert!(ring.pop(&mut read).is_some());
      assert_eq!(ring.sample(read, 0), count);
      assert_eq!(ring.sample(read, count - 1), count);
      assert_eq!(ring.sample(read, 5), 5);
      while ring.pop(&mut read).is_some() {}
    }
  }
}
