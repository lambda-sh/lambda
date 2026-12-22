//! An isolated recording slot and controlled clock for slow process probes.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

use std::{
  fs,
  sync::{
    atomic::{
      AtomicU64,
      Ordering,
    },
    mpsc::channel,
  },
  time::{
    Duration,
    Instant,
  },
};

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    ProcessSampler,
    Snapshots,
  },
  FrameId,
  ProcessReading,
  Stream,
  Summary,
  Timestamp,
};

static NOW: AtomicU64 = AtomicU64::new(0);

/// Read a session time advanced only at test-controlled boundaries.
///
/// # Returns
/// Current value of the controlled session clock in nanoseconds.
fn clock() -> u64 {
  return NOW.load(Ordering::SeqCst);
}

/// Delay the second query until after shutdown. Prove that both the
/// producer and consumer keep processing frames with an aging first result.
#[test]
fn frames_and_shutdown_do_not_wait_for_process_samples() {
  let directory = std::env::temp_dir()
    .join(format!("lambda-process-worker-{}", std::process::id()));
  let snapshots = Snapshots::default();

  let (entered, blocked) = channel();
  let (release, resume) = channel();
  let mut first = true;
  let sampler = ProcessSampler::new(
    Some("test.resident_bytes"),
    Duration::from_millis(5),
    move || {
      if first {
        first = false;
        NOW.store(1_000_000, Ordering::SeqCst);
        return Some(130048);
      }
      entered.send(()).unwrap();
      let _ = resume.recv();
      return Some(42);
    },
  );

  let session = ManualSession::start_with_samples(
    ManualConfig {
      directory: directory.clone(),
      ..Default::default()
    },
    Some(clock),
    None,
    Some((&snapshots, &[Stream::Resources, Stream::Runtime])),
    None,
    lambda_profiler::recording::BackgroundSources {
      process: Some(sampler),
      ..Default::default()
    },
  )
  .unwrap();
  let mut producer = session.register("test frames").unwrap();

  // Advance in whole query intervals until the second request is blocked.
  // The consumer may observe the first result on any polling cycle.
  let deadline = Instant::now() + Duration::from_secs(5);
  while clock() == 0 {
    assert!(Instant::now() < deadline);
    std::thread::yield_now();
  }
  while blocked.try_recv().is_err() {
    assert!(Instant::now() < deadline);
    NOW.fetch_add(5_000_000, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1));
  }

  for frame in 1..=12 {
    assert!(producer.record_named(Event {
      stream: Stream::Runtime,
      frame: Some(FrameId(frame)),
      time: Timestamp(clock()),
      metric: "frame.updates",
      payload: Payload::Counter(frame as f64),
    }));
  }
  drop(producer);

  let live = loop {
    NOW.fetch_add(100_000_000, Ordering::SeqCst);
    if let Some(view) = snapshots.latest() {
      if view
        .summary
        .counters
        .iter()
        .any(|value| value.samples == 12)
      {
        break view;
      }
    }
    assert!(Instant::now() < deadline);
    std::thread::sleep(Duration::from_millis(1));
  };
  let memory = live.summary.process_memory.as_ref().unwrap();
  let ProcessReading::Sampled { at_ns, bytes } = memory.reading else {
    panic!("expected the original sample");
  };
  assert_eq!(bytes, 130048);
  assert_eq!(
    memory.age_ns(live.summary.elapsed_ns),
    Some(live.summary.elapsed_ns - at_ns)
  );
  assert!(memory.age_ns(live.summary.elapsed_ns).unwrap() > memory.interval_ns);

  let completion = session.stop();
  while !completion.is_finished() {
    assert!(Instant::now() < deadline);
    std::thread::yield_now();
  }
  let saved = completion.wait().unwrap();
  release.send(()).unwrap();

  let summary =
    Summary::read(fs::File::open(saved.join("summary.json")).unwrap()).unwrap();
  assert_eq!(summary.process_memory.as_ref(), Some(memory));
  assert!(summary.gaps.is_empty());
  assert!(summary
    .counters
    .iter()
    .any(|value| value.samples == 12 && value.value == 12.0));

  fs::remove_dir_all(directory).unwrap();
}
