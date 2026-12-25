//! Validate timing comparisons independently of the host clock.

use std::fs;

use serde_json::{
  json,
  Value,
};

use super::comparison::{
  check,
  distributions,
  measurement,
  paired,
};

/// Provides complete metadata for an uninstrumented reference.
///
/// # Arguments
/// - `cold`: True for a single cold subtitle, false for steady scrolling.
///
/// # Returns
/// A synthetic report with one entry per measured interval.
fn reference(cold: bool) -> Value {
  let frames = if cold { 1 } else { 10_000 };
  let samples = vec![json!({"frame_ns": 100, "active_ns": 80}); frames];
  return json!({
    "complete": true,
    "metadata": {
      "workload": if cold {"subtitle"} else {"scroll"},
      "frames": frames,
      "warmup": if cold {0} else {256},
      "visible": if cold {10} else {10_000},
      "hardware": "test adapter",
      "driver": "test version",
      "backend": "test backend",
      "compiler": "test compiler",
      "revision": "reference",
      "inputs": "fixed",
      "presentation": "Immediate",
      "os": "test system",
      "architecture": "test architecture",
      "font_hashes": "pinned",
      "resolution": [2160, 1520],
      "viewport": [1080, 760],
      "pages": 16,
      "max_instances": 65_536,
      "direction": [16, 0, 0],
      "segmentation": "test",
      "graphemes": "test",
      "scale": "1",
      "technique": "auto",
      "probes": {
        "runtime": false, "render": false,
        "gpu": false, "allocations": false
      }
    },
    "samples": samples,
  });
}

/// Rejects local timings even when their length matches a cold reference.
///
/// # Panics
/// Fails if local samples enter a comparison or existing references break.
#[test]
fn comparisons_require_reference_measurements() {
  let mut report = reference(true);
  assert!(measurement(&report, "frame_ns", "median").is_ok());

  report["purpose"] = json!("local");
  assert!(measurement(&report, "frame_ns", "median").is_err());

  report["purpose"] = json!("baseline");
  assert!(measurement(&report, "frame_ns", "median").is_ok());
  report["metadata"]["workload"] = json!("resize");
  assert!(measurement(&report, "frame_ns", "median").is_err());
}

/// A regular two-percent hitch leaves the median unchanged and moves p99.
///
/// # Panics
/// Panics if a hitch is hidden or an incomplete run yields a percentile.
#[test]
fn every_fiftieth_scroll_frame_changes_only_tail_percentiles() {
  let mut report = reference(false);
  for row in report["samples"]
    .as_array_mut()
    .unwrap()
    .iter_mut()
    .skip(49)
    .step_by(50)
  {
    row["frame_ns"] = json!(150);
  }
  let values = distributions(report["samples"].as_array().unwrap());
  assert_eq!(values["frame_ns"]["median"], 100);
  assert_eq!(values["frame_ns"]["p95"], 100);
  assert_eq!(values["frame_ns"]["worst_frame"], 50);
  assert_eq!(measurement(&report, "frame_ns", "p99").unwrap().1, 150);
  report["samples"][9999]["frame_ns"] = Value::Null;
  assert!(measurement(&report, "frame_ns", "median").is_err());
  report["complete"] = json!(false);
  assert!(measurement(&report, "active_ns", "p95").is_err());
}

/// Incomplete device coverage and allocation runs cannot supply GPU timings.
///
/// # Panics
/// Panics if a missing duration, unknown probe or allocation build passes.
#[test]
fn requires_complete_coverage_for_the_selected_metric() {
  let mut report = reference(true);
  report["metadata"]["probes"]["gpu"] = json!(true);
  report["samples"][0]["gpu_status"] = json!("unsupported");
  assert!(measurement(&report, "gpu_ns", "median").is_err());
  report["samples"][0]["gpu_ns"] = json!(0);
  assert!(measurement(&report, "gpu_ns", "median").is_err());
  report["metadata"]["probes"]["allocations"] = json!(true);
  assert!(measurement(&report, "frame_ns", "p95").is_err());
  report["metadata"]["probes"]["allocations"] = Value::Null;
  assert!(measurement(&report, "frame_ns", "p95").is_err());
}

/// Requires enough matched pairs and uses absolute limits at zero.
///
/// # Panics
/// Panics if insufficient data, an outlier or mixed units skew the result.
#[test]
fn independent_sets_require_compatible_units_and_enough_pairs() {
  assert!(paired(&[(100, 101); 4], 5.0, 2.0).is_err());
  assert_eq!(paired(&[(0, 3); 5], 5.0, 2.0).unwrap(), (3.0, "ns", true));
  let mut pairs = [(100, 105); 5];
  pairs[0] = (100, 900);
  assert_eq!(paired(&pairs, 5.0, 0.0).unwrap(), (5.0, "percent", false));
  pairs[0] = (0, 1);
  assert!(paired(&pairs, 5.0, 0.0).is_err());
}

/// Reads actual report files and requires a second set to confirm a failure.
///
/// # Panics
/// Panics on fixture I/O or an incorrect pass, failure or inconclusive result.
#[test]
fn saved_pairs_separate_confirmed_regressions_from_mismatches() {
  let root =
    std::env::temp_dir().join(format!("text-pairs-{}", std::process::id()));
  fs::create_dir(&root).unwrap();
  let path = root.join("manifest.json");
  let mut manifest = json!({
    "workload":"subtitle",
    "metric":"active_ns",
    "statistic":"p99",
    "tolerance_percent": 5,
    "zero_tolerance_ns": 0,
    "sets": [[], []],
  });
  let original = reference(true);
  let mut candidate = original.clone();
  candidate["metadata"]["revision"] = json!("candidate");
  for index in 0..10 {
    let before = format!("before-{index}");
    let after = format!("after-{index}");
    fs::write(root.join(&before), original.to_string()).unwrap();
    fs::write(root.join(&after), candidate.to_string()).unwrap();
    manifest["sets"][index / 5]
      .as_array_mut()
      .unwrap()
      .push(json!([before, after]));
  }
  fs::write(&path, manifest.to_string()).unwrap();
  check(&path).unwrap();

  candidate["samples"][0]["active_ns"] = json!(100);
  for index in 0..10 {
    fs::write(root.join(format!("after-{index}")), candidate.to_string())
      .unwrap();
    if index == 4 {
      assert!(check(&path).unwrap_err().to_string().contains("disagree"));
    }
  }
  assert!(check(&path).unwrap_err().to_string().contains("confirmed"));
  candidate["metadata"]["driver"] = json!("new version");
  fs::write(root.join("after-2"), candidate.to_string()).unwrap();
  assert!(check(&path).unwrap_err().to_string().contains("mismatched"));
  fs::remove_dir_all(root).unwrap();
}
