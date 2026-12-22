//! Exercise the runtime boundary without opening a window in the test runner.

use std::{
  env,
  fs,
  path::Path,
  process::Command,
};

use super::*;
use crate::profiling::{
  counter,
  ManualSession,
  SessionReader,
  SnapshotWindow,
};

/// Distinguish this test's isolated children from the parent test suite.
const CASE: &str = "LAMBDA_TEST_NATIVE_LAUNCH";

/// Read a directory that must contain exactly one published result.
///
/// # Arguments
/// - `root` - Parent of a session or a rolling capture.
///
/// # Returns
/// The only entry in the directory.
///
/// # Panics
/// If publication failed or the launch created duplicate outputs.
fn single(root: &Path) -> std::path::PathBuf {
  let mut entries = fs::read_dir(root).unwrap();
  let path = entries.next().unwrap().unwrap().path();
  assert!(entries.next().is_none());
  return path;
}

/// Check disabled, caller-owned and Lambda-owned launches in isolation.
///
/// # Arguments
/// - `case` - Scenario chosen by the parent process.
/// - `root` - Isolated session directory for this launch.
///
/// # Panics
/// If selection, ownership, publication or recorded samples differ.
fn check_launch(case: &str, root: &Path) {
  match case {
    "unset" | "off" => {
      run(None, |handle| {
        assert!(handle.is_none());
        assert!(!ManualSession::is_reserved());
        return Ok(());
      })
      .unwrap();
      assert!(!root.exists());
      return;
    }
    "invalid" | "bad-detail" => {
      let error = run(None, |_| panic!("entered invalid loop")).unwrap_err();
      assert!(error.contains("LAMBDA_PROFILE"));
      assert!(!root.exists());
      return;
    }
    "explicit" => {
      for mode in [CaptureMode::Off, CaptureMode::Manual] {
        let attached = ProfilerBuilder::new().with_mode(mode).build().unwrap();
        run(Some(attached), |handle| {
          setup();
          assert_eq!(handle.unwrap().mode(), mode);
          assert!(!ManualSession::is_reserved());
          return Ok(());
        })
        .unwrap();
      }
      assert!(!root.exists());
      return;
    }
    "handoff" | "override" => {
      {
        let _scope = RuntimeScope::enter();
        setup();
        assert!(!ManualSession::is_reserved());
      }
      setup();
      assert!(ManualSession::is_reserved());
      counter!("before.runtime", 1);
      let attached = (case == "override").then(|| {
        return ProfilerBuilder::new()
          .with_mode(CaptureMode::Off)
          .build()
          .unwrap();
      });
      run(attached, |handle| {
        setup();
        assert_eq!(active::owns(&handle.unwrap()), case == "handoff");
        counter!("inside.runtime", 1);
        return Ok(());
      })
      .unwrap();
      assert!(!ManualSession::is_reserved());
      let directory = single(root);
      let window = single(&directory.join("captures"));
      let trace = fs::read_to_string(window.join("trace.json")).unwrap();
      assert!(trace.contains("before.runtime"));
      assert_eq!(trace.contains("inside.runtime"), case == "handoff");
      return;
    }
    "owner" => {
      let profiler = ProfilerBuilder::new()
        .with_output_directory(root)
        .build()
        .unwrap();
      let recording = profiler.start().unwrap();
      run(None, |handle| {
        assert!(active::owns(&handle.unwrap()));
        return Ok(());
      })
      .unwrap();
      assert!(active::owns(&profiler));
      counter!("after.runtime", 1);
      recording.stop().unwrap().wait().unwrap();
      let snapshot = SessionReader::open(single(root)).unwrap().snapshot();
      assert!(snapshot
        .counter("after.runtime", SnapshotWindow::Cumulative)
        .is_some());
      return;
    }
    _ => {}
  }

  let result = run(None, |handle| {
    let profiler = handle.unwrap();
    assert!(active::owns(&profiler));
    assert_eq!(
      profiler
        .selection
        .detailed(lambda_profiler::Stream::Runtime),
      case == "detail"
    );
    counter!("during.runtime", 2);
    if case == "failure" {
      return Err("runtime failure".into());
    }
    return Ok(());
  });
  if case == "failure" {
    assert_eq!(result.unwrap_err(), "runtime failure");
  } else {
    result.unwrap();
  }
  assert!(!ManualSession::is_reserved());
  let directory = single(root);
  let snapshot = SessionReader::open(&directory).unwrap().snapshot();
  assert_eq!(snapshot.dropped(ProfileStream::Application), 0);
  assert_eq!(
    snapshot
      .counter("during.runtime", SnapshotWindow::Cumulative)
      .unwrap()
      .value,
    2.0
  );
  match case {
    "rolling" => {
      let window = single(&directory.join("captures"));
      let trace = fs::read_to_string(window.join("trace.json")).unwrap();
      assert!(trace.contains("during.runtime"));
    }
    "automatic" => assert!(!directory.join("captures").exists()),
    "continuous" => {
      // Native resource samples share the segment with the application.
      let summary: serde_json::Value = serde_json::from_slice(
        &fs::read(directory.join("summary.json")).unwrap(),
      )
      .unwrap();
      let samples: u64 = summary["counters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|counter| counter["samples"].as_u64().unwrap())
        .sum();
      let output = snapshot.continuous_output().unwrap();
      assert_eq!(output.records, samples);
      assert_eq!((output.unsaved, output.dropped), (0, 0));
      assert_eq!(
        SessionReader::recover(directory).unwrap().issues().count(),
        0
      );
    }
    _ => assert!(directory.join("trace.json").exists()),
  }
}

/// Verify process-local configuration without mutating the test environment.
#[test]
fn native_launch() {
  if let Ok(case) = env::var(CASE) {
    let root = env::var_os("LAMBDA_PROFILE_DIR").unwrap();
    check_launch(&case, Path::new(&root));
    return;
  }

  for (case, mode, detail) in [
    ("unset", None, Some("ignored")),
    ("off", Some("off"), Some("ignored")),
    ("invalid", Some("typo"), None),
    ("bad-detail", Some("manual"), Some("unknown")),
    ("explicit", Some("typo"), Some("ignored")),
    ("owner", Some("typo"), None),
    ("handoff", Some("rolling"), None),
    ("override", Some("rolling"), None),
    ("failure", Some("manual"), None),
    ("manual", Some("manual"), None),
    ("rolling", Some("rolling"), None),
    #[cfg(feature = "profiling-runtime")]
    ("automatic", Some("automatic"), None),
    #[cfg(feature = "profiling-continuous")]
    ("continuous", Some("continuous"), None),
    #[cfg(feature = "profiling-runtime-detail")]
    ("detail", Some("manual"), Some("runtime")),
  ] {
    let root = env::temp_dir()
      .join(format!("lambda-native-{}-{case}", std::process::id()));
    let mut command = Command::new(env::current_exe().unwrap());
    command
      .args(["--exact", "profiling::native::tests::native_launch"])
      .env(CASE, case)
      .env("LAMBDA_PROFILE_DIR", &root)
      .env_remove("LAMBDA_PROFILE")
      .env_remove("LAMBDA_PROFILE_DETAIL");
    if let Some(mode) = mode {
      command.env("LAMBDA_PROFILE", mode);
    }
    if let Some(detail) = detail {
      command.env("LAMBDA_PROFILE_DETAIL", detail);
    }
    let result = command.output().unwrap();
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(
      result.status.success() && output.contains("1 passed"),
      "{case}: {output} {}",
      String::from_utf8_lossy(&result.stderr)
    );
    if root.exists() {
      fs::remove_dir_all(root).unwrap();
    }
  }
}
