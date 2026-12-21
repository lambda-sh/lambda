//! Verify the producer, background worker and saved JSON against one clock.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

use std::{
  fs,
  path::{
    Path,
    PathBuf,
  },
  sync::{
    atomic::{
      AtomicU64,
      Ordering,
    },
    mpsc,
  },
  time::{
    Duration,
    Instant,
  },
};

use lambda_profiler::{
  recording::{
    Event,
    HistoryLimits,
    Hitch,
    HitchBasis,
    ManualConfig,
    ManualSession,
    Observation,
    Payload,
    Producer,
    Recorder,
  },
  FrameId,
  Stream,
  Timestamp,
};
use serde_json::{
  json,
  Value,
};

const SECOND: u64 = 1_000_000_000;
static NOW: AtomicU64 = AtomicU64::new(0);

/// Control time without sleeping to create a synthetic hitch.
///
/// # Arguments
/// - `root` - Parent directory for this isolated recording.
/// - `max_events` - Event limit used to exercise capture splitting.
///
/// # Returns
/// The active session, registered test producer and expected output path.
///
/// # Panics
/// If session setup or producer registration fails.
fn start(root: &Path, max_events: usize) -> (ManualSession, Producer, PathBuf) {
  NOW.store(0, Ordering::Release);
  let session = ManualSession::start_publishing(
    ManualConfig {
      threads: 1,
      capacity: 128,
      max_events,
      directory: root.into(),
      ..ManualConfig::default()
    },
    Some(|| NOW.load(Ordering::Acquire)),
    None,
    None,
    Some(HistoryLimits {
      duration: Duration::from_secs(5),
      bytes: 16384,
    }),
  )
  .unwrap();
  let producer = session.register("runtime").unwrap();
  let directory = root.join(session.id().0.to_string());
  return (session, producer, directory);
}

/// Emit a frame interval closing at the supplied session offset.
///
/// # Arguments
/// - `frame` - Identifier of the slow frame.
/// - `second` - Elapsed whole seconds at the trigger.
///
/// # Returns
/// An 80 ms hitch with a 50 ms threshold and a two-second tail.
///
/// # Panics
/// In checked builds if the supplied seconds overflow the nanosecond clock.
fn hitch(frame: u64, second: u64) -> Hitch {
  return Hitch {
    frame: FrameId(frame),
    at_ns: second * SECOND,
    interval_ns: 80_000_000,
    measured_ns: 80_000_000,
    threshold_ns: 50_000_000,
    tail_ns: 2 * SECOND,
    basis: HitchBasis::Interval,
  };
}

/// Advance the controlled clock and submit an automatic capture trigger.
///
/// # Arguments
/// - `producer` - Registered producer for the test session.
/// - `frame` - Frame that crossed the threshold.
/// - `second` - Elapsed whole seconds at the crossing.
///
/// # Returns
/// Returns once the trigger is accepted.
///
/// # Panics
/// Fails the test if the recorder rejects the trigger.
fn trigger(producer: &mut Producer, frame: u64, second: u64) {
  NOW.store(second * SECOND, Ordering::Release);
  assert!(producer.trigger(hitch(frame, second)));
}

/// Insert a labeled observation at a controlled session time.
///
/// # Arguments
/// - `producer` - Registered producer for the test session.
/// - `second` - Elapsed seconds from the recording origin.
/// - `label` - Static event name used in assertions.
///
/// # Returns
/// Returns after recording the marker.
///
/// # Panics
/// Fails the test if the marker is rejected.
fn marker(producer: &mut Producer, second: u64, label: &'static str) {
  NOW.store(second * SECOND, Ordering::Release);
  assert!(producer.record_named(Event {
    time: Timestamp(second * SECOND),
    metric: label,
    frame: None,
    payload: Payload::Marker,
    stream: Stream::Application,
  }));
}

/// Read a published part so the test can inspect its links and events.
///
/// # Arguments
/// - `directory` - Root of the saved recording.
/// - `part` - Capture directory number.
///
/// # Returns
/// Decoded trace document.
///
/// # Panics
/// Fails the test if the file is missing or malformed.
fn read(directory: &Path, part: u64) -> Value {
  let path = directory.join(format!("captures/{part}/trace.json"));
  return serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
}

/// Collect instant event names in exported order.
///
/// # Arguments
/// - `trace` - Decoded capture document.
///
/// # Returns
/// Marker labels borrowed from the document.
///
/// # Panics
/// Fails the test if the event list or a marker name is malformed.
fn labels(trace: &Value) -> Vec<&str> {
  return trace["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|event| event["ph"] == "I")
    .map(|event| event["name"].as_str().unwrap())
    .collect();
}

/// Stop before the second tail finishes, retaining every reason in one part.
///
/// # Arguments
/// - `root` - Temporary output root for overlapping triggers.
///
/// # Panics
/// If recording fails or the shortened tail loses a reason or event.
fn merged_tail(root: &Path) {
  let (session, mut producer, directory) = start(root, 32);
  marker(&mut producer, 41, "expired");
  marker(&mut producer, 42, "first");
  trigger(&mut producer, 41, 47);
  trigger(&mut producer, 45, 48);
  marker(&mut producer, 49, "extended");
  NOW.store(49 * SECOND + 500_000_000, Ordering::Release);
  drop(producer);
  assert_eq!(session.stop().wait().unwrap(), directory);
  assert_eq!(fs::read_dir(directory.join("captures")).unwrap().count(), 1);
  let reader = lambda_profiler::SessionReader::open(&directory).unwrap();
  let captures = &reader.index().captures;
  assert_eq!(captures.len(), 1);
  assert_eq!(captures[0].start_ns, 42 * SECOND);
  assert_eq!(captures[0].end_ns, 49 * SECOND + 500_000_000);
  let trace = read(&directory, 1);
  assert_eq!(labels(&trace), ["first", "extended"]);
  let window = &trace["lambda"]["window"];
  assert_eq!(window["requested_start_ns"], 42 * SECOND);
  assert_eq!(window["actual_start_ns"], 42 * SECOND);
  assert_eq!(window["requested_end_ns"], 50 * SECOND);
  assert_eq!(window["actual_end_ns"], 49 * SECOND + 500_000_000);
  assert_eq!(
    window["automatic"]["reasons"],
    json!([hitch(41, 47), hitch(45, 48)])
  );
  let summary: Value =
    serde_json::from_slice(&fs::read(directory.join("summary.json")).unwrap())
      .unwrap();
  assert_eq!(summary["elapsed_ns"], window["actual_end_ns"]);
  assert_eq!(summary["gaps"], json!([]));
}

/// A later overlapping request cannot rewrite a published trace. Exact
/// adjacency at the following boundary starts a different capture.
///
/// # Arguments
/// - `root` - Temporary output root for linked captures.
///
/// # Panics
/// If publication fails, changes an earlier part or links disjoint windows.
fn published_overlap(root: &Path) {
  let (session, mut producer, directory) = start(root, 32);
  marker(&mut producer, 42, "first");
  trigger(&mut producer, 41, 47);
  marker(&mut producer, 48, "once");
  marker(&mut producer, 49, "right_edge");

  let deadline = Instant::now() + Duration::from_secs(5);
  while !directory.join("captures/1/trace.json").is_file() {
    assert!(
      Instant::now() < deadline,
      "worker did not seal a complete tail"
    );
    std::thread::sleep(Duration::from_millis(1));
  }

  let first = read(&directory, 1);
  assert_eq!(labels(&first), ["first", "once"]);
  let window = &first["lambda"]["window"];
  assert_eq!(window["requested_start_ns"], 42 * SECOND);
  assert_eq!(window["actual_start_ns"], 42 * SECOND);
  assert_eq!(window["requested_end_ns"], 49 * SECOND);
  assert_eq!(window["actual_end_ns"], 49 * SECOND);
  assert_eq!(window["automatic"]["reasons"], json!([hitch(41, 47)]));

  trigger(&mut producer, 53, 52);
  marker(&mut producer, 53, "second");
  trigger(&mut producer, 60, 59);
  NOW.store(61 * SECOND, Ordering::Release);

  drop(producer);
  session.stop().wait().unwrap();

  assert_eq!(read(&directory, 1), first);

  let second = read(&directory, 2);
  assert_eq!(labels(&second), ["right_edge", "second"]);
  let extension = &second["lambda"]["window"];
  assert_eq!(extension["requested_start_ns"], 47 * SECOND);
  assert_eq!(extension["actual_start_ns"], 49 * SECOND);
  assert_eq!(extension["actual_end_ns"], 54 * SECOND);
  assert_eq!(extension["automatic"]["previous_part"], 1);
  assert_eq!(
    extension["automatic"]["capture"],
    window["automatic"]["capture"]
  );
  assert_eq!(extension["automatic"]["reasons"], json!([hitch(53, 52)]));

  let third = read(&directory, 3);
  let separate = &third["lambda"]["window"]["automatic"];
  assert_ne!(separate["capture"], window["automatic"]["capture"]);
  assert!(separate["previous_part"].is_null());
}

/// A sustained burst can fill either the reason list or the event budget.
/// Equal timestamps must not cause dropped or duplicated events at a split.
///
/// # Arguments
/// - `root` - Temporary output root for the sustained trigger sequence.
///
/// # Panics
/// If capture fails or a split drops or duplicates triggers or markers.
fn bounded_parts(root: &Path) {
  let (session, mut producer, directory) = start(root, 2);
  marker(&mut producer, 1, "before");
  for frame in 1..=7 {
    trigger(&mut producer, frame, frame);
  }
  for _ in 0..6 {
    marker(&mut producer, 8, "tail");
  }

  NOW.store(9 * SECOND, Ordering::Release);
  drop(producer);
  session.stop().wait().unwrap();

  let count = fs::read_dir(directory.join("captures")).unwrap().count() as u64;
  assert!(count > 3);

  let mut frames = Vec::new();
  let mut markers = Vec::new();
  for part in 1..=count {
    let trace = read(&directory, part);
    assert_eq!(trace["lambda"]["gaps"], json!([]));
    let window = &trace["lambda"]["window"];
    let link = &window["automatic"];
    assert_eq!(link["capture"], 1);
    assert_eq!(link["continues"], part < count);
    if part == 1 {
      assert_eq!(window["requested_start_ns"], -4_000_000_000_i64);
      assert_eq!(window["actual_start_ns"], 0);
    } else {
      assert_eq!(link["previous_part"], part - 1);
    }
    let reasons = link["reasons"].as_array().unwrap();
    let names = labels(&trace);
    assert!(reasons.len() <= 2 && names.len() <= 2);
    markers.extend(names.into_iter().map(str::to_owned));
    frames.extend(
      reasons
        .iter()
        .map(|reason| reason["frame"].as_u64().unwrap()),
    );
  }

  assert_eq!(frames, [1, 2, 3, 4, 5, 6, 7]);
  assert_eq!(
    markers,
    ["before", "tail", "tail", "tail", "tail", "tail", "tail"]
  );
}

/// Five identical observations split across three parts must retain their
/// multiplicity in both readers. Repeat with counters on the same clock.
///
/// # Arguments
/// - `root` - Output root for the equal-timestamp scenario.
/// - `payload` - Repeated observation used to test multiplicity.
///
/// # Panics
/// If capture or export fails or either reader changes the observation count.
fn same_tick_parts(root: &Path, payload: Payload) {
  let (session, mut producer, directory) = start(root, 2);
  let identity = session.id();
  trigger(&mut producer, 1, 1);
  NOW.store(2 * SECOND, Ordering::Release);
  for _ in 0..5 {
    assert!(producer.record_named(Event {
      time: Timestamp(2 * SECOND),
      metric: "game.same_tick",
      frame: Some(FrameId(1)),
      payload,
      stream: Stream::Application,
    }));
  }
  NOW.store(3 * SECOND, Ordering::Release);
  drop(producer);
  session.stop().wait().unwrap();
  let reader = lambda_profiler::SessionReader::open(directory).unwrap();
  assert_eq!(reader.index().captures.len(), 3);
  assert!(reader.summary().gaps.is_empty());
  let frame = reader.frame(identity, FrameId(1)).unwrap();
  assert_eq!(frame.events.len(), 5);
  for range in [0..3 * SECOND, 2 * SECOND..2 * SECOND + 1] {
    let mut bytes = Vec::new();
    reader.export_trace(range, &mut bytes).unwrap();
    let trace: Value = serde_json::from_slice(&bytes).unwrap();
    let events: Vec<_> = trace["traceEvents"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|event| event["name"] == "game.same_tick")
      .collect();
    assert_eq!(events.len(), 5);
  }
}

/// An unwritable detail destination still permits summary publication.
///
/// # Arguments
/// - `root` - Root where the fixture obstructs part publication.
///
/// # Panics
/// If setup fails or the session loses its summary after the write failure.
fn failed_part(root: &Path) {
  let (session, mut producer, directory) = start(root, 2);
  fs::create_dir_all(&directory).unwrap();
  fs::write(directory.join("captures"), b"occupied").unwrap();
  trigger(&mut producer, 1, 1);
  drop(producer);
  assert!(session.stop().wait().is_err());
  assert!(directory.join("summary.json").is_file());
}

/// Serialize scenarios because the recorder reservation belongs to the process.
#[test]
fn automatic_history_preserves_reasons_and_session_summary() {
  let root = std::env::temp_dir()
    .join(format!("lambda-automatic-{}", std::process::id()));
  merged_tail(&root);
  published_overlap(&root);
  bounded_parts(&root);
  same_tick_parts(&root, Payload::Marker);
  same_tick_parts(&root, Payload::Counter(42.0));
  failed_part(&root);
  fs::remove_dir_all(root).unwrap();
}

/// Freeze the consumer at the first trigger. The runtime must still enqueue
/// a second trigger and report a full queue without waiting on the sink.
#[test]
fn trigger_does_not_wait_for_a_busy_consumer() {
  let (entered, ready) = mpsc::channel();
  let (release, resume) = mpsc::channel();
  let mut first = true;
  let recorder = Recorder::new(1, 1, move |observation| {
    if first && matches!(observation, Observation::Hitch(_)) {
      first = false;
      entered.send(()).unwrap();
      resume.recv_timeout(Duration::from_secs(5)).unwrap();
    }
  })
  .unwrap();
  let mut producer = recorder.register().unwrap();
  assert!(producer.trigger(hitch(1, 47)));
  ready.recv_timeout(Duration::from_secs(5)).unwrap();
  assert!(producer.trigger(hitch(2, 48)));
  assert!(!producer.trigger(hitch(3, 49)));
  release.send(()).unwrap();
  drop(producer);
  recorder.finish().unwrap();
}
