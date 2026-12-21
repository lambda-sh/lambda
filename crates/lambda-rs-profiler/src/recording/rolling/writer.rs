//! Keep capture writers out of allocator measurements. Normal sessions can
//! start a thread on demand. Heap sessions reuse one prepared worker so Rust
//! never needs to initialize a new writer thread inside the measured window.

use std::thread::JoinHandle;

use super::{
  sync_channel,
  Receiver,
  RecorderError,
  SessionError,
  SyncSender,
};
use crate::recording::spawn_worker;

type Job = Box<dyn FnOnce() + Send>;

/// Pair an optional prestarted worker queue with the shared capture catalog.
#[derive(Clone, Default)]
pub(super) struct Writer(Option<SyncSender<Job>>, pub(super) super::Catalog);

/// Background publication with a result owned by the recorder consumer.
pub(super) enum Pending<Value> {
  /// Result owned by a dedicated writer thread started for this save.
  Spawned(JoinHandle<Value>),
  /// Reply from the session's prestarted writer, used during heap tracking.
  Queued(Receiver<Value>),
}

impl Writer {
  /// Reserve at most one manual window and one automatic part. Each source
  /// completes its previous publication before it submits another job.
  ///
  /// # Arguments
  /// - `heap` - Whether the writer needs a prestarted worker isolated from heap
  ///   tracking.
  ///
  /// # Returns
  /// A publisher and its shared catalog, with a dedicated worker when
  /// requested.
  ///
  /// # Errors
  /// Reports failure to start the isolated worker.
  pub(super) fn prepare(heap: bool) -> Result<Self, SessionError> {
    if !heap {
      return Ok(Self::default());
    }
    let (submit, jobs) = sync_channel::<Job>(2);
    spawn_worker("lambda-capture", true, move || {
      while let Ok(job) = jobs.recv() {
        job();
      }
    })
    .map_err(SessionError::Recorder)?;
    return Ok(Self(Some(submit), super::Catalog::default()));
  }

  /// Submit from the consumer only. A disconnected queue drops the job
  /// and its completion sender, allowing waiting readers to detect failure.
  ///
  /// # Arguments
  /// - `name` - Thread name used when the job needs its own worker.
  /// - `write` - Publication task that owns the frozen capture.
  ///
  /// # Returns
  /// A pending result for a queued or newly spawned job.
  ///
  /// # Errors
  /// Reports a worker startup failure or a full or disconnected submission
  /// queue.
  pub(super) fn submit<Value: Send + 'static>(
    &self,
    name: &str,
    write: impl FnOnce() -> Value + Send + 'static,
  ) -> Result<Pending<Value>, RecorderError> {
    let Some(worker) = &self.0 else {
      return spawn_worker(name, false, write).map(Pending::Spawned);
    };
    let (reply, result) = sync_channel(1);
    worker
      .try_send(Box::new(move || {
        let _ = reply.send(write());
      }))
      .map_err(|_| RecorderError::ConsumerFailed)?;
    return Ok(Pending::Queued(result));
  }
}

impl<Value> Pending<Value> {
  /// Wait on the consumer during finalization or between linked parts.
  ///
  /// # Returns
  /// The completed publication task's return value.
  ///
  /// # Errors
  /// Reports a worker panic or a disconnected completion channel.
  pub(super) fn finish(self) -> Result<Value, SessionError> {
    let failed = SessionError::Recorder(RecorderError::ConsumerFailed);
    return match self {
      Self::Spawned(worker) => worker.join().map_err(|_| failed),
      Self::Queued(result) => result.recv().map_err(|_| failed),
    };
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A rolling save and a subsequent hitch must share the already excluded
  /// worker so neither creates thread-local storage during heap capture.
  #[test]
  fn heap_windows_reuse_an_internal_thread() {
    let writer = Writer::prepare(true).unwrap();
    let identify = || {
      assert!(crate::recording::is_recorder_thread());
      return std::thread::current().id();
    };
    let manual = writer.submit("lambda-capture", identify).unwrap();
    let automatic = writer.clone().submit("lambda-hitch", identify).unwrap();
    assert_eq!(manual.finish().unwrap(), automatic.finish().unwrap());
  }
}
