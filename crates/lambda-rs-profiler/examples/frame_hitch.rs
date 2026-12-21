//! Generate two frames on a synthetic session clock for offline diagnosis.
//! Pass `--reference` to record both frames at the normal cadence.

#![allow(clippy::needless_return)]

use std::{
  env,
  error::Error,
  path::PathBuf,
};

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    Snapshots,
  },
  Aggregation,
  FrameId,
  MetricDefinition,
  MetricId,
  MetricKind,
  ScopeId,
  SessionMetadata,
  Stream,
  Timestamp,
};

const NANOSECONDS_PER_MILLISECOND: u64 = 1_000_000;

/// Convert the example's millisecond timeline to the recorder's clock.
///
/// # Arguments
/// - `milliseconds` - Elapsed whole milliseconds in the example.
///
/// # Returns
/// Session timestamp in nanoseconds.
///
/// # Panics
/// In checked builds if conversion overflows `u64`.
fn timestamp(milliseconds: u64) -> Timestamp {
  return Timestamp(milliseconds * NANOSECONDS_PER_MILLISECOND);
}

/// Save a continuous recording with an optional hitch in the second frame.
/// Small batches put the update and its children across segment boundaries.
///
/// # Arguments
/// - `directory` - Parent directory for the example session.
/// - `hitch` - Whether to insert the slow second frame.
///
/// # Returns
/// Path to the finalized session.
///
/// # Errors
/// Propagates setup, registration, event rejection or finalization failures.
fn record(directory: PathBuf, hitch: bool) -> Result<PathBuf, Box<dyn Error>> {
  let snapshots = Snapshots::default();
  let streams = [Stream::Runtime, Stream::Application, Stream::Physics];
  let session = ManualSession::start_publishing(
    ManualConfig {
      directory,
      continuous: true,
      threads: 1,
      capacity: 32,
      max_events: 4,
      metadata: SessionMetadata {
        workload: Some("frame-hitch".into()),
        ..Default::default()
      },
      metrics: vec![MetricDefinition {
        id: MetricId(1),
        key: "runtime.interval_ns".into(),
        stream: Stream::Runtime,
        kind: MetricKind::Counter,
        unit: "ns".into(),
        aggregation: Aggregation::Last,
      }],
      ..Default::default()
    },
    None,
    None,
    Some((&snapshots, &streams)),
    None,
  )?;
  let mut producer = session.register("game")?;
  let mut emit = |stream, metric, frame, milliseconds, payload| {
    let accepted = producer.record_named(Event {
      stream,
      metric,
      frame,
      time: timestamp(milliseconds),
      payload,
    });
    return accepted.then_some(()).ok_or("frame hitch event rejected");
  };

  let mut next_scope = 1;
  for (number, start, slow) in [(1, 46_984, false), (2, 47_000, hitch)] {
    let frame = Some(FrameId(number));
    let steps = if slow { 4 } else { 1 };
    let update = ScopeId(next_scope);
    next_scope += 1;
    if slow {
      emit(
        Stream::Application,
        "game.catch_up",
        frame,
        start,
        Payload::Marker,
      )?;
    }
    // Spend one millisecond before simulation and two afterward.
    let mut time = start + 1;
    for _ in 0..steps {
      let step = Payload::Scope {
        id: ScopeId(next_scope),
        parent: Some(update),
        start: timestamp(time),
        child_count: 0,
        component: None,
      };
      next_scope += 1;
      time += 9;
      emit(Stream::Physics, "physics.step", frame, time, step)?;
    }
    emit(
      Stream::Application,
      "game.steps",
      frame,
      time,
      Payload::Counter(f64::from(steps)),
    )?;
    time += 2;
    emit(
      Stream::Application,
      "game.update",
      frame,
      time,
      Payload::Scope {
        id: update,
        parent: None,
        start: timestamp(start),
        child_count: steps,
        component: Some(1),
      },
    )?;

    // A separate span accounts for the rest of the frame increase.
    let end = time + if slow { 41 } else { 4 };
    emit(
      Stream::Application,
      "game.stream_assets",
      frame,
      end,
      Payload::Scope {
        id: ScopeId(next_scope),
        parent: None,
        start: timestamp(time),
        child_count: 0,
        component: None,
      },
    )?;
    next_scope += 1;
    emit(
      Stream::Runtime,
      "runtime.interval_ns",
      frame,
      end,
      Payload::Counter(timestamp(end - start).0 as f64),
    )?;
  }
  // Make the exclusive right edge of the example export observable.
  emit(
    Stream::Application,
    "game.end",
    None,
    49_000,
    Payload::Marker,
  )?;
  drop(producer);
  return Ok(session.stop().wait()?);
}

/// Record the reference workload or its hitch and print the session path.
///
/// # Returns
/// Success after the recording has been saved.
///
/// # Errors
/// Rejects unknown arguments and propagates recording and output errors.
fn main() -> Result<(), Box<dyn Error>> {
  let mut arguments = env::args_os().skip(1);
  let hitch = match arguments.next() {
    None => true,
    Some(flag) if flag == "--reference" && arguments.next().is_none() => false,
    _ => return Err("usage: frame_hitch [--reference]".into()),
  };
  let directory = env::var_os("LAMBDA_PROFILE_DIR")
    .map(PathBuf::from)
    .unwrap_or_else(|| ManualConfig::default().directory);
  println!("{}", record(directory, hitch)?.display());
  return Ok(());
}

/// Reopen both recordings and verify that the diagnosis survives segment
/// rotation, baseline comparison and the half-open export boundary.
#[test]
fn saved_hitch_separates_repeated_physics_from_asset_work() {
  use lambda_profiler::{
    Baseline,
    SessionReader,
  };

  let directory =
    env::temp_dir().join(format!("lambda-frame-hitch-{}", std::process::id()));
  std::fs::create_dir(&directory).unwrap();
  let reference =
    SessionReader::open(record(directory.clone(), false).unwrap()).unwrap();
  let baseline = Baseline::from_summary(reference.summary()).unwrap();
  let reader =
    SessionReader::open(record(directory.clone(), true).unwrap()).unwrap();
  let summary = reader.summary();
  assert_eq!(summary.frames.count(), 2);
  let peak = summary.frames.peak().unwrap();
  assert_eq!(peak.frame, FrameId(2));
  assert_eq!(peak.duration_ns, 80_000_000);
  assert_eq!(peak.end_ns, timestamp(47_080));
  let report = baseline.compare(summary).unwrap();
  assert!(report.errors.is_empty(), "{:?}", report.errors);
  for (key, statistic, difference) in [
    ("physics.step", "inclusive", 27_000_000.0),
    ("game.update", "exclusive", 0.0),
    ("game.stream_assets", "inclusive", 37_000_000.0),
  ] {
    let row = report
      .changes
      .iter()
      .find(|row| {
        return row.key == key && row.statistic == statistic;
      })
      .unwrap();
    assert_eq!(row.change, difference);
  }
  let mut bytes = Vec::new();
  reader
    .export_trace(42_000_000_000..49_000_000_000, &mut bytes)
    .unwrap();
  let trace: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
  let events = trace["traceEvents"].as_array().unwrap();
  let count = |name: &str, frame: u64| {
    return events
      .iter()
      .filter(|event| {
        return event["name"] == name && event["lambda"]["frame"] == frame;
      })
      .count();
  };
  assert_eq!(count("physics.step", 1), 1);
  assert_eq!(count("physics.step", 2), 4);
  assert_eq!(count("game.catch_up", 2), 1);
  assert!(!events.iter().any(|event| event["name"] == "game.end"));
  std::fs::remove_dir_all(directory).unwrap();
}
