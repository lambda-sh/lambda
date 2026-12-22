//! Keep operating system queries off producers and the recorder consumer.

use std::{
  sync::mpsc::{
    sync_channel,
    Receiver,
    SyncSender,
    TryRecvError,
  },
  time::Duration,
};

use super::{
  Event,
  Observation,
  Payload,
  SessionClock,
  SessionError,
};
use crate::{
  ProcessMemory,
  ProcessReading,
  Stream,
  ThreadId,
  Timestamp,
};

/// The producer registry uses checked increments and never issues this ID.
pub(super) const TRACK: ThreadId = ThreadId(u32::MAX);

/// A session-local sampling policy and platform byte query.
pub struct ProcessSampler {
  /// Platform measurement name, absent when sampling is unsupported.
  measure: Option<&'static str>,
  /// Delay between successive readings.
  interval: Duration,
  /// Worker-owned sampler returning bytes or an unavailable reading.
  read: Box<dyn FnMut() -> Option<u64> + Send>,
}

impl ProcessSampler {
  /// Prepare a process probe without starting a worker.
  ///
  /// # Arguments
  /// - `measure` - Registered byte counter, absent on unsupported platforms.
  /// - `interval` - Minimum delay after each completed query.
  /// - `read` - Blocking native call returning bytes or a failed reading.
  ///
  /// # Returns
  /// A probe for exactly one session.
  pub fn new(
    measure: Option<&'static str>,
    interval: Duration,
    read: impl FnMut() -> Option<u64> + Send + 'static,
  ) -> Self {
    return Self {
      measure,
      interval,
      read: Box::new(read),
    };
  }

  /// Use a single outstanding request. Disconnect both ends on stop so
  /// an outstanding native call cannot stall shutdown or reach a new session.
  ///
  /// # Arguments
  /// - `clock` - Clock used to timestamp completed native samples.
  /// - `prepare_heap` - Whether the sampling worker needs heap isolation.
  ///
  /// # Returns
  /// Initial memory status and an optional worker, absent for unsupported or
  /// unavailable sampling.
  ///
  /// # Errors
  /// Rejects a zero interval or one that cannot fit in nanoseconds.
  pub(super) fn start(
    mut self,
    clock: SessionClock,
    prepare_heap: bool,
  ) -> Result<(ProcessMemory, Option<Worker>), SessionError> {
    let interval_ns = u64::try_from(self.interval.as_nanos())
      .ok()
      .filter(|value| *value > 0)
      .ok_or(SessionError::Invalid("invalid process sampling interval"))?;
    let mut memory = ProcessMemory {
      measure: self.measure.map(String::from),
      interval_ns,
      reading: ProcessReading::Unsupported,
    };
    let Some(measure) = self.measure else {
      return Ok((memory, None));
    };

    let (request, requests) = sync_channel(1);
    let (reply, replies) = sync_channel(1);
    let started =
      super::spawn_worker("lambda-process-memory", prepare_heap, move || {
        while requests.recv().is_ok() {
          let bytes = (self.read)();
          if reply.send((clock.elapsed_ns(), bytes)).is_err() {
            break;
          }
        }
      });

    if started.is_err() || request.try_send(()).is_err() {
      memory.reading = ProcessReading::Unavailable {
        at_ns: clock.elapsed_ns(),
      };
      return Ok((memory, None));
    }

    memory.reading = ProcessReading::Pending;
    return Ok((
      memory,
      Some(Worker {
        measure,
        request,
        replies,
        next: None,
      }),
    ));
  }
}

/// Only the recorder consumer communicates with the sampling worker.
pub(super) struct Worker {
  /// Platform measure used to label every sample from this worker.
  measure: &'static str,
  /// Bounded channel for requesting one reading without blocking.
  request: SyncSender<()>,
  /// Completion time in session nanoseconds and optional byte count.
  replies: Receiver<(u64, Option<u64>)>,
  /// Next request time in session nanoseconds, absent during a read.
  next: Option<u64>,
}

impl Worker {
  /// Drain one response or request a new sample, never catching up in bursts.
  /// A slow query leaves the preceding measurement and its time untouched.
  ///
  /// # Arguments
  /// - `memory` - Published reading and polling interval to update.
  /// - `now` - Current session time in nanoseconds.
  /// - `stopped` - Whether shutdown has closed admission for new samples.
  ///
  /// # Returns
  /// A completed sample or failure observation, or `None` while idle or
  /// pending.
  pub(super) fn poll(
    &mut self,
    memory: &mut ProcessMemory,
    now: u64,
    stopped: bool,
  ) -> Option<Observation> {
    if let Some(next) = self.next {
      if !stopped && now >= next {
        if self.request.try_send(()).is_ok() {
          self.next = None;
        } else {
          memory.reading = ProcessReading::Unavailable { at_ns: now };
          self.next = Some(u64::MAX);
        }
      }
      return None;
    }

    let (at_ns, bytes) = match self.replies.try_recv() {
      Ok(response) => response,
      Err(TryRecvError::Empty) => return None,
      Err(TryRecvError::Disconnected) => {
        memory.reading = ProcessReading::Unavailable { at_ns: now };
        self.next = Some(u64::MAX);
        return None;
      }
    };
    if stopped && at_ns > now {
      return None;
    }

    self.next = Some(at_ns.saturating_add(memory.interval_ns));
    let (metric, payload) = if let Some(bytes) = bytes {
      memory.reading = ProcessReading::Sampled { at_ns, bytes };
      (self.measure, Payload::Counter(bytes as f64))
    } else {
      memory.reading = ProcessReading::Unavailable { at_ns };
      ("memory.process.unavailable", Payload::Marker)
    };

    return Some(Observation::Named(
      TRACK,
      Event {
        stream: Stream::Resources,
        metric,
        frame: None,
        time: Timestamp(at_ns),
        payload,
      },
    ));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// An unsupported platform never starts a worker or synthesizes bytes.
  #[test]
  fn unsupported_measure() {
    let (memory, worker) =
      ProcessSampler::new(None, Duration::from_secs(1), || {
        panic!("unexpected system query")
      })
      .start(SessionClock::new(None), false)
      .unwrap();
    assert!(worker.is_none());
    assert_eq!(memory.reading, ProcessReading::Unsupported);
    assert_eq!(memory.age_ns(100), None);
    assert!(memory.valid(0));
  }

  /// Inject a successful reply followed by failure at a fixed clock offset.
  /// A delayed poll must not restamp the sample or queue catch-up requests.
  #[test]
  fn slow_sample_and_unavailable_query() {
    let (request, requests) = sync_channel(1);
    let (reply, replies) = sync_channel(1);
    let mut worker = Worker {
      measure: "test.bytes",
      request,
      replies,
      next: None,
    };
    let mut memory = ProcessMemory {
      measure: Some("test.bytes".into()),
      interval_ns: 5_000_000,
      reading: ProcessReading::Pending,
    };

    assert!(worker.poll(&mut memory, 0, false).is_none());
    assert_eq!(memory.age_ns(0), None);

    reply.send((1_000_000, Some(130048))).unwrap();
    let Some(Observation::Named(_, event)) =
      worker.poll(&mut memory, 2_000_000, false)
    else {
      panic!("missing sample");
    };
    assert_eq!(event.payload, Payload::Counter(130048.0));
    assert_eq!(event.time, Timestamp(1_000_000));
    assert_eq!(event.frame, None);
    assert!(!memory.valid(999_999));

    worker.poll(&mut memory, 5_999_999, false);
    assert!(requests.try_recv().is_err());
    worker.poll(&mut memory, 6_000_000, false);
    requests.try_recv().unwrap();
    worker.poll(&mut memory, 10_000_000, false);
    assert_eq!(memory.age_ns(10_000_000), Some(9_000_000));
    assert!(requests.try_recv().is_err());

    reply.send((15_000_000, None)).unwrap();
    let Some(Observation::Named(_, event)) =
      worker.poll(&mut memory, 16_000_000, false)
    else {
      panic!("missing failure marker");
    };
    assert_eq!(event.payload, Payload::Marker);
    assert_eq!(
      memory.reading,
      ProcessReading::Unavailable { at_ns: 15_000_000 }
    );
    assert_eq!(memory.age_ns(16_000_000), None);
  }
}
