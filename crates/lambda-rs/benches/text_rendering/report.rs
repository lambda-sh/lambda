//! Validate a manual recording once, after the native runtime has stopped.

use std::{
  error::Error,
  fs::File,
  path::Path,
};

use serde_json::{
  json,
  Value,
};

use super::{
  driver::PASS,
  workload::{
    Timings,
    Workload,
  },
};

/// Adds an observation to the named frame total.
///
/// # Arguments
/// - `row`: Output fields for one measured update.
/// - `name`: Stable counter or phase identifier.
/// - `value`: Nonnegative count, byte size or elapsed nanoseconds.
///
/// # Returns
/// Success after summing observations or preserving a memory maximum.
///
/// # Errors
/// Rejects arithmetic overflow in an invalid recording.
fn observe(row: &mut Value, name: &str, value: u64) -> Result<(), String> {
  let current = row[name].as_u64().unwrap_or_default();
  let total = if matches!(
    name,
    "render.text.atlas_bytes" | "render.text.scratch_bytes"
  ) {
    current.max(value)
  } else {
    current
      .checked_add(value)
      .ok_or("overflow in frame totals")?
  };
  row[name] = json!(total);
  return Ok(());
}

/// Predicts a miss using the last two distinct successful page requests.
///
/// # Arguments
/// - `warmup` - Frames priming the two-page cache before numbering restarts.
/// - `index` - Measured frame, starting at zero.
///
/// # Returns
/// One when the requested size requires replacement, zero for a hit.
/// The rejected request leaves the order unchanged and retries the prior size.
fn pressure_miss(warmup: usize, index: usize) -> u64 {
  let requested = |frame: usize| {
    let retry = frame % 32 == 3;
    return (frame - usize::from(retry)) % 3;
  };
  let mut history = (0..index).rev().chain((0..warmup).rev()).map(requested);
  let recent = history.next();
  let older = history.find(|size| Some(*size) != recent);
  let current = Some(requested(index));
  return u64::from(current != recent && current != older);
}

/// Checks a measured frame against the work done by its pinned fixture.
///
/// # Arguments
/// - `row`: Frame totals and independent measurements.
/// - `workload`: Selected text operation.
/// - `index`: Zero-based measured frame index.
/// - `pages`: Shared atlas limit in MiB.
/// - `warmup`: Number of priming frames before measurement.
///
/// # Returns
/// Success when the expected visible work and cache behavior agree.
///
/// # Errors
/// Reports the first missing observation or violated work limit.
pub(super) fn verify(
  row: &Value,
  workload: Workload,
  index: usize,
  pages: u64,
  warmup: usize,
) -> Result<(), String> {
  return verify_recording(
    row,
    workload,
    index,
    pages,
    cfg!(feature = "profiling-runtime"),
    warmup,
  );
}

/// Interprets a saved frame using its own probe selection.
///
/// # Arguments
/// - `row`: Per-frame observations.
/// - `workload`: Fixture that produced the observations.
/// - `index`: Zero-based position in the measured run.
/// - `pages`: Limit in one-MiB pages.
/// - `runtime`: True when the original build recorded presentations.
/// - `warmup`: Number of priming frames in the saved run.
///
/// # Returns
/// Success if the frame reached the expected presentation and work counts.
///
/// # Errors
/// Reports missing observations or violated work limits.
pub(super) fn verify_recording(
  row: &Value,
  workload: Workload,
  index: usize,
  pages: u64,
  runtime: bool,
  warmup: usize,
) -> Result<(), String> {
  let check = |name: &str, expected: u64| {
    if row[name].as_u64() != Some(expected) {
      return Err(format!(
        "frame {index} expected {name}={expected}, got {}",
        row[name]
      ));
    }
    return Ok(());
  };
  let rejected = workload == Workload::Pressure && index % 32 == 3;
  let instances = workload.visible() as u64;
  for (name, expected) in [
    ("render.encoded_instances", instances),
    ("render.encoded_draws", 1),
    ("render.instances", instances),
    ("render.draws", 1),
    ("render.skipped", 0),
    ("render.rejected", 0),
    ("render.failed_lists", u64::from(rejected)),
    ("render.text.instance_bytes", instances * 60),
    ("prepare_count", 1 + u64::from(rejected)),
    ("render.acquire_attempts", 1 + u64::from(rejected)),
  ] {
    check(name, expected)?;
  }
  if runtime {
    check("runtime.presentations", 1)?;
  }
  if row["render.text.layouts"].as_u64().unwrap_or(0)
    != workload.builds() as u64
  {
    return Err(format!("frame {index} unexpected layout builds"));
  }
  let resident = row["render.text.atlas_bytes"]
    .as_u64()
    .ok_or("missing atlas peak")?;
  if resident == 0
    || resident > pages * 1024 * 1024
    || row["render.text.scratch_bytes"].as_u64().unwrap_or(0) == 0
  {
    return Err(format!("frame {index} missing or out-of-budget storage"));
  }
  let misses = row["render.text.misses"]
    .as_u64()
    .ok_or("missing cache observations")?;
  let bytes = row["render.text.glyph_bytes"]
    .as_u64()
    .ok_or("missing image traffic")?;
  if (misses == 0) != (bytes == 0) {
    return Err(format!("frame {index} inconsistent glyph transfers"));
  }
  check("render.text.rasterizations", misses)?;
  check("render.text.fields", 0)?;
  for (scope, expected) in [
    ("render.text.prepare_ns", true),
    ("render.text.transfer_ns", true),
    ("render.text.place_ns", true),
    ("text.layout_ns", workload.builds() > 0),
    ("render.text.rasterize_ns", misses > 0),
  ] {
    if row[scope].is_u64() != expected {
      return Err(format!("frame {index} unexpected coverage for {scope}"));
    }
  }
  match workload {
    Workload::Subtitle => {
      if misses != 10 {
        return Err(
          "cold subtitle must generate ten distinct glyph images".into(),
        );
      }
    }
    Workload::Pressure => {
      check("render.text.atlas_bytes", 2 * 1024 * 1024)?;
      let expected = pressure_miss(warmup, index);
      check("render.text.misses", expected)?;
      check("render.text.evictions", expected)?;
    }
    _ => {
      check(
        "render.text.misses",
        u64::from(workload == Workload::Bitmap && index == 2),
      )?;
      check("render.text.evictions", 0)?;
    }
  }
  return Ok(());
}

/// Extracts exact durations and counts in a single pass over the trace.
///
/// # Arguments
/// - `trace`: Finalized trace for one workload.
/// - `rows`: Independent samples in presentation order, excluding closure.
///
/// # Returns
/// Success when all measured frames are linked to complete trace data.
///
/// # Errors
/// Rejects missing observations, malformed timestamps and device failures.
fn extract(trace: &Value, rows: &mut [Value]) -> Result<(), String> {
  if trace["lambda"]["gaps"] != json!([]) {
    return Err("incomplete profiler coverage".into());
  }
  for item in trace["traceEvents"]
    .as_array()
    .ok_or("missing trace events")?
  {
    let identity = &item["lambda"];
    let Some(index) = identity["frame"]
      .as_u64()
      .and_then(|number| number.checked_sub(1))
    else {
      continue;
    };
    let Some(row) = rows.get_mut(index as usize) else {
      continue;
    };
    let name = item["name"].as_str().ok_or("missing metric")?;
    if item["ph"] == "C"
      && (name.starts_with("render.") || name == "runtime.presentations")
    {
      let value = item["args"]["value"].as_f64().ok_or("invalid counter")?;
      if !value.is_finite() || value < 0.0 || value.fract() != 0.0 {
        return Err(format!("invalid {name}"));
      }
      observe(row, name, value as u64)?;
    } else if item["ph"] == "X"
      && (name.starts_with("render.text.") || name == "text.layout")
    {
      let duration = identity["end_ns"]
        .as_u64()
        .ok_or("missing scope end")?
        .checked_sub(
          identity["start_ns"].as_u64().ok_or("missing scope start")?,
        )
        .ok_or("reversed scope")?;
      observe(row, &format!("{name}_ns"), duration)?;
      if name == "render.text.prepare" {
        observe(row, "prepare_count", 1)?;
      }
    }
  }
  if cfg!(feature = "profiling-gpu") {
    let passes = trace["lambda"]["gpu_passes"]
      .as_array()
      .ok_or("missing GPU pass results")?;
    for pass in passes {
      let frame = pass["frame"]
        .as_u64()
        .and_then(|number| number.checked_sub(1))
        .ok_or("missing device frame")?;
      let Some(row) = rows.get_mut(frame as usize) else {
        continue;
      };
      if pass["label"] != PASS || !row["gpu_status"].is_null() {
        return Err(format!("incorrect pass for frame {frame}"));
      }
      row["gpu_status"] = pass["status"].clone();
      match pass["status"].as_str() {
        Some("measured") => {
          let duration = pass["duration_ns"]
            .as_u64()
            .filter(|time| *time > 0)
            .ok_or("missing device duration")?;
          row["gpu_ns"] = json!(duration);
        }
        Some("unsupported") => row["gpu_ns"] = Value::Null,
        _ => return Err(format!("incomplete device measurement {pass}")),
      }
    }
    if rows.iter().any(|row| row["gpu_status"].is_null()) {
      return Err("missing device observation".into());
    }
  }
  return Ok(());
}

/// Pairs independent durations with exact profiler observations.
///
/// # Arguments
/// - `workload`: Work and visibility expectations.
/// - `timings`: Per-operation durations in measured order.
/// - `intervals`: Independent start-to-start times in nanoseconds.
/// - `directory`: Manual session root or `None` for the compiled-out control.
/// - `pages`: Maximum number of atlas pages.
/// - `warmup`: Number of priming frames actually rendered.
///
/// # Returns
/// A report containing measured frames only.
///
/// # Errors
/// Reports coverage failures and mismatches between expected and actual work.
pub(super) fn samples(
  workload: Workload,
  timings: &[Timings],
  intervals: &[u128],
  directory: Option<&Path>,
  pages: u64,
  warmup: usize,
) -> Result<Value, Box<dyn Error>> {
  if timings.is_empty() || timings.len() != intervals.len() {
    return Err("incomplete independent timings".into());
  }
  let mut rows = timings
    .iter()
    .zip(intervals)
    .map(|(time, interval)| {
      return json!({
        "frame_ns": interval,
        "active_ns": time.active,
        "fonts_ns": time.fonts,
        "layout_ns": time.layout,
        "hit_ns": time.hit,
        "selection_ns": time.selection,
        "paint_ns": time.paint,
        "rejection_ns": time.rejection,
        "retry_ns": time.retry,
      });
    })
    .collect::<Vec<_>>();
  if let Some(directory) = directory {
    let trace: Value = serde_json::from_reader(std::io::BufReader::new(
      File::open(directory.join("trace.json"))?,
    ))?;
    extract(&trace, &mut rows)?;
    for (index, row) in rows.iter().enumerate() {
      verify(row, workload, index, pages, warmup)?;
    }
  } else if cfg!(feature = "profiling-render") {
    return Err("manual recording unavailable".into());
  }
  return Ok(json!({"samples": rows, "complete": true}));
}

/// A gap, truncated duration or unpaired GPU sample prevents comparison.
///
/// # Panics
/// Panics if malformed trace detail reaches a timing distribution.
#[test]
fn dropped_or_incomplete_events_are_rejected() {
  let mut rows = [json!({})];
  let mut trace = json!({
    "lambda": {"gaps": [{"stream": "render"}]},
    "traceEvents": []
  });
  assert!(extract(&trace, &mut rows).is_err());
  trace["lambda"]["gaps"] = json!([]);
  trace["traceEvents"] = json!([{
    "lambda": {"frame": 1, "start_ns": 5, "end_ns": 4},
    "name": "render.text.prepare", "ph": "X"
  }]);
  assert!(extract(&trace, &mut rows).is_err());
  trace["traceEvents"][0]["lambda"]["end_ns"] = json!(12);
  assert_eq!(
    extract(&trace, &mut rows).is_err(),
    cfg!(feature = "profiling-gpu")
  );
  assert_eq!(rows[0]["render.text.prepare_ns"], 7);
}

/// Checks both standard schedules and the reset after a custom warmup.
///
/// # Panics
/// Fails if retries or warmup frames shift any expected eviction.
#[test]
fn models_two_page_pressure_across_the_warmup_boundary() {
  for (warmup, frames, expected) in [(32, 256, 230), (256, 10_000, 9_060)] {
    let misses: u64 =
      (0..frames).map(|index| pressure_miss(warmup, index)).sum();
    assert_eq!(misses, expected);
  }
  assert_eq!(pressure_miss(12, 0), 1);
  assert_eq!(pressure_miss(32, 0), 0);
  assert_eq!(pressure_miss(32, 3), 0);
}
