//! Reopen the profiler demo's manual capture in an independent reader.
//!
//! Run `cargo run -p lambda-demos-profiler --bin profiler` with
//! `--features lambda-rs/profiling-runtime -- --capture --frames 6`.
//! Pass the printed session directory to
//! `cargo run -p lambda-rs-profiler --example verify_component_trace --`.
//! Append `--fail-first-update` to both commands to test the error path.

#![allow(clippy::needless_return)]

use std::{
  env,
  error::Error,
  fs::File,
  path::PathBuf,
};

use lambda_profiler::Summary;
use serde_json::Value;

/// Check the first successful frame and the optional failed update using
/// only persisted data. The trace uses microseconds, the summary nanoseconds.
///
/// # Returns
/// Success when the saved events match the requested update scenario.
///
/// # Errors
/// Reports invalid arguments, unreadable files, missing events or incorrect
/// frame and scope relationships.
fn main() -> Result<(), Box<dyn Error>> {
  let mut arguments = env::args_os().skip(1);
  let directory =
    PathBuf::from(arguments.next().ok_or("provide a session directory")?);
  let failed = arguments.any(|argument| argument == "--fail-first-update");

  let summary = Summary::read(File::open(directory.join("summary.json"))?)?;
  let trace: Value =
    serde_json::from_reader(File::open(directory.join("trace.json"))?)?;
  if trace["lambda"]["session"] != summary.session.0
    || !summary.gaps.is_empty()
    || trace["lambda"]["gaps"] != serde_json::json!([])
  {
    return Err("mismatched session or incomplete recording".into());
  }

  let events = trace["traceEvents"].as_array().ok_or("missing events")?;
  let find = |frame: u64, name: &str| {
    return events.iter().find(|event| {
      event["lambda"]["frame"] == frame && event["name"] == name
    });
  };

  // Captures saved before the demo split used the original probe names.
  let prefix = if summary
    .metrics
    .iter()
    .any(|metric| metric.key == "minimal.simulation")
  {
    "minimal"
  } else {
    "profiler"
  };
  let simulation = format!("{prefix}.simulation");
  if failed
    && (find(1, &format!("{prefix}.update_failed")).is_none()
      || find(1, "runtime.component.update").is_none()
      || find(1, "runtime.component.render").is_some())
  {
    return Err("failed update did not skip render preparation".into());
  }
  let frame = if failed { 2 } else { 1 };

  let work = find(frame, "runtime.frame_work").ok_or("missing frame")?;
  let update =
    find(frame, "runtime.component.update").ok_or("missing update")?;
  let render =
    find(frame, "runtime.component.render").ok_or("missing render")?;
  let child = find(frame, &simulation).ok_or("missing child")?;
  let counter =
    find(frame, &format!("{prefix}.steps")).ok_or("missing counter")?;
  let marker =
    find(frame, &format!("{prefix}.catch_up")).ok_or("missing marker")?;

  if update["lambda"]["component"] != 1
    || render["lambda"]["component"] != 1
    || child["lambda"]["component"] != 1
    || update["lambda"]["parent"] != work["lambda"]["scope"]
    || render["lambda"]["parent"] != work["lambda"]["scope"]
    || child["lambda"]["parent"] != update["lambda"]["scope"]
    || counter["ph"] != "C"
    || counter["args"]["value"] != 4.0
    || marker["ph"] != "I"
  {
    return Err("component attribution or application probes disagree".into());
  }

  for name in [
    "runtime.frame_work",
    "runtime.component.update",
    "runtime.component.render",
    &simulation,
  ] {
    let metric = summary
      .metrics
      .iter()
      .find(|metric| metric.key == name)
      .ok_or("scope absent from dictionary")?;
    let total = summary
      .scopes
      .iter()
      .find(|total| total.metric == metric.id)
      .ok_or("scope absent from summary")?;
    let mut count = 0;
    let mut nanoseconds = 0;
    for event in events.iter().filter(|event| event["name"] == name) {
      count += 1;
      nanoseconds += (event["dur"].as_f64().ok_or("missing duration")? * 1000.0)
        .round() as u64;
    }
    if total.count != count || total.inclusive_ns != nanoseconds {
      return Err(format!("summary disagrees with trace for {name}").into());
    }
  }

  println!(
    "Verified session {}, frame {frame}, component 1, {} events",
    summary.session.0,
    events.len()
  );
  return Ok(());
}
