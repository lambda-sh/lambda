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
  ready: AtomicBool,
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
  pub(super) fn fits(threads: usize, capacity: usize) -> bool {
    return threads.checked_mul(capacity).is_some_and(|entries| {
      std::alloc::Layout::array::<Entry>(entries).is_ok()
    });
  }

  /// Reserve the complete ring or reject an unrepresentable allocation.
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
  // Twice the pending count. The low bit marks an update in progress.
  sequence: AtomicU64,
  first: AtomicU64,
  last: AtomicU64,
}

impl Loss {
  /// Append one rejection. Only the registered producer writes timestamps.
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
