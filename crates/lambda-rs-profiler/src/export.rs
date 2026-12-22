//! Half-open Chrome Trace export on the reader side. Keep integer session
//! clocks through selection and convert only the viewer's fields to µs.

mod retention;

use std::{
  collections::{
    BTreeMap,
    BTreeSet,
  },
  io::Write,
  ops::Range,
  path::Path,
};

use serde_json::{
  json,
  Value,
};

use crate::{
  MetricKind,
  ReadError,
  SessionReader,
};

type CounterKey = (u64, u64);

/// Original start time and entry identifier break ties between clipped
/// parents and children. Stable sorting preserves equal-time probes.
struct Selected {
  /// Sort timestamp in session nanoseconds.
  start: u64,
  /// Tie breaker preserving input order for simultaneous events.
  order: u64,
  /// Trace event with its export fields already prepared.
  event: Value,
}

/// Accumulate one export range across potentially overlapping captures.
#[derive(Default)]
struct Window {
  /// Thread metadata indexed by the trace thread identifier.
  names: BTreeMap<u64, Value>,
  /// Latest sample before the range for each counter and its original time.
  carried: BTreeMap<CounterKey, (u64, Value)>,
  /// Counters sampled exactly at the start, which need no carried value.
  at_start: BTreeSet<CounterKey>,
  /// Selected host events awaiting the final chronological sort.
  events: Vec<Selected>,
  /// Device results keyed by submission, pass and optional draw position.
  passes: BTreeMap<(u64, u64, Option<u64>), Value>,
  /// Record identity and occurrence number used to remove overlap duplicates.
  seen: BTreeSet<(String, usize)>,
  /// Whether an overlapping capture still had device work outstanding.
  pending: bool,
  /// Unavailable half-open ranges in session nanoseconds.
  missing: Vec<Range<u64>>,
}

/// Original version-one traces have only floating-point microseconds.
///
/// # Arguments
/// - `value` - Legacy timestamp or duration in microseconds.
///
/// # Returns
/// Rounded nanoseconds, or `None` for an invalid or out-of-range value.
fn legacy_time(value: &Value) -> Option<u64> {
  let nanoseconds = value.as_f64()? * 1000.0;
  if !(0.0..u64::MAX as f64).contains(&nanoseconds) {
    return None;
  }
  return Some(nanoseconds.round() as u64);
}

/// Use the native clock when available. Never repair a reversed span.
///
/// # Arguments
/// - `event` - Trace event to interpret in the session clock.
///
/// # Returns
/// Start and end in nanoseconds, or `None` for missing or invalid timing.
fn times(event: &Value) -> Option<(u64, u64)> {
  let links = &event["lambda"];
  let scope = event["ph"] == "X";
  let field = if scope { "start_ns" } else { "end_ns" };
  let start = links[field]
    .as_u64()
    .or_else(|| legacy_time(&event["ts"]))?;
  let end = if scope {
    links["end_ns"]
      .as_u64()
      .or_else(|| start.checked_add(legacy_time(&event["dur"])?))?
  } else {
    start
  };
  return (end >= start).then_some((start, end));
}

/// Clip one intersecting scope without replacing previously saved boundaries.
///
/// # Arguments
/// - `event` - Chrome event with a Lambda metadata object.
/// - `start` - Available scope start in session nanoseconds.
/// - `end` - Available scope end in session nanoseconds.
/// - `range` - Retained half-open interval in the same clock.
pub(crate) fn clip_scope(
  event: &mut Value,
  start: u64,
  end: u64,
  range: &Range<u64>,
) {
  let begin = start.max(range.start);
  let finish = end.min(range.end);
  event["ts"] = json!(begin as f64 / 1000.0);
  event["dur"] = json!((finish - begin) as f64 / 1000.0);
  let links = &mut event["lambda"];
  links["start_ns"] = json!(begin);
  links["end_ns"] = json!(finish);
  if start < begin {
    links["clipped_start"] = json!(true);
    if links["original_start_ns"].is_null() {
      links["original_start_ns"] = json!(start);
    }
  }
  if end > finish {
    links["clipped_end"] = json!(true);
    if links["original_end_ns"].is_null() {
      links["original_end_ns"] = json!(end);
    }
  }
}

impl Window {
  /// Preserve repeated events from the same capture while removing the
  /// copies in overlapping saves. Segment ordinals distinguish equal probes.
  ///
  /// # Arguments
  /// - `trace` - Decoded capture contributing events to this window.
  /// - `range` - Requested half-open session interval in nanoseconds.
  /// - `path` - Source artifact used to locate malformed records.
  ///
  /// # Returns
  /// Success after merging events and device measurements into the window.
  ///
  /// # Errors
  /// Reports invalid thread or GPU identities, event intervals or counter data.
  fn collect(
    &mut self,
    trace: Value,
    range: &Range<u64>,
    path: &Path,
  ) -> Result<(), ReadError> {
    let mut occurrences = BTreeMap::new();
    for source in trace["traceEvents"].as_array().into_iter().flatten() {
      let thread = source["tid"]
        .as_u64()
        .ok_or_else(|| ReadError::new(path, "invalid thread identity"))?;
      if source["ph"] == "M" {
        if source["name"] == "thread_name" {
          self.names.insert(thread, source.clone());
        }
        continue;
      }

      let (start, end) = times(source)
        .ok_or_else(|| ReadError::new(path, "invalid event interval"))?;
      if start >= range.end {
        continue;
      }

      let counter = source["ph"] == "C";
      if counter {
        let metric = source["lambda"]["metric"]
          .as_u64()
          .ok_or_else(|| ReadError::new(path, "invalid counter"))?;
        let key = (thread, metric);
        if start < range.start {
          if self
            .carried
            .get(&key)
            .is_none_or(|(previous, _)| *previous <= start)
          {
            self.carried.insert(key, (start, source.clone()));
          }
          continue;
        }
        if start == range.start {
          self.at_start.insert(key);
        }
      }

      if start < range.start && end <= range.start {
        continue;
      }
      let scope = source["lambda"]["scope"].as_u64();
      let key = if let Some(identity) = scope {
        format!("scope/{thread}/{identity}")
      } else if let Some(ordinal) = source["lambda"]["ordinal"].as_u64() {
        format!("record/{ordinal}")
      } else {
        source.to_string()
      };

      let count = occurrences.entry(key.clone()).or_insert(0_usize);
      *count += 1;
      if !self.seen.insert((key, *count)) {
        continue;
      }

      let mut event = source.clone();
      if scope.is_some() {
        clip_scope(&mut event, start, end, range);
      }
      self.events.push(Selected {
        start,
        order: scope.unwrap_or(u64::MAX),
        event,
      });
    }

    for pass in ["gpu_passes", "gpu_draws"]
      .into_iter()
      .flat_map(|key| trace["lambda"][key].as_array().into_iter().flatten())
    {
      let key = pass["submission"]
        .as_u64()
        .zip(pass["pass"].as_u64())
        .ok_or_else(|| ReadError::new(path, "invalid GPU identity"))?;
      if pass["submitted_ns"]
        .as_u64()
        .is_none_or(|time| range.contains(&time))
      {
        self
          .passes
          .insert((key.0, key.1, pass["draw"].as_u64()), pass.clone());
      }
    }

    return Ok(());
  }

  /// Resolve older device records by retained frame identity. Carry a
  /// sample only when its track has no replacement at the left edge.
  ///
  /// # Arguments
  /// - `range` - Export interval whose start anchors carried counters, in
  ///   nanoseconds.
  /// - `complete` - Whether the export includes the entire session.
  fn finish(&mut self, range: &Range<u64>, complete: bool) {
    let frames: BTreeSet<_> = self
      .events
      .iter()
      .filter_map(|selected| selected.event["lambda"]["frame"].as_u64())
      .collect();
    self.passes.retain(|_, pass| {
      complete
        || pass["submitted_ns"].is_u64()
        || pass["frame"]
          .as_u64()
          .is_some_and(|frame| frames.contains(&frame))
    });
    for (key, (time, mut event)) in std::mem::take(&mut self.carried) {
      if self.at_start.contains(&key) {
        continue;
      }
      event["ts"] = json!(range.start as f64 / 1000.0);
      event["lambda"]["end_ns"] = json!(range.start);
      event["lambda"]["carried_from_ns"] = json!(time);
      self.events.push(Selected {
        start: time,
        order: u64::MAX,
        event,
      });
    }
    self.events.sort_by_key(|item| (item.start, item.order));
  }
}

impl SessionReader {
  /// Write a Chrome Trace Event document for a retained time interval.
  ///
  /// Times stay relative to session start. Only selected events, track
  /// metadata and the latest preceding counter values are retained.
  ///
  /// # Arguments
  /// - `range` - Half-open interval in session nanoseconds.
  /// - `output` - Destination for the JSON document.
  ///
  /// # Returns
  /// Success after writing the document, including coverage and gaps.
  ///
  /// # Errors
  /// Reports invalid bounds, missing detail, corrupt files and write errors.
  pub fn export_trace(
    &self,
    range: Range<u64>,
    mut output: impl Write,
  ) -> Result<(), ReadError> {
    let summary = self.summary();
    if range.is_empty() || range.end > summary.elapsed_ns {
      return Err(ReadError::new(
        &self.root,
        format!(
          "invalid range [{}, {}) ns, choose start < end within 0..={} ns",
          range.start, range.end, summary.elapsed_ns
        ),
      ));
    }

    let mut window = Window::default();
    let counters = summary
      .metrics
      .iter()
      .any(|metric| metric.kind == MetricKind::Counter);
    let mut retained = false;
    let mut windows = Vec::new();
    let mut segmented = false;

    for entry in &self.index().captures {
      if entry.start_ns >= range.end
        || (entry.end_ns <= range.start && !counters)
      {
        continue;
      }
      let overlap = entry.end_ns > range.start;
      let Some(trace) = (if entry.complete {
        self.trace(entry)?
      } else {
        None
      }) else {
        window.missing.push(entry.start_ns..entry.end_ns);
        continue;
      };
      retained |= overlap;
      segmented |= entry.path.ends_with(".lps");
      windows.push(entry.start_ns..entry.end_ns);
      window.pending |= overlap && entry.gpu_pending;
      window.collect(trace, &range, &self.root.join(&entry.path))?;
    }

    let unavailable =
      retention::unavailable(range.end, &windows, &window.missing, segmented);
    retention::filter_counters(&mut window, summary, range.start, &unavailable);
    window.missing.retain(|gap| gap.end > range.start);
    window.finish(&range, range.start == 0 && range.end == summary.elapsed_ns);

    if !retained || (window.events.is_empty() && window.passes.is_empty()) {
      return Err(ReadError::new(
        &self.root,
        "detail unavailable in this range, select a retained interval \
         or capture it again",
      ));
    }

    let coverage = retention::coverage(summary, &range, &unavailable);
    // A loss count describes its whole original interval. Do not
    // manufacture a count for just the overlapping fraction.
    let gaps: Vec<_> = summary
      .gaps
      .iter()
      .filter(|gap| gap.first.0 < range.end && gap.last.0 >= range.start)
      .collect();

    let (draws, passes): (Vec<_>, Vec<_>) = window
      .passes
      .into_values()
      .partition(|value| value.get("draw").is_some());
    let mut metadata = json!({
      "version": 1,
      "time_unit": "ns",
      "session": summary.session,
      "window": {
        "requested_start_ns": range.start,
        "requested_end_ns": range.end,
        "gpu_pending": window.pending,
        "missing_files": window.missing
      },
      "metrics": summary.metrics,
      "coverage": coverage,
      "gaps": gaps,
      "gpu_passes": passes
    });
    if !draws.is_empty() {
      metadata["gpu_draws"] = Value::Array(draws);
    }

    let mut write = || -> std::io::Result<()> {
      output.write_all(b"{\"traceEvents\":[")?;
      for (index, entry) in window
        .names
        .values()
        .chain(window.events.iter().map(|item| &item.event))
        .enumerate()
      {
        if index > 0 {
          output.write_all(b",")?;
        }
        serde_json::to_writer(&mut output, entry)?;
      }
      output.write_all(b"],\"lambda\":")?;
      serde_json::to_writer(&mut output, &metadata)?;
      return output.write_all(b"}\n");
    };
    return write().map_err(|error| {
      ReadError::new(
        &self.root,
        format!("cannot write exported trace: {error}"),
      )
    });
  }
}
