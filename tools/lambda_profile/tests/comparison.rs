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
///
/// # Arguments
/// - `project` - Working directory containing the isolated session fixture.
/// - `commands` - Subcommand and options to pass to the executable.
/// - `expected` - Required process exit status.
///
/// # Returns
/// Captured process status, standard output and diagnostics.
///
/// # Panics
/// If the command cannot run or the exit status differs.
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
///
/// # Arguments
/// - `identifier` - Session and update metric identifier for this fixture.
/// - `duration` - Inclusive and self time of the update in nanoseconds.
/// - `value` - Aggregate draw counter reading.
///
/// # Returns
/// A synthetic session summary with a fixed comparison workload.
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
///
/// # Arguments
/// - `project` - Temporary project root for the comparison.
/// - `data` - Session summary to publish alongside the fixture index.
///
/// # Panics
/// If the session directory, summary or index cannot be written.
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

/// The renderer prefixes named CPU scopes with render.pass/. Only the
/// reserved separator can survive export and a strict comparison.
#[test]
fn render_pass_keys_survive_without_admitting_paths() {
  let root = std::env::temp_dir()
    .join(format!("lambda-pass-baseline-{}", std::process::id()));
  let mut session = fixture(1, 40, 0.0);
  session["metadata"]["streams"] = json!(["runtime", "render"]);
  session["coverage"] = json!([
    {"stream": "runtime", "start_ns": 0, "end_ns": 100, "status": "complete"},
    {"stream": "render", "start_ns": 0, "end_ns": 100, "status": "complete"}
  ]);

  let keys = ["render.pass/offscreen", "render.pass/surface"];
  session["metrics"][0]["stream"] = json!("render");
  session["metrics"][0]["key"] = json!(keys[0]);

  let mut second = session["metrics"][0].clone();
  second["key"] = json!(keys[1]);
  second["id"] = json!(2);
  session["metrics"].as_array_mut().unwrap().push(second);
  session["scopes"].as_array_mut().unwrap().push(json!({
    "metric": 2, "count": 1, "inclusive_ns": 30, "self_ns": 30
  }));

  publish(&root, &session);

  run(&root, &["baseline", "latest", "--out", "passes.json"], 0);
  let output = run(
    &root,
    &["compare", "latest", "passes.json", "--json", "--strict"],
    0,
  );

  let report: Value = serde_json::from_slice(&output.stdout).unwrap();
  let changes = report["changes"].as_array().unwrap();
  for key in keys {
    for statistic in ["calls", "inclusive", "exclusive"] {
      assert!(changes.iter().any(|row| {
        return row["key"] == key
          && row["statistic"] == statistic
          && row["change"] == 0.0;
      }));
    }
  }
  for name in [
    "render.pass/",
    "render.pass/..",
    "render.pass//private/file",
    "render.pass/../file",
    r"render.pass/C:\private",
    "other/pass",
  ] {
    session["metrics"][0]["key"] = json!(name);
    publish(&root, &session);
    run(&root, &["baseline", "latest", "--out", "unsafe.json"], 1);
    assert!(!root.join("unsafe.json").exists());
  }

  // A user counter or an unrelated stream cannot claim this namespace.
  session["metrics"][0]["key"] = json!(keys[0]);
  for (index, stream, key) in [
    (0_usize, "runtime", keys[0]),
    (1, "render", "render.pass/draws"),
  ] {
    let mut invalid = session.clone();
    invalid["metrics"][index]["stream"] = json!(stream);
    invalid["metrics"][index]["key"] = json!(key);
    publish(&root, &invalid);
    run(&root, &["baseline", "latest", "--out", "unsafe.json"], 1);
    assert!(!root.join("unsafe.json").exists());
  }

  fs::remove_dir_all(root).unwrap();
}
