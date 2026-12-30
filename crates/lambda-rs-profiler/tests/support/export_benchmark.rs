//! Deterministic profiler export workloads shared by both timing targets.

use std::{
  io::{
    self,
    BufRead,
    Write,
  },
  ops::Range,
};

use serde_json::{
  json,
  Value,
};

/// One repeatable workload with a fixed number of selected host events.
pub struct Case {
  /// Selection and device distribution from the benchmark matrix.
  pub kind: String,
  /// Number of selected host events, before carried samples.
  pub events: usize,
  /// Frame link distribution: repeated, unique, or interleaved.
  pub layout: String,
}

impl Case {
  /// Read the driver configuration, defaulting to a small smoke case.
  ///
  /// # Returns
  /// Validated workload configuration.
  ///
  /// # Panics
  /// If any supplied configuration is invalid.
  pub fn from_environment() -> Self {
    let kind = std::env::var("LAMBDA_EXPORT_BENCH_CASE")
      .unwrap_or_else(|_| "modern-sparse".into());
    let events: usize = std::env::var("LAMBDA_EXPORT_BENCH_EVENTS")
      .map(|value| value.parse().unwrap())
      .unwrap_or(1024);
    let layout = std::env::var("LAMBDA_EXPORT_BENCH_LAYOUT")
      .unwrap_or_else(|_| "repeated".into());
    assert!(matches!(
      kind.as_str(),
      "complete-modern"
        | "complete-legacy"
        | "host-only"
        | "modern-sparse"
        | "modern-dense"
        | "mixed"
        | "legacy-only"
        | "unframed"
        | "continuous"
    ));
    assert!((16..=131072).contains(&events) && events.is_power_of_two());
    assert!(matches!(
      layout.as_str(),
      "repeated" | "unique" | "interleaved"
    ));
    return Self {
      kind,
      events,
      layout,
    };
  }

  /// Identify full-session cases.
  ///
  /// # Returns
  /// True when the export covers the entire session.
  pub fn complete(&self) -> bool {
    return self.kind.starts_with("complete-");
  }

  /// Calculate the half-open selection interval.
  ///
  /// # Returns
  /// Session nanosecond range selecting exactly `events` markers.
  pub fn range(&self) -> Range<u64> {
    let start = if self.complete() { 0 } else { 1000 };
    return start..(self.events as u64 + 1) * 1000;
  }

  /// Count the distinct numeric frame links among selected markers.
  ///
  /// # Returns
  /// Number of frames; zero for the unframed case.
  pub fn frames(&self) -> usize {
    return if self.kind == "unframed" {
      0
    } else if self.layout == "repeated" {
      self.events / 16
    } else {
      self.events
    };
  }

  /// Determine the frame link of one selected marker.
  ///
  /// # Arguments
  /// - `index` - Zero-based marker position within the selected range.
  ///
  /// # Returns
  /// Frame identity or `None` for an unframed marker.
  pub fn frame(&self, index: usize) -> Option<u64> {
    if self.frames() == 0 {
      return None;
    }
    let frame = match self.layout.as_str() {
      "repeated" => index / 16,
      "interleaved" => index.wrapping_mul(8191) % self.events,
      _ => index,
    };
    return Some(frame as u64 + 1);
  }

  /// Prepare one marker with a unique ordinal and deterministic timestamp.
  ///
  /// # Arguments
  /// - `index` - Zero-based marker position within the selected range.
  ///
  /// # Returns
  /// Valid Chrome trace marker with matching Lambda frame metadata.
  pub fn event(&self, index: usize) -> Value {
    return json!({"ph": "I", "name": "tick", "tid": 1, "pid": 1,
      "ts": index + 1, "lambda": {"metric": 4, "frame": self.frame(index),
      "ordinal": index + 1}});
  }

  /// Generate GPU records, mixing matching and nonmatching legacy frame IDs.
  ///
  /// # Returns
  /// Collection in submission order; timestamped records include draws.
  pub fn devices(&self) -> Vec<Value> {
    let count = match self.kind.as_str() {
      "host-only" => 0,
      "modern-sparse" => 16,
      "unframed" => 3,
      _ => self.events / 16,
    };
    return (0..count)
      .map(|index| {
        let legacy = match self.kind.as_str() {
          "complete-legacy" | "legacy-only" => true,
          "mixed" => index % 2 == 0,
          "unframed" => index == 0,
          _ => false,
        };
        let matched = if self.kind == "mixed" {
          index % 4 == 0
        } else {
          index % 2 == 0
        };
        let frame = if legacy && matched && self.frames() != 0 {
          1 + index % self.frames()
        } else {
          self.frames() + index + 1
        };
        let mut device = json!({"session": 73, "frame": frame,
        "submission": index + 1, "pass": 1, "label": "world",
        "status": "measured", "duration_ns": 10});
        if !legacy {
          device["submitted_ns"] = json!((index + 1) * 1000);
          if index % 2 == 1 && self.kind != "continuous" {
            device["draw"] = json!(1);
            device["draw_support"] = json!("available");
          }
        }
        return device;
      })
      .collect();
  }

  /// Calculate the expected retained identities independently of the filter.
  ///
  /// # Arguments
  /// - `devices` - Generated device results in submission order.
  ///
  /// # Returns
  /// Retained submission identifiers in original order.
  ///
  /// # Panics
  /// If the generated device identities are malformed.
  pub fn expected(&self, devices: &[Value]) -> Vec<u64> {
    return devices
      .iter()
      .filter(|device| {
        self.complete()
          || device.get("submitted_ns").is_some()
          || device["frame"].as_u64().unwrap() <= self.frames() as u64
      })
      .map(|device| device["submission"].as_u64().unwrap())
      .collect();
  }

  /// Emit actual input sizes for the comparison driver.
  ///
  /// # Arguments
  /// - `devices` - Generated records before filtering.
  ///
  /// # Returns
  /// Workload counts for selected events, linked events, frames and devices.
  ///
  /// # Panics
  /// If the generated device identities are malformed.
  pub fn counts(&self, devices: &[Value]) -> Value {
    return json!({"events": self.events,
      "linked": if self.frames() == 0 { 0 } else { self.events },
      "frames": self.frames(), "devices": devices.len(),
      "legacy": devices.iter().filter(|device| device.get("submitted_ns").is_none()).count(),
      "retained": self.expected(devices).len()});
  }
}

/// Save a byte comparison artifact when the driver requests one.
///
/// # Arguments
/// - `bytes` - Actual untimed output from the production method.
///
/// # Panics
/// If a requested proof file cannot be written.
pub fn save_proof(bytes: &[u8]) {
  if let Some(path) = std::env::var_os("LAMBDA_EXPORT_BENCH_PROOF") {
    std::fs::write(path, bytes).unwrap();
  }
}

/// Run a smoke sample or respond to one timed request at a time from stdin.
///
/// # Arguments
/// - `counts` - Validated workload metadata emitted before measurement.
/// - `measure` - Repeats the normal method and returns summed nanoseconds.
///
/// # Panics
/// If the driver protocol is invalid or output cannot be written.
pub fn run_samples(counts: Value, mut measure: impl FnMut(usize) -> u128) {
  println!("LAMBDA_BENCH_READY {counts}");
  io::stdout().flush().unwrap();
  let mut sample = |repeats: usize| {
    assert!(repeats > 0);
    let elapsed = measure(repeats);
    assert!(elapsed > 0);
    println!(
      "LAMBDA_BENCH_SAMPLE {}",
      json!({"repeats": repeats, "ns": elapsed})
    );
    io::stdout().flush().unwrap();
  };
  if std::env::var_os("LAMBDA_EXPORT_BENCH_WORKER").is_none() {
    for _ in 0..3 {
      sample(1);
    }
    sample(1);
    return;
  }
  for line in io::stdin().lock().lines() {
    let command = line.unwrap();
    if command == "stop" {
      return;
    }
    sample(command.parse().unwrap());
  }
  panic!("benchmark driver disconnected without stopping worker");
}
