//! Exercise tiny buffers with the reader deliberately stalled. This separate
//! test binary installs a counting allocator only for the producer checks.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
  sync::mpsc,
  thread,
  time::Duration,
};

use lambda_profiler::{
  recording::{
    is_recorder_thread,
    Event,
    Observation,
    Payload,
    Recorder,
    RecorderError,
  },
  MetricId,
  Stream,
  Timestamp,
};

const TIMEOUT: Duration = Duration::from_secs(5);

thread_local! {
  /// Measure only the protected section on each thread. The test harness
  /// and channel implementations may allocate outside it.
  static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Count requests without formatting, synchronization or allocation.
struct CountingAllocator;

// SAFETY: Both operations forward the original pointer and layout to System.
// The counter uses only a constant-initialized, destructor-free local cell.
unsafe impl GlobalAlloc for CountingAllocator {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    ALLOCATIONS.with(|count| {
      if let Some(current) = count.get() {
        count.set(Some(current.saturating_add(1)));
      }
    });
    // SAFETY: The caller supplies a valid layout.
    return unsafe { System.alloc(layout) };
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    // SAFETY: System allocated this pointer for the supplied layout.
    unsafe { System.dealloc(pointer, layout) };
  }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Generate repeatable markers independent of wall time.
///
/// # Arguments
/// - `index` - Sequence position used as the event's nanosecond timestamp.
///
/// # Returns
/// An application marker independent of any frame.
fn marker(index: u64) -> Event {
  return Event {
    stream: Stream::Application,
    metric: MetricId(1),
    frame: None,
    time: Timestamp(index),
    payload: Payload::Marker,
  };
}

/// Hold the only reader in its first callback until three other threads
/// exit. A blocking writer would prevent a completion message.
#[test]
fn stalled_consumer_preserves_order_and_reports_trailing_loss() {
  let (started, entered) = mpsc::channel();
  let (resume, paused) = mpsc::channel();
  let (publish, observations) = mpsc::channel();
  let mut first = true;
  let recorder = Recorder::new(4, 2, move |observation| {
    assert!(is_recorder_thread());
    if first {
      first = false;
      started.send(()).unwrap();
      paused.recv_timeout(TIMEOUT * 2).unwrap();
    }
    publish.send(observation).unwrap();
  })
  .unwrap();
  assert!(!is_recorder_thread());
  let mut main = recorder.register().unwrap();
  assert!(main.record(marker(1001)));
  entered.recv_timeout(TIMEOUT).unwrap();

  let (finished, completions) = mpsc::channel();
  let mut threads = Vec::new();
  thread::scope(|scope| {
    for _ in 0..3 {
      let recorder = &recorder;
      let finished = finished.clone();
      scope.spawn(move || {
        let mut producer = recorder.register().unwrap();
        let mut accepted = 0;
        ALLOCATIONS.set(Some(0));
        for index in 0..1000 {
          accepted += usize::from(producer.record(marker(index)));
        }
        let allocations = ALLOCATIONS.replace(None);
        finished
          .send((producer.thread(), accepted, allocations))
          .unwrap();
      });
    }
    for _ in 0..3 {
      let (thread, accepted, allocations) =
        completions.recv_timeout(TIMEOUT).unwrap();
      assert_eq!((accepted, allocations), (2, Some(0)));
      assert!(!threads.contains(&thread));
      threads.push(thread);
    }
  });
  assert!(matches!(recorder.register(), Err(RecorderError::Full)));
  assert!(main.record(marker(1002)));
  assert!(main.record(marker(1003)));
  assert!(!main.record(marker(1004)));
  resume.send(()).unwrap();
  // The main slot is first in the scan. Wait for its loss report and
  // prove that a saturated producer can resume on the same endpoint.
  let mut records = Vec::new();
  loop {
    let observation = observations.recv_timeout(TIMEOUT).unwrap();
    records.push(observation);
    if let Some(Observation::Gap(gap)) = records.last() {
      if gap.thread == main.thread() {
        assert_eq!((gap.first.0, gap.last.0, gap.count), (1004, 1004, 1));
        break;
      }
    }
  }
  assert!(main.record(marker(1005)));
  recorder.finish().unwrap();
  assert!(!main.record(marker(1006)));
  records.extend(observations.try_iter());
  assert_eq!(records.len(), 5 + 3 * 3);
  assert!(records.contains(&Observation::Event(main.thread(), marker(1005))));
  for thread in threads {
    let mut accepted = Vec::new();
    let mut rejected = 0;
    for observation in &records {
      match observation {
        Observation::Event(owner, event) if *owner == thread => {
          accepted.push(event.time.0);
        }
        Observation::Gap(gap) if gap.thread == thread => {
          assert_eq!(gap.stream, Stream::Application);
          assert_eq!((gap.first.0, gap.last.0), (2, 999));
          rejected += gap.count;
        }
        _ => {}
      }
    }
    assert_eq!(accepted, [0, 1]);
    assert_eq!(accepted.len() as u64 + rejected, 1000);
  }
}

/// A slot can wrap and then serve a new thread without reusing its identity.
#[test]
fn slots_wrap_and_retire_without_aliasing_threads() {
  let (publish, observations) = mpsc::channel();
  let recorder = Recorder::new(1, 1, move |observation| {
    publish.send(observation).unwrap();
  })
  .unwrap();
  let mut producer = recorder.register().unwrap();
  let original = producer.thread();
  for index in 0..32 {
    assert!(producer.record(marker(index)));
    assert_eq!(
      observations.recv_timeout(TIMEOUT).unwrap(),
      Observation::Event(original, marker(index))
    );
  }
  drop(producer);
  let deadline = std::time::Instant::now() + TIMEOUT;
  let mut replacement = loop {
    match recorder.register() {
      Ok(producer) => break producer,
      Err(RecorderError::Full) if std::time::Instant::now() < deadline => {
        thread::yield_now();
      }
      _ => panic!("the drained slot was never reclaimed"),
    }
  };
  assert_ne!(replacement.thread(), original);
  assert!(replacement.record(marker(50)));
  recorder.finish().unwrap();
  assert_eq!(
    observations.recv_timeout(TIMEOUT).unwrap(),
    Observation::Event(replacement.thread(), marker(50))
  );
}

/// Alternate two streams through a three-entry ring while the consumer
/// drains. Compare every delivered event and account for every rejection.
#[test]
fn concurrent_drain_accounts_for_each_stream() {
  let (publish, observations) = mpsc::channel();
  let recorder = Recorder::new(1, 3, move |observation| {
    publish.send(observation).unwrap();
  })
  .unwrap();
  let mut producer = recorder.register().unwrap();

  let mut expected = Vec::new();
  let mut rejected = [0_u64; 2];
  for index in 0..50_000 {
    let mut event = marker(index);
    if index % 2 == 1 {
      event.stream = Stream::Audio;
      event.metric = MetricId(2);
      event.payload = Payload::Counter(index as f64);
    }
    if producer.record(event) {
      expected.push(event);
    } else {
      rejected[(index % 2) as usize] += 1;
    }
  }

  recorder.finish().unwrap();

  let mut delivered = Vec::new();
  let mut lost = [0_u64; 2];
  for observation in observations {
    match observation {
      Observation::Event(owner, event) => {
        assert_eq!(owner, producer.thread());
        delivered.push(event);
      }
      Observation::Hitch(_) => panic!("unexpected hitch"),
      Observation::Named(..) | Observation::RenderPass(..) => {
        panic!("unexpected named sample")
      }
      Observation::Gap(gap) => {
        let parity = match gap.stream {
          Stream::Application => 0,
          Stream::Audio => 1,
          _ => panic!("unexpected stream"),
        };
        assert_eq!(gap.thread, producer.thread());
        assert!(gap.first <= gap.last);
        assert_eq!(gap.first.0 % 2, parity);
        assert_eq!(gap.last.0 % 2, parity);
        lost[parity as usize] += gap.count;
      }
    }
  }

  assert_eq!(delivered, expected);
  assert_eq!(lost, rejected);
  assert_eq!(delivered.len() as u64 + lost.iter().sum::<u64>(), 50_000);
}

/// An invalid setting must fail before any attempt to record.
#[test]
fn unusable_buffers_are_rejected() {
  for (threads, capacity) in [(0, 1), (1, 0), (1, usize::MAX)] {
    assert!(matches!(
      Recorder::new(threads, capacity, |_| {}),
      Err(RecorderError::Capacity)
    ));
  }
}

/// Probes inside a sink cannot recursively register another producer.
#[test]
fn consumer_cannot_instrument_itself() {
  let other = Recorder::new(1, 1, |_| {}).unwrap();
  let recorder = Recorder::new(1, 1, move |_| {
    assert!(matches!(
      other.register(),
      Err(RecorderError::InternalThread)
    ));
  })
  .unwrap();
  let mut producer = recorder.register().unwrap();
  assert!(producer.record(marker(1)));
  recorder.finish().unwrap();
}
