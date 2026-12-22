//! Present the reader's aggregates without opening event files.

use std::{
  cmp::Reverse,
  collections::HashMap,
  io::{
    self,
    Write,
  },
};

use lambda_profiler::{
  AllocationReport,
  CounterValue,
  HeapReport,
  MetricDefinition,
  Percentile,
  ProcessReading,
  ScopeTotals,
  Summary,
};
use serde_json::{
  json,
  Value,
};

/// Join stable names once for both outputs. Unknown self times sort last.
struct Report<'a> {
  /// Validated session borrowed for both text and machine-readable output.
  summary: &'a Summary,
  /// Named scopes ordered by decreasing self time, then inclusive time.
  scopes: Vec<(&'a str, &'a ScopeTotals)>,
  /// Counter definitions paired with their recorded aggregates.
  counters: Vec<(&'a MetricDefinition, &'a CounterValue)>,
  /// Median frame duration and precision when the distribution has samples.
  median: Option<Percentile>,
  /// 99th percentile frame duration and precision when available.
  tail: Option<Percentile>,
}

impl<'a> Report<'a> {
  /// Resolve metric names and compute the frame statistics for both outputs.
  ///
  /// # Arguments
  /// - `summary` - Validated summary whose metric definitions cover every
  ///   aggregate.
  ///
  /// # Returns
  /// A report borrowing its names and values from the session.
  ///
  /// # Panics
  /// If an aggregate references a missing metric definition.
  fn new(summary: &'a Summary) -> Self {
    // Summary::read has checked each metric reference and its kind.
    let definitions: HashMap<_, _> = summary
      .metrics
      .iter()
      .map(|definition| (definition.id, definition))
      .collect();
    let mut scopes: Vec<_> = summary
      .scopes
      .iter()
      .map(|scope| (definitions[&scope.metric].key.as_str(), scope))
      .collect();
    scopes.sort_by_key(|(_, scope)| {
      return Reverse((scope.self_ns, scope.inclusive_ns));
    });
    let counters = summary
      .counters
      .iter()
      .map(|counter| (definitions[&counter.metric], counter))
      .collect();
    return Self {
      summary,
      scopes,
      counters,
      median: summary.frames.percentile(50),
      tail: summary.frames.percentile(99),
    };
  }

  /// Expose source precision and coverage alongside each aggregate.
  /// Stack sample addresses remain in the local recording.
  ///
  /// # Returns
  /// Machine-readable session statistics with coverage and precision
  /// information.
  fn json(&self) -> Value {
    let summary = self.summary;
    let percentile = |value: Percentile| {
      json!({
        "duration_ns": value.duration_ns, "estimated": value.estimated
      })
    };

    let scopes: Vec<_> = self
      .scopes
      .iter()
      .map(|(key, scope)| {
        let mut entry = json!(scope);
        entry["key"] = json!(key);
        return entry;
      })
      .collect();

    let counters: Vec<_> = self
      .counters
      .iter()
      .map(|(definition, counter)| {
        return json!({
          "key": definition.key, "unit": definition.unit,
          "aggregation": definition.aggregation, "stream": definition.stream,
          "metric": counter.metric, "samples": counter.samples,
          "value": counter.value
        });
      })
      .collect();

    let stacks = summary.allocation_stacks.as_ref().map(|report| {
      json!({
        "status": report.status, "eligible": report.eligible,
        "selected": report.selected, "samples": report.samples.len(),
        "dropped": report.dropped, "failed": report.failed,
        "skipped": report.skipped, "unsupported": report.unsupported,
        "excluded_audio": report.excluded_audio, "truncated": report.truncated,
        "missing_symbols": report.missing_symbols
      })
    });

    return json!({
      "version": 1, "session": summary.session,
      "elapsed_ns": summary.elapsed_ns,
      "metadata": summary.metadata, "buffers": summary.buffers,
      "frames": {
        "count": summary.frames.count(), "peak": summary.frames.peak(),
        "p50": self.median.map(percentile), "p99": self.tail.map(percentile)
      },
      "hot_scopes": scopes, "counters": counters, "gpu": summary.gpu,
      "process_memory": summary.process_memory, "heap": summary.heap,
      "allocation_scopes": summary.allocation_scopes,
      "allocation_stacks": stacks, "coverage": summary.coverage,
      "gaps": summary.gaps
    });
  }

  /// Keep presentation units distinct from original integer measurements.
  ///
  /// # Arguments
  /// - `output` - Destination for the human-readable session report.
  ///
  /// # Returns
  /// Success after writing the measurements and their coverage.
  ///
  /// # Errors
  /// Propagates any failure writing the report.
  fn text(&self, output: &mut impl Write) -> io::Result<()> {
    let summary = self.summary;
    writeln!(
      output,
      "Elapsed {:.3} s, {} complete frames",
      summary.elapsed_ns as f64 / 1e9,
      summary.frames.count()
    )?;

    if let Some(peak) = summary.frames.peak() {
      for (label, value) in [("p50", self.median), ("p99", self.tail)] {
        if let Some(value) = value {
          let note = if value.estimated { " (estimated)" } else { "" };
          writeln!(output, "{label} {} ns{note}", value.duration_ns)?;
        }
      }
      writeln!(
        output,
        "Peak frame {} took {} ns, ending at {} ns",
        peak.frame.0, peak.duration_ns, peak.end_ns.0
      )?;
    } else {
      writeln!(output, "Frame pacing unavailable")?;
    }

    if !self.scopes.is_empty() {
      writeln!(
        output,
        "\n{:>14} {:>14} {:>9}  Scope",
        "Self (ns)", "Inclusive (ns)", "Calls"
      )?;
    }
    for (name, scope) in &self.scopes {
      let own = scope
        .self_ns
        .map_or_else(|| "incomplete".into(), |time| time.to_string());
      writeln!(
        output,
        "{own:>14} {:>14} {:>9}  {name}",
        scope.inclusive_ns, scope.count
      )?;
    }

    for (definition, counter) in &self.counters {
      writeln!(
        output,
        "Counter {} = {} {} ({:?}, {} samples)",
        definition.key,
        counter.value,
        definition.unit,
        definition.aggregation,
        counter.samples
      )?;
    }

    if summary.gpu.is_empty() {
      writeln!(output, "GPU timings unavailable")?;
    }
    for (name, pass) in &summary.gpu {
      let duration = if pass.measured == 0 {
        "unavailable".to_owned()
      } else {
        format!("{} ns across {} measurements", pass.total_ns, pass.measured)
      };
      writeln!(output, "GPU {name}  {duration}")?;

      for (draw, totals) in &pass.draws {
        if totals.measured == 0 {
          writeln!(
            output,
            "  draw {draw}  unavailable ({} missing)",
            totals.missing
          )?;
        } else {
          writeln!(
            output,
            "  draw {draw}  {} ns across {} measurements ({} missing)",
            totals.total_ns, totals.measured, totals.missing
          )?;
        }
      }

      if pass.exhausted_draws > 0 {
        writeln!(
          output,
          "  draws beyond query capacity {}",
          pass.exhausted_draws
        )?;
      }

      for (reason, count) in [
        ("disabled", pass.disabled),
        ("unsupported", pass.unsupported),
        ("exhausted", pass.exhausted),
        ("invalid", pass.invalid),
        ("lost", pass.lost),
        ("timed out", pass.timed_out),
      ] {
        if count > 0 {
          writeln!(output, "  {reason} {count}")?;
        }
      }
    }

    if let Some(buffers) = &summary.buffers {
      writeln!(
        output,
        "Recorder queues sampled peak {}/{} entries per slot, \
         {} reserved bytes",
        buffers
          .queue_peaks
          .iter()
          .max()
          .copied()
          .unwrap_or_default(),
        buffers.queue_capacity,
        buffers.queue_bytes,
      )?;
      writeln!(
        output,
        "Recorder detail peak {}/{} entries, {} reserved bytes",
        buffers.detail_peak, buffers.detail_capacity, buffers.detail_bytes,
      )?;
    }

    write_memory(summary, output)?;

    for range in &summary.coverage {
      writeln!(
        output,
        "Coverage {:?} {:?} [{}..{}) ns",
        range.stream, range.status, range.start_ns.0, range.end_ns.0
      )?;
    }
    for gap in &summary.gaps {
      writeln!(
        output,
        "Gap {:?} thread {} lost {} at {}..={} ns",
        gap.stream, gap.thread.0, gap.count, gap.first.0, gap.last.0
      )?;
    }

    return Ok(());
  }
}

/// Sample age, heap activity and allocation attribution answer different
/// questions. Keep each independent when only a subset was enabled.
///
/// # Arguments
/// - `summary` - Session measurements including optional memory streams.
/// - `output` - Text destination for the memory statistics.
///
/// # Returns
/// Success after writing the available measurements and stream statuses.
///
/// # Errors
/// Propagates failures writing the memory section.
fn write_memory(summary: &Summary, output: &mut impl Write) -> io::Result<()> {
  match &summary.process_memory {
    Some(memory) => match memory.reading {
      ProcessReading::Sampled { at_ns, bytes } => {
        writeln!(
          output,
          "Process {} {bytes} bytes (age {} ns)",
          memory.measure.as_deref().unwrap_or("memory"),
          summary.elapsed_ns - at_ns
        )?;
      }
      reading => writeln!(output, "Process memory {reading:?}")?,
    },
    None => writeln!(output, "Process memory unavailable")?,
  }

  match summary.heap {
    Some(HeapReport::Measured(totals)) => {
      writeln!(
        output,
        "Heap {} bytes allocated, {} freed, net {:+}, {} skipped",
        totals.allocated_bytes,
        totals.freed_bytes,
        totals.net_bytes,
        totals.skipped
      )?;
      if let Some(bytes) = totals.ending_bytes {
        writeln!(output, "Ending heap {bytes} bytes")?;
      }
    }
    Some(status) => writeln!(output, "Heap {status:?}")?,
    None => writeln!(output, "Heap unavailable")?,
  }

  match &summary.allocation_scopes {
    Some(AllocationReport::Measured { groups, skipped }) => {
      writeln!(output, "Allocation groups ({} skipped)", skipped)?;
      for group in groups {
        let name = group.scope.as_deref().unwrap_or("unattributed");
        writeln!(
          output,
          "  {name}  {} allocations, {} bytes",
          group.allocations, group.bytes
        )?;
      }
    }
    Some(status) => writeln!(output, "Allocation scopes {status:?}")?,
    None => {}
  }

  if let Some(report) = &summary.allocation_stacks {
    writeln!(
      output,
      "Allocation stacks {:?}, {} samples, {} dropped",
      report.status,
      report.samples.len(),
      report.dropped
    )?;
  }

  return Ok(());
}

/// Emit exactly one report, propagating pipe and serialization failures.
///
/// # Arguments
/// - `summary` - Validated measurements to report.
/// - `machine_readable` - Whether to emit JSON instead of human-readable text.
/// - `output` - Destination for one complete report.
///
/// # Returns
/// Success after writing the selected representation.
///
/// # Errors
/// Propagates serialization or output failures.
pub(super) fn write_report(
  summary: &Summary,
  machine_readable: bool,
  output: &mut impl Write,
) -> io::Result<()> {
  let report = Report::new(summary);
  if machine_readable {
    serde_json::to_writer(&mut *output, &report.json())?;
    return writeln!(output);
  }
  return report.text(output);
}
