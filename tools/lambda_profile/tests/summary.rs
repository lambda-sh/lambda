//! Launch the binary against isolated session directories.

#![allow(clippy::needless_return)]

use std::{
  fs::{
    self,
    File,
  },
  path::PathBuf,
  process::{
    Command,
    Output,
  },
  time::{
    Duration,
    UNIX_EPOCH,
  },
};

use lambda_profiler::SessionReader;
use serde_json::{
  json,
  Value,
};

/// Avoid changing the environment or current directory of other tests.
struct Project(PathBuf);

impl Project {
  fn new(name: &str) -> Self {
    let root = std::env::temp_dir()
      .join(format!("lambda-cli-{}-{name}", std::process::id()));
    fs::create_dir(&root).unwrap();
    return Self(root);
  }

  fn run(&self, arguments: &[&str], code: i32) -> Output {
    let result = Command::new(env!("CARGO_BIN_EXE_lambda-profile"))
      .current_dir(&self.0)
      .env("LAMBDA_PROFILE_DIR", &self.0)
      .args(arguments)
      .output()
      .unwrap();
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    return result;
  }

  /// Explicit publication times distinguish completion from start order.
  fn publish(&self, session: u64, seconds: u64) -> PathBuf {
    let directory = self.0.join(session.to_string());
    fs::create_dir(&directory).unwrap();
    let summary = json!({
      "version": 1, "session": session, "elapsed_ns": 300,
      "metrics": [
        {"id": 1, "key": "update", "stream": "runtime", "kind": "scope",
          "unit": "ns", "aggregation": "sum"},
        {"id": 2, "key": "step", "stream": "physics", "kind": "scope",
          "unit": "ns", "aggregation": "sum"},
        {"id": 3, "key": "steps", "stream": "application",
          "kind": "counter", "unit": "count", "aggregation": "last"}
      ],
      "coverage": [
        {"stream": "physics", "start_ns": 0, "end_ns": 300, "status": "lost"}
      ],
      "scopes": [
        {"metric": 1, "count": 1, "inclusive_ns": 240, "self_ns": 40},
        {"metric": 2, "count": 1, "inclusive_ns": 200, "self_ns": 200}
      ],
      "counters": [{"metric": 3, "samples": 1, "value": 4.0}],
      "gaps": [
        {"thread": 1, "stream": "physics", "first": 2, "last": 8, "count": 3}
      ],
      "frames": {"entries": 1, "buckets": [{
        "start_ns": 0, "end_ns": 250, "count": 1, "compacted": false,
        "frequencies": {"250": 1},
        "peak": {"frame": 41, "end_ns": 250, "duration_ns": 250}
      }]},
      "process_memory": {"measure": "resident", "interval_ns": 100,
        "reading": {"status": "sampled", "at_ns": 100, "bytes": 8192}},
      "gpu": {"world": {
        "measured": 1, "total_ns": 77, "disabled": 0, "unsupported": 0,
        "invalid": 0, "exhausted": 0, "lost": 0, "timed_out": 0
      }}
    });
    let path = directory.join("summary.json");
    fs::write(&path, summary.to_string()).unwrap();
    File::options()
      .write(true)
      .open(&path)
      .unwrap()
      .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
      .unwrap();
    return directory;
  }
}

impl Drop for Project {
  fn drop(&mut self) {
    fs::remove_dir_all(&self.0).unwrap();
  }
}

/// Latest must skip a checkpoint without a summary. Only standard output
/// is parsed as JSON, with values compared to the independent reader.
#[test]
fn latest_matches_reader_without_loading_detail() {
  let project = Project::new("latest");
  project.publish(82, 100);
  let path = project.publish(81, 200);
  fs::create_dir(project.0.join("83")).unwrap();
  fs::write(project.0.join("83/index.json"), "{}").unwrap();
  let reader = SessionReader::open(path).unwrap();
  let summary = reader.summary();
  let result = project.run(&["summary", "latest", "--json"], 0);
  let report: Value = serde_json::from_slice(&result.stdout).unwrap();
  assert!(String::from_utf8(result.stderr)
    .unwrap()
    .contains("session 81"));
  assert_eq!(report["session"], json!(summary.session));
  assert_eq!(report["frames"]["peak"], json!(summary.frames.peak()));
  assert_eq!(report["frames"]["p99"]["duration_ns"], 250);
  assert_eq!(report["hot_scopes"][0]["key"], "step");
  assert_eq!(
    report["hot_scopes"][0]["self_ns"],
    summary.scopes[1].self_ns.unwrap()
  );
  assert_eq!(report["hot_scopes"][1]["inclusive_ns"], 240);
  assert_eq!(report["counters"][0]["key"], "steps");
  assert_eq!(report["gpu"], json!(summary.gpu));
  assert_eq!(report["process_memory"], json!(summary.process_memory));
  assert!(report["heap"].is_null());
  assert_eq!(report["coverage"], json!(summary.coverage));
  assert_eq!(report["gaps"], json!(summary.gaps));

  let explicit = project.run(&["summary", "--json", "81"], 0);
  assert_eq!(result.stdout, explicit.stdout);
  let text = project.run(&["summary", "82"], 0);
  let message = String::from_utf8(text.stdout).unwrap();
  for field in ["frame 41", "step", "world", "8192", "lost 3"] {
    assert!(message.contains(field), "{message}");
  }
  assert!(String::from_utf8(text.stderr)
    .unwrap()
    .contains("session 82"));
}

/// Older on-demand sessions omit the startup flag. Default just that field
/// and preserve explicit coverage gaps and unknown absolute balances.
#[test]
fn heap_report_matches_legacy_and_explicit_startup_coverage() {
  let project = Project::new("heap");
  let directory = project.publish(74, 100);
  let path = directory.join("summary.json");
  let mut summary: Value =
    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
  let legacy = json!({
    "status": "measured", "allocations": 2, "zeroed_allocations": 1,
    "reallocations": 0, "frees": 1, "allocated_bytes": 80,
    "freed_bytes": 100, "net_bytes": -20, "skipped": 0,
    "starting_bytes": null, "ending_bytes": null
  });
  for flag in [None, Some(false), Some(true)] {
    summary["heap"] = legacy.clone();
    if let Some(value) = flag {
      summary["heap"]["startup_incomplete"] = json!(value);
    }
    fs::write(&path, summary.to_string()).unwrap();
    let reader = SessionReader::open(&directory).unwrap();
    let output = project.run(&["summary", "74", "--json"], 0);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut expected = legacy.clone();
    expected["startup_incomplete"] = json!(flag.unwrap_or(false));
    assert_eq!(report["heap"], expected);
    assert_eq!(report["heap"], json!(reader.summary().heap));
  }
}

/// Syntax errors have a distinct status from missing or invalid recordings.
/// A malformed published summary must never silently select an older run.
#[test]
fn errors_and_help_use_separate_channels() {
  let project = Project::new("errors");
  for arguments in [
    &[][..],
    &["summary"],
    &["unknown"],
    &["summary", "latest", "extra"],
    &["summary", "latest", "--bad"],
  ] {
    let result = project.run(arguments, 2);
    assert!(result.stdout.is_empty());
    assert!(!result.stderr.is_empty());
  }
  let help = project.run(&["summary", "--help"], 0);
  assert!(String::from_utf8(help.stdout).unwrap().contains("latest"));
  let missing = project.run(&["summary", "latest"], 1);
  assert!(missing.stdout.is_empty());
  assert!(String::from_utf8(missing.stderr)
    .unwrap()
    .contains("no finalized"));
  project.publish(90, 100);
  let invalid = project.publish(91, 200);
  fs::write(invalid.join("summary.json"), "{").unwrap();
  for argument in ["latest", "91", "92"] {
    let result = project.run(&["summary", argument, "--json"], 1);
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8(result.stderr)
      .unwrap()
      .contains("summary.json"));
  }
}
