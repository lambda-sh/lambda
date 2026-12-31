//! Check direct and segmented exports with no dependency on the renderer.

#![allow(clippy::needless_return)]

use std::fs;

use lambda_profiler::SessionReader;
use serde_json::{
  json,
  Value,
};

/// Verify legacy GPU frame membership, timestamp boundaries, duplicate
/// resolution, and counter carry for complete and partial exports.
///
/// # Panics
/// If fixture I/O, decoding, or any expected device selection fails.
#[test]
fn device_export_preserves_frame_fallback() {
  let root = std::env::temp_dir()
    .join(format!("lambda-frame-fallback-{}", std::process::id()));
  fs::create_dir_all(root.join("captures/1")).unwrap();
  fs::create_dir_all(root.join("captures/2")).unwrap();

  let mut summary: Value =
    serde_json::from_slice(include_bytes!("fixtures/summary.json")).unwrap();
  summary["capture_count"] = json!(2);
  summary["metrics"].as_array_mut().unwrap().push(json!({
    "id": 4, "key": "state", "stream": "application",
    "kind": "counter", "unit": "count", "aggregation": "last"
  }));
  summary["metrics"].as_array_mut().unwrap().push(json!({
    "id": 5, "key": "ready", "stream": "application",
    "kind": "marker", "unit": "events", "aggregation": "count"
  }));
  fs::write(root.join("summary.json"), summary.to_string()).unwrap();

  let entries: Vec<_> = ["captures/1/trace.json", "captures/2/trace.json"]
    .iter()
    .map(|path| {
      json!({
        "path": path, "start_ns": 0, "end_ns": 12000000,
        "complete": true, "gpu_pending": false
      })
    })
    .collect();
  fs::write(
    root.join("index.json"),
    json!({"version": 1, "session": 73, "captures": entries}).to_string(),
  )
  .unwrap();

  let marker = |time, frame: Value| {
    json!({
      "ph": "I", "name": "ready", "tid": 1, "ts": time,
      "lambda": {"metric": 5, "frame": frame}
    })
  };
  let counter = json!({
    "ph": "C", "name": "state", "tid": 1, "ts": 1000,
    "args": {"value": 4}, "lambda": {"metric": 4, "frame": 3}
  });
  let pass = |submission, frame, time: Option<u64>| {
    let mut result = json!({
      "session": 73, "frame": frame, "submission": submission, "pass": 1,
      "label": "world", "status": "measured", "duration_ns": 19
    });
    if let Some(time) = time {
      result["submitted_ns"] = json!(time);
    }
    return result;
  };
  let mut draw = pass(8, 99, Some(2_000_000));
  draw["draw"] = json!(1);
  draw["draw_support"] = json!("available");

  let write =
    |path: &str, events: &[Value], passes: &[Value], draws: &[Value]| {
      let trace = json!({
        "traceEvents": events,
        "lambda": {"version": 1, "session": 73, "time_unit": "ns",
          "gpu_passes": passes, "gpu_draws": draws}
      });
      fs::write(root.join(path), trace.to_string()).unwrap();
    };
  let events = [
    counter,
    marker(2000, json!(1)),
    marker(2100, json!(1)),
    marker(2200, Value::Null),
  ];
  let passes = [
    pass(1, 1, None),
    pass(2, 3, None),
    pass(3, 99, None),
    pass(4, 99, Some(2_000_000)),
    pass(5, 99, Some(3_000_000)),
    pass(6, 99, Some(0)),
    pass(7, 99, None),
  ];
  write(
    "captures/1/trace.json",
    &events,
    &passes,
    std::slice::from_ref(&draw),
  );
  // The second capture replaces the same legacy submission with a linked
  // frame. Membership must be evaluated against the winning record.
  let replacement = pass(7, 1, None);
  write(
    "captures/2/trace.json",
    &[],
    std::slice::from_ref(&replacement),
    &[],
  );

  let reader = SessionReader::open(&root).unwrap();
  let export = |range| {
    let mut bytes = Vec::new();
    reader.export_trace(range, &mut bytes).unwrap();
    return serde_json::from_slice::<Value>(&bytes).unwrap();
  };
  let full = export(0..12_000_000);
  let mut expected = passes.to_vec();
  expected[6] = replacement.clone();
  assert_eq!(full["lambda"]["gpu_passes"], json!(expected));

  let partial = export(2_000_000..3_000_000);
  assert_eq!(
    partial["lambda"]["gpu_passes"],
    json!([passes[0], passes[3], replacement])
  );
  assert_eq!(partial["lambda"]["gpu_draws"], json!([draw]));
  let carried = partial["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .find(|event| event["ph"] == "C")
    .unwrap();
  assert_eq!(carried["lambda"]["frame"], 3);
  assert_eq!(carried["lambda"]["carried_from_ns"], 1_000_000);

  let zero = export(0..1);
  assert_eq!(zero["lambda"]["gpu_passes"], json!([passes[5]]));

  write("captures/1/trace.json", &events, &[], &[]);
  write("captures/2/trace.json", &[], &[], &[]);
  let host_only = export(2_000_000..3_000_000);
  assert_eq!(host_only["lambda"]["gpu_passes"], json!([]));
  assert_eq!(host_only["traceEvents"].as_array().unwrap().len(), 4);

  write(
    "captures/1/trace.json",
    &[],
    &[passes[0].clone(), passes[3].clone()],
    &[],
  );
  let device_only = export(2_000_000..3_000_000);
  assert_eq!(device_only["lambda"]["gpu_passes"], json!([passes[3]]));
  assert_eq!(device_only["traceEvents"], json!([]));
  write(
    "captures/1/trace.json",
    &[],
    std::slice::from_ref(&passes[0]),
    &[],
  );
  assert!(reader
    .export_trace(2_000_000..3_000_000, Vec::new())
    .is_err());

  fs::remove_dir_all(root).unwrap();
}

/// Preserve cumulative totals while exposing every unavailable detail span.
/// A change in an unsaved window invalidates the older counter sample.
#[test]
fn rolling_detail_requires_contiguous_counter_history() {
  let root = std::env::temp_dir()
    .join(format!("lambda-disjoint-{}", std::process::id()));
  fs::create_dir_all(&root).unwrap();

  let mut summary: Value =
    serde_json::from_slice(include_bytes!("fixtures/summary.json")).unwrap();
  summary["capture_count"] = json!(2);
  summary["metrics"].as_array_mut().unwrap().push(json!({
    "id": 4, "key": "state", "stream": "application",
    "kind": "counter", "unit": "count", "aggregation": "last"
  }));
  summary["metrics"].as_array_mut().unwrap().push(json!({
    "id": 5, "key": "ready", "stream": "application",
    "kind": "marker", "unit": "events", "aggregation": "count"
  }));
  fs::write(root.join("summary.json"), summary.to_string()).unwrap();

  for (second, expected) in
    [(8_000_000, false), (4_000_000, true), (3_000_000, true)]
  {
    let mut entries = Vec::new();
    for (number, start, end, event) in [
      (
        1,
        1_000_000,
        4_000_000,
        json!({
          "ph": "C", "tid": 1, "ts": 2000, "name": "state",
          "args": {"value": 1}, "lambda": {"metric": 4}
        }),
      ),
      (
        2,
        second,
        10_000_000,
        json!({
          "ph": "I", "tid": 1, "ts": 9000, "name": "ready",
          "lambda": {"metric": 5}
        }),
      ),
    ] {
      let file = format!("captures/{number}/trace.json");
      fs::create_dir_all(root.join(&file).parent().unwrap()).unwrap();
      let trace = json!({
        "lambda": {"version": 1, "session": 73, "time_unit": "ns"},
        "traceEvents": [event]
      });
      fs::write(root.join(&file), trace.to_string()).unwrap();
      entries.push(json!({
        "path": file, "start_ns": start, "end_ns": end,
        "complete": true, "gpu_pending": false
      }));
    }

    fs::write(
      root.join("index.json"),
      json!({"version": 1, "session": 73, "captures": entries}).to_string(),
    )
    .unwrap();

    let reader = SessionReader::open(&root).unwrap();
    let mut output = Vec::new();
    reader
      .export_trace(8_000_000..10_000_000, &mut output)
      .unwrap();
    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
      result["traceEvents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["ph"] == "C"),
      expected
    );

    output.clear();
    reader.export_trace(0..12_000_000, &mut output).unwrap();
    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(result["lambda"]["gaps"], json!([]));
    let spans: Vec<_> = result["lambda"]["coverage"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|span| {
        span["stream"] == "application" && span["status"] == "expired"
      })
      .map(|span| {
        (
          span["start_ns"].as_u64().unwrap(),
          span["end_ns"].as_u64().unwrap(),
        )
      })
      .collect();

    let mut expired = vec![(0, 1_000_000), (10_000_000, 12_000_000)];
    if !expected {
      expired.insert(1, (4_000_000, 8_000_000));
      assert!(reader
        .export_trace(5_000_000..7_000_000, &mut Vec::new())
        .is_err());
    }
    assert_eq!(spans, expired);
    assert!(reader.summary().gaps.is_empty());
  }

  fs::remove_dir_all(root).unwrap();
}

/// Reader-only input from the original microsecond-only format. Simulate
/// overlapping rolling saves and verify the number of identical markers.
#[test]
fn reader_only_clips_legacy_timestamps_and_deduplicates_windows() {
  let root =
    std::env::temp_dir().join(format!("lambda-window-{}", std::process::id()));
  fs::create_dir_all(&root).unwrap();

  let mut summary: Value =
    serde_json::from_slice(include_bytes!("fixtures/summary.json")).unwrap();
  summary["capture_count"] = json!(2);
  fs::write(root.join("summary.json"), summary.to_string()).unwrap();

  let marker = json!({
    "ph": "I", "name": "ready", "ts": 1000.25, "tid": 1, "pid": 1,
    "lambda": {"metric": 4, "frame": 1}
  });
  let scope = json!({
    "ph": "X", "name": "game.update", "tid": 1, "ts": 0, "dur": 12000,
    "pid": 1, "lambda": {"scope": 1, "metric": 1, "frame": 1}
  });
  // Overlap must deduplicate each draw independently of its neighbors.
  let draws = [1, 2].map(|draw| {
    json!({
      "session": 73, "frame": 1, "submission": 2, "pass": 1, "draw": draw,
      "submitted_ns": 1000500, "label": "world", "draw_support": "available",
      "status": "measured", "duration_ns": 30 * draw
    })
  });
  let trace = json!({
    "lambda": {"version": 1, "session": 73, "time_unit": "ns",
               "gpu_draws": [draws[1], draws[0]]},
    "traceEvents": [scope, marker, marker]
  });

  let mut entries = Vec::new();
  for number in 1..=2 {
    let file = format!("captures/{number}/trace.json");
    fs::create_dir_all(root.join(&file).parent().unwrap()).unwrap();
    fs::write(root.join(&file), trace.to_string()).unwrap();
    entries.push(json!({
      "path": file, "start_ns": 0, "end_ns": 12000000,
      "first_frame": 1, "last_frame": 1, "complete": true, "gpu_pending": false
    }));
  }
  let index = json!({"version": 1, "session": 73, "captures": entries});
  fs::write(root.join("index.json"), index.to_string()).unwrap();

  let reader = SessionReader::open(&root).unwrap();
  // The UI and export must agree even if late results arrived in reverse.
  let frame = reader
    .frame(lambda_profiler::SessionId(73), lambda_profiler::FrameId(1))
    .unwrap();
  assert_eq!(frame.draws, draws);

  let mut bytes = Vec::new();
  reader
    .export_trace(1_000_250..1_000_750, &mut bytes)
    .unwrap();

  let output: Value = serde_json::from_slice(&bytes).unwrap();
  let events = output["traceEvents"].as_array().unwrap();
  assert_eq!(output["lambda"]["gpu_draws"], json!(draws));
  assert_eq!(events.len(), 3);
  assert_eq!(events[0]["dur"], 0.5);
  assert_eq!(events[0]["ts"], 1000.25);
  assert_eq!(events[0]["lambda"]["original_end_ns"], 12_000_000);
  assert_eq!(events[1], marker);
  assert_eq!(events[2], marker);

  assert!(reader.export_trace(10..10, &mut bytes).is_err());
  assert!(reader.export_trace(0..12_000_001, &mut bytes).is_err());

  fs::remove_dir_all(root.join("captures")).unwrap();
  assert!(reader
    .export_trace(1..10, &mut bytes)
    .unwrap_err()
    .reason
    .contains("unavailable"));
  fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "segments")]
mod segments {
  use std::{
    path::{
      Path,
      PathBuf,
    },
    sync::{
      Arc,
      OnceLock,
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
    },
    FrameId,
    ScopeId,
    SessionId,
    Stream,
    ThreadId,
    Timestamp,
  };

  use super::*;

  const SECOND: u64 = 1_000_000_000;

  /// Release a pass only after all host events have reached the consumer.
  /// The submission belongs inside the range even when reported at stop.
  struct Late(Arc<OnceLock<SessionId>>, bool);

  impl GpuSource for Late {
    fn poll(
      &mut self,
      _expire: bool,
      receive: &mut dyn FnMut(GpuPass),
    ) -> bool {
      if !self.1 {
        if let Some(&session) = self.0.get() {
          self.1 = true;
          let pass = GpuPass {
            session,
            frame: FrameId(700),
            thread: ThreadId(1),
            submitted: Timestamp(47 * SECOND),
            submission: 1,
            pass: 1,
            label: "world".into(),
            draw: None,
            exhausted_draws: 0,
            draw_support: None,
            result: PassResult::Measured { duration_ns: 77 },
          };
          receive(pass.clone());
          for draw in 1..=2 {
            receive(GpuPass {
              draw: Some(draw),
              draw_support: Some(lambda_profiler::DrawSupport::Available),
              result: PassResult::Measured {
                duration_ns: u64::from(draw) * 10,
              },
              ..pass.clone()
            });
          }
        }
      }
      return !self.1;
    }
  }

  /// In the direct control the producer supplies the seven-second window
  /// itself, including its known initial counter. The segmented recording
  /// must reproduce it from earlier values and scopes that outlive the range.
  ///
  /// # Arguments
  /// - `root` - Parent directory for the reference or segmented session.
  /// - `continuous` - Whether to record continuous segments for range export.
  ///
  /// # Returns
  /// Finalized session directory for comparison.
  ///
  /// # Panics
  /// If the fixture cannot start, record all observations or finalize.
  fn record(root: &Path, continuous: bool) -> PathBuf {
    let ready = Arc::new(OnceLock::new());
    let session = ManualSession::start_with_source(
      ManualConfig {
        directory: root.to_owned(),
        continuous,
        threads: 1,
        capacity: 32,
        max_events: if continuous { 3 } else { 32 },
        ..Default::default()
      },
      None,
      Some(Box::new(Late(ready.clone(), false))),
    )
    .unwrap();

    let mut producer = session.register("game").unwrap();
    let mut emit = |metric: &'static str, second: u64, payload: Payload| {
      assert!(producer.record_named(Event {
        metric,
        stream: Stream::Application,
        frame: Some(FrameId(if second < 42 { 699 } else { 700 })),
        time: Timestamp(second * SECOND),
        payload
      }));
    };

    if continuous {
      emit("game.items", 39, Payload::Counter(1.0));
      emit("game.items", 41, Payload::Counter(4.0));
    } else {
      emit("game.items", 42, Payload::Counter(4.0));
    }
    emit("left", 42, Payload::Marker);
    emit("tick", 45, Payload::Marker);
    emit("tick", 45, Payload::Marker);
    emit("game.items", 47, Payload::Counter(7.0));

    if continuous {
      emit("right", 49, Payload::Marker);
    }
    emit(
      "game.child",
      if continuous { 51 } else { 49 },
      Payload::Scope {
        id: ScopeId(2),
        parent: Some(ScopeId(1)),
        start: Timestamp(43 * SECOND),
        component: None,
        child_count: 0,
      },
    );
    emit(
      "game.update",
      if continuous { 52 } else { 49 },
      Payload::Scope {
        id: ScopeId(1),
        parent: None,
        start: Timestamp(if continuous { 40 * SECOND } else { 42 * SECOND }),
        component: None,
        child_count: 1,
      },
    );

    producer.report_loss(Stream::Physics, Timestamp(46 * SECOND));
    drop(producer);
    if continuous {
      let directory = root.join(session.id().0.to_string());
      let start = std::time::Instant::now();
      while !directory.join("segments/3.lps").exists() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(1));
      }
    }

    ready.set(session.id()).unwrap();
    return session.stop().wait().unwrap();
  }

  /// Compare independent producer output with the decoded range, retaining
  /// the unrounded counter provenance and exactly one late device result.
  #[test]
  fn seven_seconds_match_direct_recording() {
    let root =
      std::env::temp_dir().join(format!("lambda-seven-{}", std::process::id()));
    let direct = record(&root, false);
    let full = record(&root, true);

    let reader = SessionReader::open(&full).unwrap();
    assert_eq!(reader.index().captures.len(), 4);

    let mut output = Vec::new();
    reader
      .export_trace(42 * SECOND..49 * SECOND, &mut output)
      .unwrap();

    let expected: Value =
      serde_json::from_slice(&fs::read(direct.join("trace.json")).unwrap())
        .unwrap();
    let actual: Value = serde_json::from_slice(&output).unwrap();
    let events = actual["traceEvents"].as_array().unwrap();
    assert_eq!(events.len(), 8);

    let direct_events = expected["traceEvents"].as_array().unwrap();
    assert_eq!(events.len(), direct_events.len());
    for (left, right) in events.iter().zip(direct_events) {
      for field in ["tid", "name", "ts", "dur", "ph", "args"] {
        assert_eq!(left[field], right[field], "{field}: {left} {right}");
      }
    }

    assert_eq!(events[1]["lambda"]["clipped_start"], true);
    assert_eq!(events[1]["lambda"]["clipped_end"], true);
    assert_eq!(events[2]["lambda"]["carried_from_ns"], 41 * SECOND);
    assert_eq!(events[2]["lambda"]["frame"], 699);
    assert_eq!(events[3]["name"], "left");
    assert_eq!(events[4]["lambda"]["parent"], 1);
    assert_eq!(events[4]["lambda"]["clipped_end"], true);
    assert_eq!(events[5]["name"], "tick");
    assert_eq!(events[6]["name"], "tick");

    assert_eq!(actual["lambda"]["gaps"], expected["lambda"]["gaps"]);
    let passes = actual["lambda"]["gpu_passes"].as_array().unwrap();
    let draws = actual["lambda"]["gpu_draws"].as_array().unwrap();
    assert_eq!(draws.len(), 2);
    assert_eq!(draws[0]["duration_ns"], 10);
    assert_eq!(draws[1]["draw"], 2);
    assert_eq!(draws[1]["duration_ns"], 20);

    let frame = reader.frame(reader.index().session, FrameId(700)).unwrap();
    assert_eq!(frame.draws, *draws);
    assert_eq!(frame.passes.len(), 1);
    assert_eq!(passes.len(), 1);
    assert_eq!(passes[0]["duration_ns"], 77);
    assert_eq!(passes[0]["submitted_ns"], 47 * SECOND);
    assert_eq!(passes[0]["frame"], 700);
    assert!(passes[0].get("ts").is_none());

    let mut second = Vec::new();
    reader
      .export_trace(47 * SECOND..48 * SECOND, &mut second)
      .unwrap();
    let boundary: Value = serde_json::from_slice(&second).unwrap();
    assert_eq!(
      boundary["traceEvents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["ph"] == "C")
        .count(),
      1
    );

    if let Some(destination) = std::env::var_os("LAMBDA_TEST_RANGE_FIXTURE") {
      fs::write(root.join("export.json"), output).unwrap();
      fs::copy(direct.join("trace.json"), root.join("direct.json")).unwrap();
      fs::write(
        root.join("continuous.txt"),
        full.file_name().unwrap().as_encoded_bytes(),
      )
      .unwrap();
      fs::rename(&root, destination).unwrap();
    } else {
      fs::remove_dir_all(root).unwrap();
    }
  }
}

/// Frame inspection and export must reject the same malformed device
/// records while keeping original pass traces without submission times.
///
/// # Panics
/// If fixture I/O, frame lookup, or expected validation behavior fails.
#[test]
fn legacy_device_records_use_the_segment_identity_rules() {
  use lambda_profiler::{
    FrameId,
    SessionId,
  };

  let root = std::env::temp_dir()
    .join(format!("lambda-device-identity-{}", std::process::id()));
  fs::create_dir_all(&root).unwrap();
  let mut summary: Value =
    serde_json::from_slice(include_bytes!("fixtures/summary.json")).unwrap();
  summary["capture_count"] = json!(1);
  fs::write(root.join("summary.json"), summary.to_string()).unwrap();
  let index = json!({
    "session": 73, "version": 1, "captures": [{
      "path": "trace.json", "start_ns": 0, "end_ns": 12000000,
      "first_frame": 1, "last_frame": 1, "complete": true, "gpu_pending": false
    }]
  });
  fs::write(root.join("index.json"), index.to_string()).unwrap();
  let reader = SessionReader::open(&root).unwrap();
  let path = root.join("trace.json");
  let write = |key: &str, value: &Value| {
    let trace = json!({
      "traceEvents": [],
      "lambda": {"session": 73, "version": 1, "time_unit": "ns", key: [value]}
    });
    fs::write(&path, trace.to_string()).unwrap();
  };
  let pass = json!({
    "session": 73, "frame": 1, "submission": 3, "pass": 2,
    "label": "world", "status": "measured", "duration_ns": 19
  });
  write("gpu_passes", &pass);
  let frame = reader.frame(SessionId(73), FrameId(1)).unwrap();
  assert_eq!(frame.passes, std::slice::from_ref(&pass));
  write("gpu_passes", &json!(42));
  assert!(reader.frame(SessionId(73), FrameId(1)).is_err());
  for (field, value) in [
    ("pass", json!(0)),
    ("submission", json!(0)),
    ("label", json!("")),
    ("label", json!("a".repeat(257))),
    ("status", json!("unknown")),
    ("submitted_ns", json!(-1)),
    ("submitted_ns", Value::Null),
    ("frame", json!("invalid")),
    ("draw", json!(1)),
    ("duration_ns", Value::Null),
  ] {
    let mut invalid = pass.clone();
    invalid[field] = value;
    write("gpu_passes", &invalid);
    assert_eq!(
      reader.frame(SessionId(73), FrameId(1)).unwrap_err().path,
      path
    );
    let error = reader.export_trace(0..12_000_000, Vec::new()).unwrap_err();
    assert_eq!(error.path, path);
    let error = reader.export_trace(1..2, Vec::new()).unwrap_err();
    assert_eq!(error.path, path);
  }
  let mut draw = pass;
  draw["draw_support"] = json!("available");
  draw["draw"] = json!(1);
  write("gpu_draws", &draw);
  assert!(reader.frame(SessionId(73), FrameId(1)).is_err());
  assert!(reader.export_trace(0..12_000_000, Vec::new()).is_err());
  draw["submitted_ns"] = json!(1);
  draw["draw"] = json!(0);
  write("gpu_draws", &draw);
  assert!(reader.export_trace(0..12_000_000, Vec::new()).is_err());
  fs::remove_dir_all(root).unwrap();
}
