//! Rotate a deterministic stream through the real consumer and disk worker.

#![cfg(feature = "segments")]
#![allow(clippy::needless_return)]

use std::{
  fs,
  path::Path,
  sync::{
    Arc,
    OnceLock,
  },
  time::{
    Duration,
    Instant,
  },
};

use lambda_profiler::{
  recording::{
    Event,
    GpuPass,
    GpuSource,
    ManualConfig,
    ManualSession,
    PassResult,
    Payload,
    Snapshots,
  },
  Aggregation,
  FrameId,
  MetricDefinition,
  MetricId,
  MetricKind,
  ScopeId,
  Segment,
  SegmentRecord,
  SessionId,
  SessionReader,
  Stream,
  ThreadId,
  Timestamp,
};

/// Preserve identical values on opposite sides of a rotation and late
/// device results, including the original submission clock.
struct Device(Arc<OnceLock<SessionId>>, bool);

impl GpuSource for Device {
  fn poll(&mut self, _expire: bool, receive: &mut dyn FnMut(GpuPass)) -> bool {
    if let Some(&session) = self.0.get() {
      if !self.1 {
        self.1 = true;
        receive(GpuPass {
          session,
          frame: FrameId(7),
          submission: 4,
          pass: 1,
          label: "world".into(),
          draw: None,
          exhausted_draws: 0,
          draw_support: None,
          result: PassResult::Measured { duration_ns: 77 },
          thread: ThreadId(1),
          submitted: Timestamp(5),
        });
      }
    }
    return false;
  }
}

/// Verify variable payloads and original scope identity after rotation.
///
/// # Arguments
/// - `root` - Parent directory for the mixed host and device session.
///
/// # Panics
/// If recording or reading fails or payloads and identities change across
/// segments.
fn mixed(root: &Path) {
  let identity = Arc::new(OnceLock::new());
  let session = ManualSession::start_with_source(
    ManualConfig {
      directory: root.to_owned(),
      continuous: true,
      max_events: 1,
      ..Default::default()
    },
    None,
    Some(Box::new(Device(identity.clone(), false))),
  )
  .unwrap();

  let mut writer = session.register("runtime").unwrap();
  let marker = Event {
    metric: "tick",
    stream: Stream::Application,
    frame: Some(FrameId(7)),
    time: Timestamp(10),
    payload: Payload::Marker,
  };
  assert!(writer.record_named(marker));
  assert!(writer.record_named(marker));

  let payload = Payload::Scope {
    id: ScopeId(2),
    parent: Some(ScopeId(1)),
    start: Timestamp(2),
    child_count: 0,
    component: Some(3),
  };
  assert!(writer.record_named(Event {
    metric: "update",
    payload,
    ..marker
  }));
  assert!(writer.record_named(Event {
    metric: "runtime.presented",
    stream: Stream::Runtime,
    payload: Payload::Queue {
      submission: 4,
      presentation: Some(2)
    },
    ..marker
  }));

  // Four single-record batches can fill the queue before the writer
  // starts. Wait for one committed host segment so the late device result
  // has a free slot regardless of how the operating system schedules it.
  let first = root.join(session.id().0.to_string()).join("segments/1.lps");
  let started = Instant::now();
  while !first.is_file() {
    assert!(
      started.elapsed() < Duration::from_secs(5),
      "timed out waiting for the first host segment at {}",
      first.display()
    );
    std::thread::sleep(Duration::from_millis(1));
  }

  identity.set(session.id()).unwrap();
  drop(writer);
  let path = session.stop().wait().unwrap();

  let reader = SessionReader::open(&path).unwrap();
  assert_eq!(reader.index().captures.len(), 5);
  let statistics = reader.summary().continuous.unwrap();
  assert_eq!((statistics.written, statistics.dropped), (5, 0));
  assert_eq!(statistics.unsaved, 0);
  assert!(reader.summary().gaps.is_empty());

  let frame = reader.frame(*identity.get().unwrap(), FrameId(7)).unwrap();
  assert_eq!(frame.events.len(), 4);
  let link = frame
    .events
    .iter()
    .find(|event| event["name"] == "runtime.presented")
    .unwrap();
  assert_eq!(link["lambda"]["submission"], 4);
  assert_eq!(link["lambda"]["presentation"], 2);
  assert_eq!(frame.events[0]["name"], "update");
  assert_eq!(frame.events[0]["lambda"]["component"], 3);
  assert_eq!(frame.passes.len(), 1);
  assert_eq!(frame.passes[0]["duration_ns"], 77);

  let mut scopes = 0;
  let mut devices = 0;
  for capture in &reader.index().captures {
    let segment = Segment::open(path.join(&capture.path)).unwrap();
    match &segment.records[0] {
      SegmentRecord::Host(_, event) if event.payload == payload => {
        assert_eq!((capture.start_ns, capture.end_ns), (2, 11));
        scopes += 1;
      }
      SegmentRecord::Device(pass) => {
        assert_eq!(pass.submitted, Timestamp(5));
        assert_eq!(pass.thread, ThreadId(1));
        devices += 1;
      }
      _ => {}
    }
  }

  assert_eq!((scopes, devices), (1, 1));
}

/// Exercise the maximum batch size. Keep the number of full batches
/// within the queue capacity so timing can never decide correctness.
///
/// # Arguments
/// - `root` - Temporary recording root for the full-batch run.
///
/// # Panics
/// If recording fails, records are lost or segment and summary counts disagree.
fn throughput(root: &Path) {
  let start = Instant::now();
  let session = ManualSession::start(ManualConfig {
    directory: root.to_owned(),
    continuous: true,
    threads: 1,
    capacity: 16_384,
    ..Default::default()
  })
  .unwrap();

  let mut producer = session.register("game").unwrap();
  for sample in 1..=16_384 {
    assert!(producer.record_named(Event {
      metric: "game.draws",
      stream: Stream::Application,
      frame: Some(FrameId(sample)),
      time: Timestamp(sample),
      payload: Payload::Counter(sample as f64)
    }));
  }

  drop(producer);
  let directory = session.stop().wait().unwrap();
  let elapsed = start.elapsed();

  let reader = SessionReader::open(&directory).unwrap();
  let output = reader.summary().continuous.unwrap();
  assert_eq!(
    (output.capacity, output.written, output.dropped),
    (4096, 16_384, 0)
  );
  assert_eq!(reader.index().captures.len(), 4);
  assert!(reader.summary().gaps.is_empty());

  for entry in &reader.index().captures {
    assert_eq!(
      Segment::open(directory.join(&entry.path))
        .unwrap()
        .records
        .len(),
      4096
    );
  }

  let seconds = elapsed.as_secs_f64();
  let records_per_second = output.written as f64 / seconds;
  let bytes_per_second = output.bytes as f64 / seconds;
  println!(
    "{} records, {} bytes, {records_per_second:.0} records/s and \
     {bytes_per_second:.0} bytes/s including setup and finalization",
    output.written, output.bytes
  );
}

/// Four full batches and a partial tail fit even if the disk worker
/// receives nothing until after the last producer event.
#[test]
fn independent_segments_match_original_observations() {
  let root = std::env::temp_dir()
    .join(format!("lambda-segments-{}", std::process::id()));
  let snapshots = Snapshots::default();
  let config = ManualConfig {
    directory: root.clone(),
    threads: 1,
    capacity: 64,
    continuous: true,
    max_events: 3,
    metrics: vec![MetricDefinition {
      id: MetricId(7),
      key: "runtime.interval_ns".into(),
      stream: Stream::Runtime,
      kind: MetricKind::Counter,
      unit: "ns".into(),
      aggregation: Aggregation::Last,
    }],
    ..Default::default()
  };

  let start = Instant::now();
  let session = ManualSession::start_publishing(
    config,
    None,
    None,
    Some((&snapshots, &[Stream::Runtime])),
    None,
  )
  .unwrap();
  let identity = session.id();
  let mut producer = session.register("runtime").unwrap();

  let mut time = 0;
  let mut expected = Vec::new();
  for frame in 1..=13 {
    time += 100 + frame;
    let event = Event {
      metric: MetricId(7),
      frame: Some(FrameId(frame)),
      time: Timestamp(time),
      stream: Stream::Runtime,
      payload: Payload::Counter((100 + frame) as f64),
    };
    assert!(producer.record(event));
    expected.push(SegmentRecord::Host(producer.thread(), event));
  }

  drop(producer);
  let path = session.stop().wait().unwrap();
  let elapsed = start.elapsed();

  assert!(!path.join("trace.json").exists());
  let reader = SessionReader::open(&path).unwrap();
  assert_eq!(reader.summary(), &snapshots.latest().unwrap().summary);

  let statistics = reader.summary().continuous.unwrap();
  assert_eq!((statistics.written, statistics.dropped), (13, 0));
  assert_eq!(reader.index().captures.len(), 5);
  assert_eq!(reader.exact_percentile(99).unwrap(), Some(113));
  assert_eq!(reader.frame(identity, FrameId(12)).unwrap().events.len(), 1);

  let mut bytes = 0;
  let mut records = Vec::new();
  for (position, entry) in reader.index().captures.iter().enumerate() {
    let file = path.join(&entry.path);
    bytes += fs::metadata(&file).unwrap().len();
    let standalone = root.join("standalone.lps");
    fs::copy(&file, &standalone).unwrap();
    let segment = Segment::open(&standalone).unwrap();

    let header = segment.header;
    assert_eq!(header.number, position as u64 + 1);
    assert_eq!(header.session, identity);
    assert_eq!(header.first_record, records.len() as u64);
    assert_eq!(header.count, if position == 4 { 1 } else { 3 });
    assert_eq!(header.metrics[0].unit, "ns");
    assert_eq!(header.time_unit, "ns");
    assert_eq!(header.threads[&ThreadId(1)], "runtime");
    assert_eq!(header.first_frame, Some(FrameId(header.first_record + 1)));
    assert_eq!(
      header.last_frame,
      Some(FrameId(header.first_record + header.count as u64))
    );
    assert_eq!(
      (header.start_ns, header.end_ns),
      (entry.start_ns, entry.end_ns)
    );

    records.extend(segment.records);

    let mut damaged = fs::read(&standalone).unwrap();
    let last = damaged.len() - 5;
    damaged[last] ^= 1;
    fs::write(&standalone, damaged).unwrap();
    assert!(Segment::open(&standalone)
      .unwrap_err()
      .reason
      .contains("checksum"));
  }

  assert_eq!(statistics.bytes, bytes);
  assert_eq!(records, expected);
  println!(
    "{} bytes in {:?}, {:.0} bytes/s including setup and finalization",
    bytes,
    elapsed,
    bytes as f64 / elapsed.as_secs_f64()
  );

  if let Some(output) = std::env::var_os("LAMBDA_TEST_SEGMENT_FIXTURE") {
    fs::rename(&path, output).unwrap();
  }

  mixed(&root);
  throughput(&root);
  fs::remove_dir_all(root).unwrap();
}
