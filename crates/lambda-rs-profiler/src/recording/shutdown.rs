//! Track unfinished writes without retaining a list of sessions or preventing
//! a caller from waiting on its own completion handle.

use std::{
  cell::RefCell,
  sync::{
    atomic::{
      AtomicBool,
      AtomicUsize,
      Ordering,
    },
    Arc,
  },
  thread,
  time::Duration,
};

/// Outstanding finalizations for one invocation of the consuming runtime.
#[derive(Default)]
struct Pending {
  /// Stops whose background publication has yet to finish.
  count: AtomicUsize,
  /// Sticky failure flag inspected after all pending writes finish.
  failed: AtomicBool,
}

thread_local! {
  static RUNTIME: RefCell<Option<Arc<Pending>>> = const { RefCell::new(None) };
}

/// Finalization boundary for sessions stopped on the current runtime thread.
///
/// Nested runtimes restore the previous boundary on return. Only the calling
/// thread can add work. Background workers retire tickets independently.
struct Boundary {
  /// Enclosing runtime's pending writes, restored on exit from this boundary.
  previous: Option<Arc<Pending>>,
}

impl Drop for Boundary {
  fn drop(&mut self) {
    RUNTIME.replace(self.previous.take());
  }
}

/// Run a consuming runtime and finish its stopped sessions before returning.
///
/// This waits outside the event loop. A session still owned by the host
/// remains under host control. Individual completion handles retain their
/// full results even when this function waits for the same work.
///
/// # Arguments
/// - `run` - The runtime entry point, invoked once on this thread.
///
/// # Returns
/// The original runtime result and whether all tracked writes succeeded.
pub fn finish_on_return<Output>(
  run: impl FnOnce() -> Output,
) -> (Output, bool) {
  let pending = Arc::new(Pending::default());
  let boundary = Boundary {
    previous: RUNTIME.replace(Some(pending.clone())),
  };
  let result = run();
  drop(boundary);
  // This check runs only at runtime shutdown. Polling here keeps the
  // normal stop path free of locks, wakeups and per-recording allocation.
  while pending.count.load(Ordering::Acquire) != 0 {
    thread::sleep(Duration::from_millis(1));
  }
  return (result, !pending.failed.load(Ordering::Relaxed));
}

/// Retain the ticket through the final device poll and file publication.
/// If a worker exits early, the final owner also releases the ticket.
pub(super) struct Stop {
  /// Session duration in nanoseconds at the stop boundary.
  pub(super) elapsed: u64,
  /// Number of rejected application probes still to be reported at stop.
  pub(super) rejected: u64,
  /// Runtime waiting for this stop, absent for host-controlled sessions.
  pending: Option<Arc<Pending>>,
  /// Set after successful publication so early worker exit counts as failure.
  succeeded: AtomicBool,
}

impl Stop {
  /// Register only a stop that happens inside a runtime boundary.
  ///
  /// # Arguments
  /// - `elapsed` - Session duration at shutdown in nanoseconds.
  /// - `rejected` - Final number of rejected unregistered observations.
  ///
  /// # Returns
  /// A stop record associated with the current runtime group when present.
  pub(super) fn new(elapsed: u64, rejected: u64) -> Self {
    let pending = RUNTIME
      .try_with(|current| current.borrow().clone())
      .ok()
      .flatten();
    if let Some(group) = &pending {
      group.count.fetch_add(1, Ordering::Relaxed);
    }
    return Self {
      elapsed,
      rejected,
      pending,
      succeeded: AtomicBool::new(false),
    };
  }

  /// Mark a successful publication before releasing the worker's ticket.
  pub(super) fn published(&self) {
    self.succeeded.store(true, Ordering::Release);
  }
}

impl Drop for Stop {
  fn drop(&mut self) {
    if let Some(group) = &self.pending {
      if !self.succeeded.load(Ordering::Acquire) {
        group.failed.store(true, Ordering::Relaxed);
      }
      group.count.fetch_sub(1, Ordering::Release);
    }
  }
}
