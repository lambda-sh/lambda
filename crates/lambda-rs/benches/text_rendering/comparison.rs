//! Compare saved benchmark output outside the measured loop.
//!
//! Record with `--baseline`, then pass `--compare manifest.json`.
//! The manifest names one `workload`,
//! `metric` (for example `frame_ns`), `statistic` (`median`, `p95`, `p99`
//! or `worst`), `tolerance_percent` and `zero_tolerance_ns`. Its `sets`
//! array holds two independent sets of at least five `[reference, candidate]`
//! path pairs. Resolve paths relative to the manifest. Save each run as a
//! separate JSON Lines file and compare one workload at a time.

use std::{
  collections::{
    BTreeMap,
    HashSet,
  },
  error::Error,
  fs::File,
  io::{
    BufRead,
    BufReader,
  },
  path::Path,
};

use serde_json::{
  json,
  Value,
};

use super::driver::{
  BASELINE_INTERVALS,
  BASELINE_WARMUP,
};

/// Summarizes raw nanoseconds without imputing missing operations.
///
/// # Arguments
/// - `samples`: Measured frames in presentation order.
///
/// # Returns
/// Nearest-rank percentiles, sample count and first worst frame for every
/// observed duration. Missing device timings remain absent.
///
/// # Panics
/// Panics if an internally collected distribution has no samples.
pub(super) fn distributions(samples: &[Value]) -> Value {
  let mut series = BTreeMap::<&str, Vec<(u64, usize)>>::new();
  for (index, row) in samples.iter().enumerate() {
    if let Some(fields) = row.as_object() {
      for (key, value) in fields {
        if let Some(time) = value.as_u64().filter(|_| key.ends_with("_ns")) {
          series.entry(key).or_default().push((time, index + 1));
        }
      }
    }
  }
  let mut result = json!({});
  for (key, mut values) in series {
    values.sort_unstable();
    let count = values.len();
    let percentile = |rank: usize| values[(rank * count).div_ceil(100) - 1].0;
    let worst = percentile(100);
    let first = values.partition_point(|&(value, _)| value < worst);
    result[key] = json!({
      "count": count,
      "median": percentile(50),
      "p95": percentile(95),
      "p99": percentile(99),
      "worst": worst,
      "worst_frame": values[first].1,
    });
  }
  return result;
}

/// Verifies one report and removes only the fields that differ per run.
///
/// # Arguments
/// - `report`: One complete JSON Lines entry.
/// - `metric`: Required duration in nanoseconds.
/// - `statistic`: Selected percentile or maximum.
///
/// # Returns
/// Comparable settings and the requested duration reconstructed from samples.
///
/// # Errors
/// Reports local runs, incomplete hardware identity, missing observations,
/// incorrect sample counts or allocation recordings offered as timing runs.
pub(super) fn measurement(
  report: &Value,
  metric: &str,
  statistic: &str,
) -> Result<(Value, u64), String> {
  // Older recordings lack a purpose. Their original length checks still
  // apply. The cold subtitle has the same length in both modes.
  if let Some(purpose) = report.get("purpose") {
    if purpose != "baseline" {
      return Err("comparison requires a --baseline recording".into());
    }
  }
  let mut settings = report["metadata"].clone();
  let rows = report["samples"].as_array().ok_or("missing samples")?;
  let (warmup, frames) = if settings["workload"] == "subtitle" {
    (0, 1)
  } else {
    (BASELINE_WARMUP, BASELINE_INTERVALS)
  };
  if report["complete"] != true
    || rows.len() != frames
    || settings["frames"] != frames
    || settings["warmup"] != warmup
    || !matches!(statistic, "median" | "p95" | "p99" | "worst")
  {
    return Err("incomplete benchmark or invalid statistic".into());
  }
  for field in [
    "hardware",
    "driver",
    "backend",
    "compiler",
    "revision",
    "workload",
    "inputs",
    "presentation",
    "os",
    "architecture",
    "font_hashes",
  ] {
    if settings[field]
      .as_str()
      .is_none_or(|value| value.trim().is_empty())
    {
      return Err(format!("missing {field}"));
    }
  }
  for field in [
    "resolution",
    "viewport",
    "pages",
    "scale",
    "technique",
    "probes",
    "visible",
    "max_instances",
    "direction",
    "segmentation",
    "graphemes",
  ] {
    if settings[field].is_null() {
      return Err(format!("missing {field}"));
    }
  }
  for stream in ["allocations", "gpu", "runtime", "render"] {
    if !settings["probes"][stream].is_boolean() {
      return Err(format!("missing {stream} probe configuration"));
    }
  }
  let workload = super::workload::CASES
    .iter()
    .find(|(name, _)| settings["workload"] == *name)
    .ok_or("unrecognized recording")?
    .1;
  if settings["visible"] != workload.visible() {
    return Err("incorrect visible glyph count".into());
  }
  if settings["probes"]["allocations"] == true {
    return Err(
      "allocation recordings are separate from timing comparisons".into(),
    );
  }
  if settings["probes"]["render"] == true {
    let runtime = settings["probes"]["runtime"] == true;
    let pages = settings["pages"].as_u64().ok_or("missing pages")?;
    for (index, row) in rows.iter().enumerate() {
      super::report::verify_recording(
        row, workload, index, pages, runtime, warmup,
      )?;
    }
  }
  if metric == "gpu_ns"
    && (settings["probes"]["gpu"] != true
      || rows.iter().any(|row| {
        row["gpu_status"] != "measured"
          || row["gpu_ns"].as_u64().unwrap_or(0) == 0
      }))
  {
    return Err("incomplete device timing".into());
  }
  let required = match metric {
    "retry_ns" | "rejection_ns" if settings["workload"] == "pressure" => {
      (0..frames).filter(|frame| frame % 32 == 3).count()
    }
    "render.text.rasterize_ns" => rows
      .iter()
      .filter(|row| {
        row["render.text.misses"]
          .as_u64()
          .is_some_and(|count| count > 0)
      })
      .count(),
    _ => frames,
  };
  let summary = distributions(rows);
  if required == 0 || summary[metric]["count"] != required {
    return Err(format!("incomplete {metric} distribution"));
  }
  let value = summary[metric][statistic]
    .as_u64()
    .ok_or("missing statistic")?;
  let metadata = settings.as_object_mut().ok_or("invalid metadata")?;
  metadata.remove("revision");
  metadata.remove("session");
  return Ok((settings, value));
}

/// Loads one workload from a saved single-case or suite run.
///
/// # Arguments
/// - `path`: JSON Lines file containing complete reports.
/// - `manifest`: Measurement and workload selection.
///
/// # Returns
/// The selected report, with its full sample order.
///
/// # Errors
/// Rejects unreadable files, malformed JSON and missing or duplicate cases.
fn load(path: &Path, manifest: &Value) -> Result<Value, Box<dyn Error>> {
  let mut found = None;
  for line in BufReader::new(File::open(path)?).lines() {
    let report: Value = serde_json::from_str(&line?)?;
    if report["metadata"]["workload"] == manifest["workload"]
      && found.replace(report).is_some()
    {
      return Err("duplicate workload".into());
    }
  }
  return found
    .ok_or_else(|| format!("missing workload in {}", path.display()).into());
}

/// Calculates the median slowdown within one independent set.
///
/// # Arguments
/// - `pairs`: Reference and candidate durations in nanoseconds.
/// - `relative`: Maximum percentage increase for a nonzero reference.
/// - `absolute`: Maximum increase in nanoseconds for a zero reference.
///
/// # Returns
/// The median change, unit and whether it exceeds the selected tolerance.
///
/// # Errors
/// Rejects small groups, invalid tolerances and incompatible units.
pub(super) fn paired(
  pairs: &[(u64, u64)],
  relative: f64,
  absolute: f64,
) -> Result<(f64, &'static str, bool), String> {
  if pairs.len() < 5
    || !relative.is_finite()
    || relative < 0.0
    || !absolute.is_finite()
    || absolute < 0.0
  {
    return Err("need five pairs and finite nonnegative thresholds".into());
  }
  let zero = pairs.iter().all(|(reference, _)| *reference == 0);
  let mut changes = Vec::with_capacity(pairs.len());
  for &(reference, candidate) in pairs {
    if zero {
      changes.push(candidate as f64);
    } else if reference == 0 {
      return Err("cannot mix relative and absolute changes in one set".into());
    } else {
      changes
        .push(100.0 * (candidate as f64 - reference as f64) / reference as f64);
    }
  }
  changes.sort_unstable_by(f64::total_cmp);
  let middle = changes.len() / 2;
  let median = (changes[(changes.len() - 1) / 2] + changes[middle]) * 0.5;
  let (unit, limit) = if zero {
    ("ns", absolute)
  } else {
    ("percent", relative)
  };
  return Ok((median, unit, median > limit));
}

/// Checks two sets of matched pairs using explicit workload tolerances.
///
/// # Arguments
/// - `path`: Comparison manifest with local filenames and limits.
///
/// # Returns
/// Success for two confirmed passes, with the comparison on standard output.
///
/// # Errors
/// Returns a regression for two overruns. Conflicting results, missing
/// observations and incompatible settings are inconclusive.
pub(super) fn check(path: &Path) -> Result<(), Box<dyn Error>> {
  let manifest: Value = serde_json::from_reader(File::open(path)?)?;
  let directory = path.parent().ok_or("missing manifest directory")?;
  let metric = manifest["metric"].as_str().ok_or("missing metric")?;
  let statistic = manifest["statistic"].as_str().ok_or("missing statistic")?;
  let relative = manifest["tolerance_percent"]
    .as_f64()
    .ok_or("missing percentage limit")?;
  let absolute = manifest["zero_tolerance_ns"]
    .as_f64()
    .ok_or("missing zero limit")?;
  let sets = manifest["sets"]
    .as_array()
    .filter(|sets| sets.len() == 2)
    .ok_or("need two sets")?;
  let mut seen = HashSet::new();
  let mut settings = None;
  let mut results = Vec::new();
  let mut revisions = [None, None];
  for set in sets {
    let mut pairs = Vec::new();
    for pair in set.as_array().ok_or("invalid set")? {
      let paths = pair
        .as_array()
        .filter(|paths| paths.len() == 2)
        .ok_or("invalid pair")?;
      let mut values = [0; 2];
      for ((slot, filename), revision) in
        values.iter_mut().zip(paths).zip(&mut revisions)
      {
        let file = directory
          .join(filename.as_str().ok_or("missing file")?)
          .canonicalize()?;
        if !seen.insert(file.clone()) {
          return Err("reused measurement".into());
        }
        let report = load(&file, &manifest)?;
        let (profile, value) = measurement(&report, metric, statistic)?;
        let build = &report["metadata"]["revision"];
        if revision.get_or_insert_with(|| build.clone()) != build {
          return Err(
            "inconclusive comparison: revisions changed within sets".into(),
          );
        }
        if *settings.get_or_insert_with(|| profile.clone()) != profile {
          return Err("inconclusive comparison: mismatched settings".into());
        }
        *slot = value;
      }
      pairs.push((values[0], values[1]));
    }
    results.push(paired(&pairs, relative, absolute)?);
  }
  let [first, second] = results.as_slice() else {
    return Err("incomplete comparison".into());
  };
  if first.1 != second.1 || first.2 != second.2 {
    return Err("inconclusive comparison: independent runs disagree".into());
  }
  let result = json!({
    "metric": metric, "statistic": statistic,
    "median_changes": [first.0, second.0], "unit": first.1,
    "regression": first.2,
  });
  println!("{result}");
  if first.2 {
    return Err(format!("confirmed {metric} {statistic} regression").into());
  }
  return Ok(());
}
