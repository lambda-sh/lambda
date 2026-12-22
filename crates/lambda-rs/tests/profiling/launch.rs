//! Run each launch in a subprocess with its own environment and reservation.

use std::{
  fs,
  path::{
    Path,
    PathBuf,
  },
  process::Command,
};

use lambda::{
  profiling::{
    self,
    CaptureMode,
    ProfileStream,
    Profiler,
    ProfilerBuilder,
    ProfilerError,
    RecordingLimits,
  },
  runtime::{
    start_runtime,
    Runtime,
  },
};

const CASE: &str = "LAMBDA_TEST_PROFILE_LAUNCH";

/// Run alone in release mode with LAMBDA_STORAGE_BENCH set to rolling,
/// saves, or continuous. Keep one full run of producer capacity so an
/// unusually slow disk cannot change the amount of measured work.
/// Count request latency separately from completion outside the hot path.
#[cfg(feature = "profiling-continuous")]
#[test]
#[ignore = "release comparison with LAMBDA_STORAGE_BENCH and --exact"]
fn storage_overhead() {
  use std::time::Instant;

  const BATCHES: usize = 8;
  const EVENTS: usize = 2048;
  let mode = std::env::var("LAMBDA_STORAGE_BENCH").unwrap();
  let capture = match mode.as_str() {
    "rolling" | "saves" => CaptureMode::Rolling,
    "continuous" => CaptureMode::Continuous,
    _ => panic!("choose rolling, saves or continuous"),
  };
  let profiler = ProfilerBuilder::new()
    .with_mode(capture)
    .with_streams(&[ProfileStream::Application])
    .with_limits(RecordingLimits {
      threads: 1,
      capacity: BATCHES * EVENTS,
      max_events: 4096,
    })
    .build()
    .unwrap();
  let mut producer = Vec::with_capacity(BATCHES);
  let mut requests = Vec::with_capacity(BATCHES);
  let mut completions = Vec::with_capacity(BATCHES);
  let mut paths = Vec::with_capacity(BATCHES);
  let start = Instant::now();
  let recording = profiler.start().unwrap();
  for batch in 0..BATCHES {
    let begin = Instant::now();
    for index in 0..EVENTS {
      profiling::counter!("storage.sequence", batch * EVENTS + index);
    }
    producer.push(u64::try_from(begin.elapsed().as_nanos()).unwrap());
    if mode == "saves" {
      let request = Instant::now();
      let pending = recording.save_recent().unwrap();
      requests.push(u64::try_from(request.elapsed().as_nanos()).unwrap());
      paths.push(pending.wait().unwrap());
      completions.push(u64::try_from(request.elapsed().as_nanos()).unwrap());
    }
  }
  let directory = recording.stop().unwrap().wait().unwrap();
  let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap();
  let reader = profiling::SessionReader::open(&directory).unwrap();
  let snapshot = reader.snapshot();
  assert_eq!(snapshot.dropped(ProfileStream::Application), 0);
  let samples = u64::try_from(BATCHES * EVENTS).unwrap();
  assert_eq!(
    snapshot
      .counter("storage.sequence", profiling::SnapshotWindow::Cumulative)
      .unwrap()
      .samples,
    samples
  );
  let mut bytes = 0;
  if mode == "continuous" {
    let saved = snapshot.continuous_output().unwrap();
    assert_eq!(
      (saved.records, saved.dropped, saved.unsaved),
      (samples, 0, 0)
    );
    assert_eq!(saved.segments, 4);
    assert_eq!(
      profiling::SessionReader::recover(&directory)
        .unwrap()
        .issues()
        .count(),
      0
    );
    bytes = saved.bytes;
  } else if mode == "saves" {
    assert_eq!(paths.len(), BATCHES);
    assert!(paths.windows(2).all(|pair| pair[0] != pair[1]));
    for path in paths {
      bytes += fs::metadata(path.join("trace.json")).unwrap().len();
    }
  }
  assert_eq!(bytes > 0, mode != "rolling");
  println!("Saved session {}", directory.display());
  println!(
    "Report {}",
    serde_json::json!({
      "mode": mode,
      "events_per_batch": EVENTS,
      "producer_ns": producer,
      "request_ns": requests,
      "completion_ns": completions,
      "elapsed_ns": elapsed,
      "detail_bytes": bytes,
    })
  );
}

/// Runtime fixture that exercises session finalization on either exit path.
struct Launch {
  /// Handle used to exercise consecutive and competing start requests.
  profiler: Profiler,
  /// Whether to return a runtime error after starting the session.
  fail: bool,
}

impl Runtime<(), &'static str> for Launch {
  type Component = ();

  fn on_start(&mut self) {}
  fn on_stop(&mut self) {}

  /// Stop once and immediately restart. Both the explicitly stopped
  /// recording and the one dropped during return need to finish on exit.
  fn run(self) -> Result<(), &'static str> {
    profiling::marker!("before_start");
    let first = self.profiler.start().unwrap();
    assert!(first.save_recent().is_err());
    assert!(matches!(self.profiler.start(), Err(ProfilerError::Busy)));
    profiling::marker!("first");
    reject_invalid_limits();
    profiling::marker!("after_validation");
    drop(first.stop().unwrap());
    let _second = self.profiler.start().unwrap();
    profiling::marker!("restart");
    if self.fail {
      return Err("controlled runtime failure");
    }
    return Ok(());
  }
}

/// Invalid values must be rejected by build, even during a valid session.
fn reject_invalid_limits() {
  for (threads, capacity, max_events, field) in [
    (0, 1, 1, "threads"),
    (4097, 1, 1, "threads"),
    (1, 0, 1, "capacity"),
    (2, usize::MAX, 1, "capacity"),
    (1, 1, 0, "max_events"),
    (1, 1, usize::MAX, "max_events"),
  ] {
    let limits = RecordingLimits {
      threads,
      capacity,
      max_events,
    };
    let result = ProfilerBuilder::new().with_limits(limits).build();
    assert!(matches!(
      result,
      Err(ProfilerError::Invalid(reason)) if reason.contains(field)
    ));
  }
}

/// Verify publication synchronously, without sleeping or polling after exit.
///
/// # Arguments
/// - `root` - Recording root of the child that stopped and restarted profiling.
///
/// # Panics
/// If either recording is missing, incomplete or contains unexpected
/// observations.
fn check_sessions(root: &Path) {
  let mut files: Vec<_> = fs::read_dir(root)
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .collect();
  files.sort();
  assert_eq!(files.len(), 2);
  let names = |directory: &Path| {
    assert!(directory.join("summary.json").is_file());
    let trace: serde_json::Value =
      serde_json::from_slice(&fs::read(directory.join("trace.json")).unwrap())
        .unwrap();
    return trace["traceEvents"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|event| event["ph"] == "I")
      .map(|event| event["name"].as_str().unwrap().to_owned())
      .collect::<Vec<_>>();
  };
  assert_eq!(names(&files[0]), ["first", "after_validation"]);
  assert_eq!(names(&files[1]), ["restart"]);
}

/// Check that invalid launch settings cannot close another recording.
///
/// # Arguments
/// - `root` - Temporary output directory for the active host session.
/// - `field` - Expected configuration field in the error diagnostic.
///
/// # Panics
/// If invalid settings are accepted, misreported or disturb the host recording.
fn invalid_settings(root: &Path, field: &str) {
  let host = ProfilerBuilder::new()
    .with_output_directory(root)
    .build()
    .unwrap();
  let recording = host.start().unwrap();
  let invalid = ProfilerBuilder::from_env().build();
  assert!(matches!(
    invalid,
    Err(ProfilerError::Invalid(reason)) if reason.contains(field)
  ));
  assert!(matches!(host.start(), Err(ProfilerError::Busy)));
  profiling::marker!("preserved");
  let path = recording.stop().unwrap().wait().unwrap();
  assert!(fs::read_to_string(path.join("trace.json"))
    .unwrap()
    .contains("preserved"));
}

/// Each child has a unique output root. Only explicit startup may write it.
///
/// # Arguments
/// - `case` - Named launch scenario selected by the parent test.
///
/// # Panics
/// If the child configuration, saved files or shutdown behavior differ from the
/// scenario.
fn exercise(case: &str) {
  let root =
    std::env::temp_dir().join(format!("lambda-launch-{}", std::process::id()));

  match case {
    "default" | "off" => {
      let profiler = ProfilerBuilder::from_env().build().unwrap();
      assert_eq!(profiler.mode(), CaptureMode::Off);
      assert!(matches!(profiler.start(), Err(ProfilerError::Invalid(_))));
      assert!(!root.exists());
      return;
    }
    "automatic" => {
      use std::time::Duration;
      for builder in [
        ProfilerBuilder::new().with_hitch_threshold(Duration::ZERO),
        ProfilerBuilder::new().with_hitch_threshold(Duration::MAX),
        ProfilerBuilder::new().with_capture_tail(Duration::MAX),
        ProfilerBuilder::from_env().with_streams(&[ProfileStream::Application]),
      ] {
        assert!(matches!(builder.build(), Err(ProfilerError::Invalid(_))));
      }
      #[cfg(not(feature = "profiling-runtime"))]
      invalid_settings(&root, "profiling-runtime");
      #[cfg(feature = "profiling-runtime")]
      {
        let profiler = ProfilerBuilder::from_env()
          .with_hitch_threshold(Duration::from_millis(15))
          .with_capture_tail(Duration::ZERO)
          .build()
          .unwrap();
        assert_eq!(profiler.mode(), CaptureMode::Automatic);

        let recording = profiler.start().unwrap();
        profiling::marker!("no_complete_frame");
        let directory = recording.stop().unwrap().wait().unwrap();

        // Persist the effective policy even when no frame triggers a save.
        let summary: serde_json::Value = serde_json::from_slice(
          &fs::read(directory.join("summary.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(summary["metadata"]["threshold_ns"], 15_000_000);
        assert_eq!(summary["metadata"]["tail_ns"], 0);
        assert!(!directory.join("captures").exists());
        fs::remove_dir_all(directory.parent().unwrap()).unwrap();
        return;
      }
    }
    #[cfg(not(feature = "profiling-continuous"))]
    "continuous" => invalid_settings(&root, "profiling-continuous"),
    #[cfg(feature = "profiling-continuous")]
    "continuous" => {
      assert!(ProfilerBuilder::from_env()
        .with_segment_byte_limit(0)
        .build()
        .is_err());
      assert!(ProfilerBuilder::new()
        .with_segment_byte_limit(1)
        .build()
        .is_err());

      let limited = ProfilerBuilder::from_env()
        .with_streams(&[ProfileStream::Application])
        .with_segment_byte_limit(1)
        .build()
        .unwrap();
      let recording = limited.start().unwrap();
      profiling::marker!("limited");
      let message = recording.stop().unwrap().wait().unwrap_err().to_string();
      assert!(
        message.contains("segment byte limit 1")
          && message.contains("No segment saved")
      );

      let view = limited.snapshot().unwrap();
      assert_eq!(view.dropped(ProfileStream::Application), 1);
      assert_eq!(view.continuous_output().unwrap().unsaved, 1);

      let profiler = ProfilerBuilder::from_env()
        .with_streams(&[ProfileStream::Application])
        .with_limits(RecordingLimits {
          threads: 1,
          capacity: 64,
          max_events: 2,
        })
        .build()
        .unwrap();
      assert_eq!(profiler.mode(), CaptureMode::Continuous);

      let recording = profiler.start().unwrap();
      assert!(recording.save_recent().is_err());
      for value in 1..=7 {
        profiling::counter!("game.items", value);
      }
      let directory = recording.stop().unwrap().wait().unwrap();
      assert!(!directory.join("trace.json").exists());

      let reader = profiling::SessionReader::open(&directory).unwrap();
      let output = reader.snapshot().continuous_output().unwrap();
      assert_eq!(
        profiler.snapshot().unwrap().continuous_output(),
        Some(output)
      );
      assert_eq!((output.segments, output.records, output.dropped), (4, 7, 0));
      assert!(output.bytes > 0);

      let recovery = profiling::SessionReader::recover(&directory).unwrap();
      assert_eq!(recovery.session_id(), reader.snapshot().session_id());
      assert_eq!(recovery.issues().count(), 0);
      assert!(recovery.last_saved().is_some());
      assert!(!recovery.frame(1).unwrap().detail_available);
      assert_eq!(
        reader
          .snapshot()
          .counter("game.items", profiling::SnapshotWindow::Cumulative)
          .unwrap()
          .samples,
        7
      );

      fs::remove_dir_all(directory.parent().unwrap()).unwrap();
      return;
    }
    "rolling" => {
      let output =
        PathBuf::from(std::env::var_os("LAMBDA_PROFILE_DIR").unwrap());
      let profiler = ProfilerBuilder::from_env().build().unwrap();
      assert_eq!(profiler.mode(), CaptureMode::Rolling);
      assert!(profiler.save_recent().is_err());

      let recording = profiler.start().unwrap();
      let other = ProfilerBuilder::new()
        .with_mode(CaptureMode::Rolling)
        .build()
        .unwrap();
      assert!(other.save_recent().is_err());

      profiling::marker!("first");
      let path = profiler.clone().save_recent().unwrap().wait().unwrap();
      let trace: serde_json::Value =
        serde_json::from_slice(&fs::read(path.join("trace.json")).unwrap())
          .unwrap();
      assert_eq!(trace["lambda"]["window"]["actual_start_ns"], 0);
      assert!(
        trace["lambda"]["window"]["requested_start_ns"]
          .as_i64()
          .unwrap()
          < 0
      );

      assert!(matches!(other.start(), Err(ProfilerError::Busy)));
      profiling::marker!("second");
      let last = recording.save_recent().unwrap();
      let directory = recording.stop().unwrap().wait().unwrap();
      assert!(last.is_finished());
      assert_ne!(path, last.wait().unwrap());
      assert!(directory.join("summary.json").is_file());
      assert!(profiler.save_recent().is_err());

      fs::remove_dir_all(output).unwrap();
      return;
    }
    "manual" | "failure" | "override" => {
      let mut builder = ProfilerBuilder::from_env();
      let output = if case == "override" {
        builder = builder
          .with_mode(CaptureMode::Manual)
          .with_output_directory(&root);
        root.clone()
      } else {
        PathBuf::from(std::env::var_os("LAMBDA_PROFILE_DIR").unwrap())
      };
      let profiler = builder.build().unwrap();
      assert_eq!(profiler.mode(), CaptureMode::Manual);
      assert!(!output.exists());
      start_runtime(Launch {
        profiler,
        fail: case == "failure",
      });
      check_sessions(&output);
      fs::remove_dir_all(output).unwrap();
      return;
    }
    "empty-directory" => invalid_settings(&root, "LAMBDA_PROFILE_DIR"),
    _ => invalid_settings(&root, "LAMBDA_PROFILE"),
  }

  fs::remove_dir_all(root).unwrap();
}

/// Detail requires a compiled and selected standard stream. An empty
/// second selection restores standard measurements.
#[test]
fn detail_selection_checks_the_enabled_streams() {
  let requested =
    || ProfilerBuilder::new().with_detail(&[ProfileStream::Runtime]);

  assert!(requested()
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());
  assert!(requested().with_detail(&[]).build().is_ok());
  assert_eq!(
    requested().build().is_ok(),
    cfg!(feature = "profiling-runtime-detail")
  );

  let physics =
    || ProfilerBuilder::new().with_detail(&[ProfileStream::Physics]);
  assert_eq!(
    physics().build().is_ok(),
    cfg!(all(
      feature = "physics-2d",
      feature = "profiling-physics-detail"
    ))
  );
  assert!(physics()
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());

  let audio = || ProfilerBuilder::new().with_detail(&[ProfileStream::Audio]);
  assert_eq!(
    audio().build().is_ok(),
    cfg!(all(
      feature = "profiling-audio-detail",
      feature = "audio-playback"
    ))
  );
  assert!(audio()
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());

  let draws = || ProfilerBuilder::new().with_detail(&[ProfileStream::Gpu]);
  assert_eq!(
    draws().build().is_ok(),
    cfg!(feature = "profiling-gpu-detail")
  );
  assert!(draws()
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());
  assert_eq!(
    draws().with_gpu_timestamps(false).build().is_ok(),
    cfg!(feature = "profiling-gpu-detail")
  );

  let render = || ProfilerBuilder::new().with_detail(&[ProfileStream::Render]);
  assert_eq!(
    render().build().is_ok(),
    cfg!(feature = "profiling-render-detail")
  );
  assert!(render()
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());
  assert_eq!(
    ProfilerBuilder::new()
      .with_detail(&[ProfileStream::Render, ProfileStream::Runtime])
      .build()
      .is_ok(),
    cfg!(all(
      feature = "profiling-render-detail",
      feature = "profiling-runtime-detail"
    ))
  );

  assert!(ProfilerBuilder::new()
    .with_detail(&[ProfileStream::Application])
    .build()
    .is_err());
}

/// Keep launch configuration independent of the test runner and its siblings.
#[test]
fn launch_configuration() {
  if let Ok(case) = std::env::var(CASE) {
    exercise(&case);
    return;
  }

  for (case, policy) in [
    ("default", None),
    ("off", Some("off")),
    ("manual", Some("manual")),
    ("failure", Some("manual")),
    ("override", Some("broken")),
    ("invalid", Some("broken")),
    ("empty-directory", Some("manual")),
    ("rolling", Some("rolling")),
    ("automatic", Some("automatic")),
    ("continuous", Some("continuous")),
  ] {
    let root = std::env::temp_dir()
      .join(format!("lambda-env-{}-{case}", std::process::id()));
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
      .args([
        "--exact",
        "profiling::launch::launch_configuration",
        "--nocapture",
      ])
      .env_remove("LAMBDA_PROFILE")
      .env("LAMBDA_PROFILE_DIR", &root)
      .env(CASE, case);
    if let Some(value) = policy {
      command.env("LAMBDA_PROFILE", value);
    }
    if matches!(case, "empty-directory" | "override") {
      command.env("LAMBDA_PROFILE_DIR", "");
    }
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      output.status.success() && stdout.contains("1 passed"),
      "{case} launch failed: {stdout} {stderr}"
    );
    assert!(!root.exists());
  }
}

/// Diagnostics are optional even when all recording features are compiled.
#[test]
fn backend_reports_require_render_and_their_own_feature() {
  let builder = || ProfilerBuilder::new().with_render_error_tracking(true);
  assert_eq!(
    builder().build().is_ok(),
    cfg!(feature = "profiling-render-errors")
  );
  assert!(builder()
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());
  assert!(builder().with_render_error_tracking(false).build().is_ok());
}

/// Heap instrumentation always requires explicit selection.
#[test]
fn heap_selection_and_feature_must_agree() {
  assert_eq!(
    ProfilerBuilder::new()
      .with_allocation_totals(true)
      .build()
      .is_ok(),
    cfg!(feature = "profiling-allocations")
  );
  assert!(ProfilerBuilder::new()
    .with_allocation_totals(true)
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());
  assert!(ProfilerBuilder::new()
    .with_allocation_totals(false)
    .with_streams(&[ProfileStream::Allocations])
    .build()
    .is_err());
  assert!(ProfilerBuilder::new()
    .with_allocation_totals(false)
    .build()
    .is_ok());
}

/// An application without the wrapper still records its own measurements.
#[cfg(feature = "profiling-allocations")]
#[test]
fn missing_allocator_preserves_application_work() {
  const CHILD: &str = "LAMBDA_TEST_NO_ALLOCATOR";
  if std::env::var_os(CHILD).is_none() {
    let output = Command::new(std::env::current_exe().unwrap())
      .args([
        "--exact",
        "profiling::launch::missing_allocator_preserves_application_work",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .output()
      .unwrap();
    assert!(
      output.status.success()
        && String::from_utf8_lossy(&output.stdout)
          .contains("verified missing allocator"),
      "{output:?}"
    );
    return;
  }

  let directory = std::env::temp_dir()
    .join(format!("lambda-no-allocator-{}", std::process::id()));
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&directory)
    .with_streams(&[
      ProfileStream::Application,
      ProfileStream::Allocations,
      #[cfg(feature = "profiling-allocation-scopes")]
      ProfileStream::AllocationScopes,
      #[cfg(feature = "profiling-allocation-stacks")]
      ProfileStream::AllocationStacks,
    ])
    .build()
    .unwrap();
  assert!(profiler
    .allocator_diagnostic()
    .unwrap()
    .contains("ProfilingAllocator"));

  let recording = profiler.start().unwrap();
  profiling::counter!("test.frames", 12);
  let path = recording.stop().unwrap().wait().unwrap();

  let view = profiler.snapshot().unwrap();
  assert!(view
    .allocation_totals()
    .unwrap_err()
    .to_string()
    .contains("ProfilingAllocator"));
  assert_eq!(
    view
      .coverage(ProfileStream::Allocations)
      .next()
      .unwrap()
      .status,
    profiling::StreamStatus::Unsupported
  );
  assert_eq!(
    view
      .counter("test.frames", profiling::SnapshotWindow::Cumulative)
      .unwrap()
      .value,
    12.0
  );

  let saved: serde_json::Value =
    serde_json::from_reader(fs::File::open(path.join("summary.json")).unwrap())
      .unwrap();

  #[cfg(feature = "profiling-allocation-scopes")]
  {
    assert!(view.allocation_scopes().is_err());
    assert_eq!(saved["allocation_scopes"]["status"], "missing_allocator");
    assert_eq!(
      view
        .coverage(ProfileStream::AllocationScopes)
        .next()
        .unwrap()
        .status,
      profiling::StreamStatus::Unsupported
    );
  }
  #[cfg(feature = "profiling-allocation-stacks")]
  {
    assert_eq!(
      view.allocation_stacks().unwrap().status,
      profiling::AllocationStackStatus::MissingAllocator
    );
    assert_eq!(saved["allocation_stacks"]["status"], "missing_allocator");
    assert_eq!(
      view
        .coverage(ProfileStream::AllocationStacks)
        .next()
        .unwrap()
        .status,
      profiling::StreamStatus::Unsupported
    );
  }

  assert_eq!(saved["heap"]["status"], "missing_allocator");
  assert!(saved["heap"].get("allocations").is_none());

  let disabled = ProfilerBuilder::new()
    .with_output_directory(&directory)
    .with_streams(&[ProfileStream::Application])
    .build()
    .unwrap();
  disabled.start().unwrap().stop().unwrap().wait().unwrap();
  assert!(disabled
    .snapshot()
    .unwrap()
    .allocation_totals()
    .unwrap()
    .is_none());

  fs::remove_dir_all(directory).unwrap();
  println!("verified missing allocator");
}

/// Reject policy errors before installing any recording state.
#[test]
fn stack_capture_requires_valid_policy_and_selection() {
  use profiling::AllocationStackPolicy;

  let valid = AllocationStackPolicy::default();

  assert_eq!(
    ProfilerBuilder::new()
      .with_allocation_stacks(valid)
      .build()
      .is_ok(),
    cfg!(feature = "profiling-allocation-stacks")
  );
  assert!(ProfilerBuilder::new()
    .with_allocation_stacks(valid)
    .with_streams(&[ProfileStream::Application])
    .build()
    .is_err());

  for policy in [
    AllocationStackPolicy { every: 0, ..valid },
    AllocationStackPolicy { depth: 0, ..valid },
    AllocationStackPolicy { depth: 33, ..valid },
    AllocationStackPolicy {
      capacity: 0,
      ..valid
    },
    AllocationStackPolicy {
      capacity: 257,
      ..valid
    },
    AllocationStackPolicy {
      minimum_bytes: 0,
      ..valid
    },
    AllocationStackPolicy {
      minimum_bytes: 8,
      maximum_bytes: 4,
      ..valid
    },
    AllocationStackPolicy {
      scope: Some(" "),
      ..valid
    },
  ] {
    assert!(matches!(
      ProfilerBuilder::new()
        .with_allocation_stacks(policy)
        .build(),
      Err(ProfilerError::Invalid(_))
    ));
  }
}

/// Never pretend a compiled-out stream was enabled.
#[test]
fn streams_require_individual_features() {
  assert!(matches!(
    ProfilerBuilder::new().with_streams(&[]).build(),
    Err(ProfilerError::Invalid(_))
  ));

  for (stream, compiled) in [
    (ProfileStream::Application, true),
    (
      ProfileStream::AllocationStacks,
      cfg!(feature = "profiling-allocation-stacks"),
    ),
    (
      ProfileStream::AllocationScopes,
      cfg!(feature = "profiling-allocation-scopes"),
    ),
    (
      ProfileStream::Allocations,
      cfg!(feature = "profiling-allocations"),
    ),
    (
      ProfileStream::Resources,
      cfg!(feature = "profiling-resources"),
    ),
    (
      ProfileStream::Audio,
      cfg!(all(
        feature = "profiling-audio",
        any(
          feature = "audio-output-device",
          feature = "audio-sound-buffer-wav",
          feature = "audio-sound-buffer-vorbis"
        )
      )),
    ),
    (
      ProfileStream::Physics,
      cfg!(all(feature = "physics-2d", feature = "profiling-physics")),
    ),
    (ProfileStream::Runtime, cfg!(feature = "profiling-runtime")),
    (ProfileStream::Gpu, cfg!(feature = "profiling-gpu")),
    (ProfileStream::Render, cfg!(feature = "profiling-render")),
  ] {
    assert_eq!(
      ProfilerBuilder::new()
        .with_streams(&[stream])
        .build()
        .is_ok(),
      compiled
    );
  }
}
