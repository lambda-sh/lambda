//! Compare a portable reference after moving it to an independent project.

#![allow(clippy::needless_return)]

use std::{
  fs,
  path::Path,
  process::{
    Command,
    Output,
  },
};

use serde_json::{
  json,
  Value,
};

/// Exercise exit status and diagnostics without inheriting session settings.
fn run(project: &Path, commands: &[&str], expected: i32) -> Output {
  let output = Command::new(env!("CARGO_BIN_EXE_lambda-profile"))
    .current_dir(project)
    .env_remove("LAMBDA_PROFILE_DIR")
    .args(commands)
    .output()
    .unwrap();
  assert_eq!(output.status.code(), Some(expected), "{output:?}");
  return output;
}

/// Change local identifiers and build, keeping the workload and window.
fn fixture(identifier: u64, duration: u64, value: f64) -> Value {
  return json!({
    "version": 1, "session": identifier, "elapsed_ns": 100,
    "metadata": {
      "build": format!("build-{identifier}"), "workload": "level-1",
      "hardware": "gpu-a", "platform": "test", "resolution": [800, 600],
      "mode": "manual", "time_unit": "ns", "streams": ["runtime"],
      "detail": [], "threads": 1, "capacity": 8, "max_events": 16
    },
    "metrics": [
      {"id": identifier, "key": "update", "stream": "runtime",
       "kind": "scope", "unit": "ns", "aggregation": "sum"},
      {"id": 5, "key": "draws", "stream": "runtime", "kind": "counter",
       "unit": "count", "aggregation": "sum"}
    ],
    "scopes": [{"metric": identifier, "count": 1, "inclusive_ns": duration,
      "self_ns": duration}],
    "counters": [{"metric": 5, "samples": 1, "value": value}],
    "coverage": [
      {"stream": "runtime", "start_ns": 0, "end_ns": 100, "status": "complete"}
    ]
  });
}

/// Summary and index are the only necessary local inputs.
fn publish(project: &Path, data: &Value) {
  let directory = project.join(".cache/lambda/profiles/run");
  fs::create_dir_all(&directory).unwrap();
  let index = json!({"version": 1, "session": data["session"], "captures": []});
  fs::write(directory.join("index.json"), index.to_string()).unwrap();
  fs::write(directory.join("summary.json"), data.to_string()).unwrap();
}

/// Verify strict validation distinguishes compatibility from performance.
#[test]
fn comparison_across_projects_is_independent_and_strict() {
  let root =
    std::env::temp_dir().join(format!("lambda-compare-{}", std::process::id()));
  let first = root.join("first");
  let second = root.join("second");
  publish(&first, &fixture(1, 40, 0.0));
  let save = ["baseline", "latest", "--out", "share/reference.json"];
  run(&first, &save, 0);
  let compare = ["compare", "latest", "share/reference.json", "--json"];
  let strict = [
    "compare",
    "latest",
    "share/reference.json",
    "--strict",
    "--json",
  ];
  let result = run(&first, &strict, 0);
  let report: Value = serde_json::from_slice(&result.stdout).unwrap();
  let changes = report["changes"].as_array().unwrap();
  assert!(!changes.is_empty());
  assert!(changes.iter().all(|change| change["change"] == 0.0));
  let reference = fs::read(first.join("share/reference.json")).unwrap();
  run(&first, &save, 1);
  assert_eq!(
    fs::read(first.join("share/reference.json")).unwrap(),
    reference
  );
  fs::create_dir_all(second.join("share")).unwrap();
  fs::write(second.join("share/reference.json"), reference).unwrap();
  fs::remove_dir_all(&first).unwrap();

  let current = fixture(2, 50, 3.0);
  publish(&second, &current);
  let output = run(&second, &strict, 0);
  let report: Value = serde_json::from_slice(&output.stdout).unwrap();
  assert!(report["warnings"].to_string().contains("build"));
  let changes = report["changes"].as_array().unwrap();
  assert!(changes.iter().any(|entry| entry["key"] == "update"
    && entry["change"] == 10.0
    && entry["percent"] == 25.0));
  assert!(changes.iter().any(|entry| entry["key"] == "draws"
    && entry["change"] == 3.0
    && entry["percent"].is_null()));

  for (pointer, value, message) in [
    ("/metadata/workload", json!("level-2"), "workload"),
    ("/metadata/resolution", json!([1024, 768]), "resolution"),
    ("/metadata/hardware", json!("gpu-b"), "hardware"),
    ("/metadata/streams", json!([]), "streams"),
    ("/metrics/1/unit", json!("bytes"), "definition"),
    ("/metrics/1/aggregation", json!("last"), "definition"),
    ("/counters", json!([]), "missing"),
    ("/coverage/0/status", json!("lost"), "coverage"),
    ("/coverage/0/end_ns", json!(50), "coverage"),
    ("/elapsed_ns", json!(120), "window"),
  ] {
    let mut changed = current.clone();
    *changed.pointer_mut(pointer).unwrap() = value;
    publish(&second, &changed);
    for (arguments, code) in [(&compare[..], 0), (&strict[..], 1)] {
      let output = run(&second, arguments, code);
      let report: Value = serde_json::from_slice(&output.stdout).unwrap();
      assert!(report["errors"].to_string().contains(message), "{report}");
      assert!(String::from_utf8(output.stderr).unwrap().contains(message));
      if message == "definition" {
        let results = report["changes"].as_array().unwrap();
        assert!(results.iter().any(|row| row["key"] == "update"));
        assert!(!results.iter().any(|row| row["key"] == "draws"));
      }
    }
  }
  let mut unsafe_name = current.clone();
  unsafe_name["metrics"][0]["key"] = json!("/private/local/file");
  publish(&second, &unsafe_name);
  run(&second, &["baseline", "latest", "--out", "unsafe.json"], 1);
  assert!(!second.join("unsafe.json").exists());
  fs::write(second.join("share/reference.json"), "{}").unwrap();
  run(&second, &strict, 1);
  run(&second, &["baseline", "latest", "--out"], 2);
  run(&second, &["compare", "latest"], 2);
  fs::remove_dir_all(root).unwrap();
}
