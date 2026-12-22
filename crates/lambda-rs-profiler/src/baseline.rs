//! Portable comparisons contain only named aggregates and their provenance.
//! Never serialize a full Summary here. It may contain private stack data.

use std::{
  collections::{
    HashMap,
    HashSet,
  },
  io::{
    Read,
    Write,
  },
};

use serde::{
  Deserialize,
  Serialize,
};

use crate::{
  Aggregation,
  Coverage,
  CoverageStatus,
  ProcessReading,
  SessionMetadata,
  StackPolicy,
  Stream,
  Summary,
};

const MAXIMUM_BYTES: u64 = 16 * 1024 * 1024;

/// The statistic disambiguates, for example, a user counter and a scope
/// using the same name in different builds.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Statistic {
  /// Counter value combined using the metric's aggregation rule.
  Counter,
  /// Elapsed scope time including nested work, in nanoseconds.
  Inclusive,
  /// Scope time excluding direct children, in nanoseconds when known.
  Exclusive,
  /// Number of observed calls to this scope.
  Calls,
  /// Median complete frame interval in nanoseconds.
  Median,
  /// 99th percentile of complete frame intervals in nanoseconds.
  Tail,
  /// Longest complete frame interval in nanoseconds.
  Peak,
  /// Total measured time for the named pass in nanoseconds.
  PassTime,
  /// Number of measured executions of the named pass.
  PassCount,
  /// Sum of measured draw durations across this pass, in nanoseconds.
  DrawTime,
  /// Number of measured draws across all positions in this pass.
  DrawCount,
  /// Last available process memory reading in bytes.
  ProcessMemory,
}

/// One portable aggregate keyed by its metric, stream and statistic.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Measurement {
  /// Stable metric name or pass label shared across recordings.
  key: String,
  /// Quantity to compare when a key has several aggregates.
  statistic: Statistic,
  /// Source stream whose coverage determines comparability.
  stream: Stream,
  /// Unit shared by both sides of a comparison.
  unit: String,
  /// Reduction rule when the quantity uses a metric aggregation.
  aggregation: Option<Aggregation>,
  /// Observed aggregate. Missing coverage leaves the value absent.
  value: Option<f64>,
  /// Whether distribution compaction introduced approximation.
  estimated: bool,
}

/// A standalone reference with no session identifiers or event locations.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
  /// Format revision used to validate the portable summary.
  version: u32,
  /// Recorded workload and configuration used to check compatibility.
  settings: Option<SessionMetadata>,
  /// Length of the observation window in nanoseconds.
  elapsed_ns: u64,
  /// Complete intervals contributing to frame statistics.
  frames: u64,
  /// Enabled intervals and measurement quality by stream.
  coverage: Vec<Coverage>,
  /// Streams with reported gaps, retained without raw events.
  gaps: Vec<Stream>,
  /// Configured delay between process samples in nanoseconds.
  process_interval_ns: Option<u64>,
  /// Allocation sampling and filtering policy used for this run.
  stack_policy: Option<StackPolicy>,
  /// Portable values compared by stable identity across sessions.
  measurements: Vec<Measurement>,
}

/// A comparable aggregate in the original measurement unit.
#[derive(Debug, Serialize)]
pub struct Change {
  /// Stable key, independent of registration order.
  pub key: String,
  /// Aggregate within this key.
  pub statistic: String,
  /// Unit shared by both values.
  pub unit: String,
  /// Reference measurement.
  pub previous: f64,
  /// Observed measurement.
  pub current: f64,
  /// Observed minus reference.
  pub change: f64,
  /// Relative difference, absent for a zero reference.
  pub percent: Option<f64>,
  /// True if either duration came from compacted history.
  pub estimated: bool,
}

/// Matched values and diagnostics. Strict mode rejects any errors.
#[derive(Debug, Default, Serialize)]
pub struct Comparison {
  /// Deltas for compatible measurements.
  pub changes: Vec<Change>,
  /// Context differences that do not invalidate the measurement.
  pub warnings: Vec<String>,
  /// Missing or incompatible required data.
  pub errors: Vec<String>,
}

/// Reject path-like application labels instead of changing a metric's
/// identity or publishing a local filename.
///
/// # Arguments
/// - `value` - Label to check before sharing the baseline.
///
/// # Returns
/// Success for a portable label.
///
/// # Errors
/// Reports an invalid label, path or control character.
fn label(value: &str) -> Result<(), String> {
  if value.trim().is_empty()
    || value.contains(['/', '\\'])
    || value.chars().any(char::is_control)
  {
    return Err("use portable labels without paths or control bytes".into());
  }
  return Ok(());
}

impl Baseline {
  /// Build a reference from a validated session or snapshot.
  ///
  /// # Arguments
  /// - `summary` - Measurements for one full observation window.
  ///
  /// # Returns
  /// A portable reference including gaps and unavailable values.
  ///
  /// # Errors
  /// Reports invalid summaries and nonportable identifiers.
  pub fn from_summary(summary: &Summary) -> Result<Self, String> {
    summary.validate().map_err(|error| error.to_string())?;

    let definitions: HashMap<_, _> = summary
      .metrics
      .iter()
      .map(|metric| (metric.id, metric))
      .collect();
    let mut measurements = Vec::new();

    for counter in &summary.counters {
      let definition = definitions[&counter.metric];
      measurements.push(Measurement {
        key: definition.key.clone(),
        statistic: Statistic::Counter,
        unit: definition.unit.clone(),
        stream: definition.stream,
        aggregation: Some(definition.aggregation),
        value: Some(counter.value),
        estimated: false,
      });
    }

    for scope in &summary.scopes {
      let definition = definitions[&scope.metric];
      for (statistic, unit, value) in [
        (Statistic::Inclusive, "ns", Some(scope.inclusive_ns)),
        (Statistic::Exclusive, "ns", scope.self_ns),
        (Statistic::Calls, "count", Some(scope.count)),
      ] {
        measurements.push(Measurement {
          key: definition.key.clone(),
          statistic,
          unit: unit.into(),
          stream: definition.stream,
          aggregation: Some(definition.aggregation),
          value: value.map(|time| time as f64),
          estimated: false,
        });
      }
    }

    for (rank, statistic) in [
      (50, Statistic::Median),
      (99, Statistic::Tail),
      (100, Statistic::Peak),
    ] {
      if let Some(duration) = summary.frames.percentile(rank) {
        measurements.push(Measurement {
          key: "frame".into(),
          statistic,
          stream: Stream::Runtime,
          unit: "ns".into(),
          aggregation: None,
          value: Some(duration.duration_ns as f64),
          estimated: duration.estimated,
        });
      }
    }

    let detailed = summary
      .metadata
      .as_ref()
      .is_some_and(|settings| settings.detail.contains(&Stream::Gpu));
    for (key, pass) in &summary.gpu {
      let valid = pass.measured > 0
        && pass.disabled == 0
        && pass.unsupported == 0
        && pass.invalid == 0
        && pass.exhausted == 0
        && pass.lost == 0
        && pass.timed_out == 0;

      for (statistic, unit, value) in [
        (Statistic::PassTime, "ns", pass.total_ns),
        (Statistic::PassCount, "count", pass.measured),
      ] {
        measurements.push(Measurement {
          key: key.clone(),
          statistic,
          stream: Stream::Gpu,
          unit: unit.into(),
          aggregation: Some(Aggregation::Sum),
          value: valid.then_some(value as f64),
          estimated: false,
        });
      }

      if detailed {
        // A draw position can refer to different objects across runs.
        // Compare measured draw work by stable pass label instead.
        let totals = pass
          .draws
          .values()
          .try_fold((0_u64, 0_u64), |(time, count), draw| {
            if draw.missing != 0 || draw.measured == 0 {
              return None;
            }
            return Some((
              time.checked_add(draw.total_ns)?,
              count.checked_add(draw.measured)?,
            ));
          })
          .filter(|_| {
            valid
              && pass.draw_support == Some(crate::DrawSupport::Available)
              && pass.exhausted_draws == 0
              && !pass.draws.is_empty()
          });
        for (statistic, unit, value) in [
          (Statistic::DrawTime, "ns", totals.map(|pair| pair.0)),
          (Statistic::DrawCount, "count", totals.map(|pair| pair.1)),
        ] {
          measurements.push(Measurement {
            key: key.clone(),
            statistic,
            stream: Stream::Gpu,
            unit: unit.into(),
            aggregation: Some(Aggregation::Sum),
            value: value.map(|number| number as f64),
            estimated: false,
          });
        }
      }
    }

    if let Some(process) = &summary.process_memory {
      measurements.push(Measurement {
        key: process.measure.clone().unwrap_or_else(|| "process".into()),
        statistic: Statistic::ProcessMemory,
        stream: Stream::Resources,
        unit: "bytes".into(),
        aggregation: Some(Aggregation::Last),
        value: match process.reading {
          ProcessReading::Sampled { bytes, .. } => Some(bytes as f64),
          _ => None,
        },
        estimated: false,
      });
    }

    let baseline = Self {
      version: 1,
      settings: summary.metadata.clone(),
      elapsed_ns: summary.elapsed_ns,
      frames: summary.frames.count(),
      coverage: summary.coverage.clone(),
      gaps: summary.gaps.iter().map(|gap| gap.stream).collect(),
      process_interval_ns: summary
        .process_memory
        .as_ref()
        .map(|memory| memory.interval_ns),
      stack_policy: summary
        .allocation_stacks
        .as_ref()
        .map(|stacks| stacks.policy.clone()),
      measurements,
    };
    baseline.validate()?;
    return Ok(baseline);
  }

  /// Reject unrecognized schemas, duplicate rows and out-of-range coverage.
  ///
  /// # Returns
  /// Success when the baseline can be compared using its declared schema.
  ///
  /// # Errors
  /// Reports incompatible versions, invalid settings, coverage or metric
  /// definitions, and duplicate measurements.
  fn validate(&self) -> Result<(), String> {
    if self.version != 1 {
      return Err(format!("unsupported baseline version {}", self.version));
    }
    if self.coverage.iter().any(|span| {
      span.start_ns > span.end_ns || span.end_ns.0 > self.elapsed_ns
    }) {
      return Err("invalid baseline coverage interval".into());
    }

    if let Some(context) = &self.settings {
      if context.time_unit != "ns" {
        return Err("expected baseline time in ns".into());
      }
      for value in [
        &context.build,
        &context.hardware,
        &context.workload,
        &context.presentation,
      ]
      .into_iter()
      .flatten()
      {
        label(value)?;
      }
      label(&context.mode)?;
      label(&context.platform)?;
    }
    if let Some(scope) = self
      .stack_policy
      .as_ref()
      .and_then(|policy| policy.scope.as_ref())
    {
      label(scope)?;
    }

    let mut identities = HashSet::new();
    for measurement in &self.measurements {
      // Only the engine's render scope aggregates own this separator.
      // Validate the pass name but keep the full key for comparison.
      let pass = match (measurement.stream, measurement.statistic) {
        (
          Stream::Render,
          Statistic::Inclusive | Statistic::Exclusive | Statistic::Calls,
        ) => measurement
          .key
          .strip_prefix(crate::model::RENDER_PASS_PREFIX),
        _ => None,
      };
      if matches!(pass.map(str::trim), Some("." | "..")) {
        return Err("render pass name cannot be a path component".into());
      }
      label(pass.unwrap_or(&measurement.key))?;
      label(&measurement.unit)?;
      if !identities.insert((&measurement.key, measurement.statistic))
        || measurement.value.is_some_and(|value| !value.is_finite())
      {
        return Err("invalid or duplicate baseline measurement".into());
      }
    }

    return Ok(());
  }

  /// Load a bounded JSON reference without consulting its original project.
  ///
  /// # Arguments
  /// - `source` - UTF-8 baseline document.
  ///
  /// # Returns
  /// A validated portable baseline.
  ///
  /// # Errors
  /// Reports oversized, unreadable, malformed or unsupported data.
  pub fn read(source: impl Read) -> Result<Self, String> {
    let mut bytes = Vec::new();
    source
      .take(MAXIMUM_BYTES + 1)
      .read_to_end(&mut bytes)
      .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAXIMUM_BYTES {
      return Err("baseline exceeds 16 MiB".into());
    }
    let baseline: Self = serde_json::from_slice(&bytes)
      .map_err(|error| format!("invalid baseline: {error}"))?;
    baseline.validate()?;
    return Ok(baseline);
  }

  /// Encode only the portable subset of the original measurements.
  ///
  /// # Arguments
  /// - `destination` - Writable reference file.
  ///
  /// # Returns
  /// Success after writing one bounded JSON document.
  ///
  /// # Errors
  /// Reports encoding, size or output failures.
  pub fn write(&self, mut destination: impl Write) -> Result<(), String> {
    self.validate()?;
    let mut data =
      serde_json::to_vec(self).map_err(|error| error.to_string())?;
    data.push(b'\n');
    if data.len() as u64 > MAXIMUM_BYTES {
      return Err("baseline exceeds 16 MiB".into());
    }
    return destination
      .write_all(&data)
      .map_err(|error| error.to_string());
  }
}

/// Compare observation policies by membership, independent of registration.
///
/// # Arguments
/// - `left` - Streams recorded by the reference run.
/// - `right` - Streams recorded by the observed run.
///
/// # Returns
/// True if the selections contain the same streams.
fn same_streams(left: &[Stream], right: &[Stream]) -> bool {
  return left.iter().all(|stream| right.contains(stream))
    && right.iter().all(|stream| left.contains(stream));
}

impl Baseline {
  /// Check the union of the recorded ranges. Intentional sampling has
  /// coverage under its policy. A missing interval must remain visible.
  ///
  /// # Arguments
  /// - `stream` - Measurement stream to examine across the session.
  ///
  /// # Returns
  /// The uniform complete or sampled policy, or `None` for empty, mixed or
  /// interrupted coverage.
  fn coverage_policy(&self, stream: Stream) -> Option<CoverageStatus> {
    if self.gaps.contains(&stream) || self.elapsed_ns == 0 {
      return None;
    }
    let mut ranges: Vec<_> = self
      .coverage
      .iter()
      .filter(|span| span.stream == stream)
      .collect();
    ranges.sort_by_key(|span| span.start_ns);
    let mut end = 0;
    let mut policy = None;
    for span in ranges {
      if span.start_ns.0 > end
        || policy.is_some_and(|value| value != span.status)
        || !matches!(
          span.status,
          CoverageStatus::Complete | CoverageStatus::Sampled
        )
      {
        return None;
      }
      policy = Some(span.status);
      end = end.max(span.end_ns.0);
    }
    return policy.filter(|_| end == self.elapsed_ns);
  }

  /// Equal frame counts describe the same amount of frame-based work
  /// even when one run takes longer. Timed runs need equal durations.
  ///
  /// # Arguments
  /// - `observed` - Run to compare with this reference.
  /// - `report` - Destination for differences in workload and capture settings.
  ///
  /// # Returns
  /// True if the workloads and observation windows allow comparison.
  fn context(&self, observed: &Self, report: &mut Comparison) -> bool {
    let mut comparable = true;
    if self.frames != observed.frames
      || (self.frames == 0 && self.elapsed_ns != observed.elapsed_ns)
    {
      report.errors.push("observation window differs".into());
      comparable = false;
    }

    let (Some(reference), Some(current)) = (&self.settings, &observed.settings)
    else {
      report
        .errors
        .push("missing workload and recording settings".into());
      return false;
    };
    if reference.workload.is_none() || reference.workload != current.workload {
      report.errors.push("missing or different workload".into());
      comparable = false;
    }
    if reference.build != current.build {
      report.warnings.push(format!(
        "build changed from {:?} to {:?}",
        reference.build, current.build
      ));
    }

    for (field, different) in [
      ("hardware", reference.hardware != current.hardware),
      ("platform", reference.platform != current.platform),
      ("resolution", reference.resolution != current.resolution),
      (
        "presentation",
        reference.presentation != current.presentation,
      ),
      (
        "streams",
        !same_streams(&reference.streams, &current.streams),
      ),
      (
        "detail streams",
        !same_streams(&reference.detail, &current.detail),
      ),
      (
        "process sampling",
        self.process_interval_ns != observed.process_interval_ns,
      ),
      ("stack sampling", self.stack_policy != observed.stack_policy),
    ] {
      if different {
        report.errors.push(format!("{field} differs"));
      }
    }

    if reference.mode != current.mode {
      report.warnings.push("recording mode differs".into());
    }

    return comparable;
  }

  /// Compare by stable definition, independent of local identifiers.
  ///
  /// # Arguments
  /// - `summary` - Current measurements for the same workload.
  ///
  /// # Returns
  /// Comparable deltas and separate compatibility errors and warnings.
  /// Callers requesting strict validation reject a nonempty error list.
  ///
  /// # Errors
  /// Reports malformed input or nonportable labels.
  pub fn compare(&self, summary: &Summary) -> Result<Comparison, String> {
    self.validate()?;
    let observed = Self::from_summary(summary)?;
    let mut report = Comparison::default();
    let comparable = self.context(&observed, &mut report);

    if self.measurements.is_empty() {
      report.errors.push("missing reference measurements".into());
    }
    if self
      .settings
      .as_ref()
      .is_some_and(|settings| settings.detail.contains(&Stream::Gpu))
    {
      // Older baselines could claim detailed GPU settings while retaining
      // only passes. Do not certify those references as complete.
      let draws: HashSet<_> = self
        .measurements
        .iter()
        .filter(|row| {
          matches!(row.statistic, Statistic::DrawTime | Statistic::DrawCount)
        })
        .map(|row| (&row.key, row.statistic))
        .collect();
      if draws.is_empty()
        || self.measurements.iter().any(|row| {
          row.statistic == Statistic::PassTime
            && (!draws.contains(&(&row.key, Statistic::DrawTime))
              || !draws.contains(&(&row.key, Statistic::DrawCount)))
        })
      {
        report.errors.push(
          "missing GPU draw evidence, recreate the detailed baseline".into(),
        );
      }
    }

    let mut streams: HashSet<_> = self
      .measurements
      .iter()
      .map(|metric| metric.stream)
      .collect();
    if let Some(settings) = &self.settings {
      streams.extend(settings.streams.iter().copied());
    }

    let mut incomplete = HashSet::new();
    for stream in streams {
      let policy = self.coverage_policy(stream);
      if policy.is_none() || policy != observed.coverage_policy(stream) {
        report
          .errors
          .push(format!("incomplete {stream:?} coverage"));
        incomplete.insert(stream);
      }
    }

    let current: HashMap<_, _> = observed
      .measurements
      .iter()
      .map(|metric| ((&metric.key, metric.statistic), metric))
      .collect();
    for metric in &self.measurements {
      let name = &metric.key;
      let Some(other) = current.get(&(name, metric.statistic)) else {
        report
          .errors
          .push(format!("missing {name} {:?}", metric.statistic));
        continue;
      };

      if metric.unit != other.unit
        || metric.stream != other.stream
        || metric.aggregation != other.aggregation
      {
        report
          .errors
          .push(format!("incompatible definition for {name}"));
        continue;
      }

      let (Some(previous), Some(current)) = (metric.value, other.value) else {
        if matches!(
          metric.statistic,
          Statistic::DrawTime | Statistic::DrawCount
        ) {
          report
            .errors
            .push(format!("incomplete GPU draw timings for {name}"));
        } else {
          report.errors.push(format!("missing value for {name}"));
        }
        continue;
      };
      if !comparable || incomplete.contains(&metric.stream) {
        continue;
      }

      let change = current - previous;
      let percent = (previous != 0.0).then(|| change / previous * 100.0);
      if !change.is_finite() || percent.is_some_and(|value| !value.is_finite())
      {
        report
          .errors
          .push(format!("difference out of range for {name}"));
        continue;
      }

      report.changes.push(Change {
        key: name.clone(),
        statistic: format!("{:?}", metric.statistic).to_ascii_lowercase(),
        unit: metric.unit.clone(),
        previous,
        current,
        change,
        percent,
        estimated: metric.estimated || other.estimated,
      });
    }

    report.errors.sort();
    report.errors.dedup();
    return Ok(report);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    Gap,
    ThreadId,
    Timestamp,
  };

  /// Keep pass deltas usable when required draw evidence disappears.
  /// A slower complete draw remains a valid comparison.
  #[test]
  fn require_draw_coverage_for_detailed_references() {
    use crate::{
      DrawSupport,
      DrawTotals,
      GpuTotals,
    };
    let mut summary =
      Summary::read(&include_bytes!("../tests/fixtures/summary.json")[..])
        .unwrap();
    summary.metadata = Some(SessionMetadata {
      platform: "test".into(),
      mode: "manual".into(),
      workload: Some("scene".into()),
      time_unit: "ns".into(),
      threads: 1,
      capacity: 64,
      max_events: 128,
      streams: vec![Stream::Gpu],
      detail: vec![Stream::Gpu],
      ..Default::default()
    });
    summary.coverage.push(Coverage {
      start_ns: Timestamp(0),
      end_ns: Timestamp(summary.elapsed_ns),
      status: CoverageStatus::Complete,
      stream: Stream::Gpu,
    });
    summary.gpu.insert(
      "geometry".into(),
      GpuTotals {
        measured: 1,
        total_ns: 600,
        draw_support: Some(DrawSupport::Available),
        draws: [(
          1,
          DrawTotals {
            measured: 1,
            total_ns: 50,
            missing: 0,
          },
        )]
        .into(),
        ..Default::default()
      },
    );
    let mut bytes = Vec::new();
    Baseline::from_summary(&summary)
      .unwrap()
      .write(&mut bytes)
      .unwrap();
    let baseline = Baseline::read(bytes.as_slice()).unwrap();
    let mut legacy = Baseline::read(bytes.as_slice()).unwrap();
    legacy.measurements.retain(|metric| {
      !matches!(metric.statistic, Statistic::DrawTime | Statistic::DrawCount)
    });
    assert!(legacy
      .compare(&summary)
      .unwrap()
      .errors
      .iter()
      .any(|reason| reason.contains("recreate")));
    let original = summary.gpu["geometry"].clone();
    for support in [
      Some(DrawSupport::Unsupported),
      Some(DrawSupport::Mixed),
      None,
    ] {
      let pass = summary.gpu.get_mut("geometry").unwrap();
      pass.draw_support = support;
      pass.draws.clear();
      let report = baseline.compare(&summary).unwrap();
      assert!(report.errors.iter().any(|reason| reason.contains("draw")));
      assert!(report
        .changes
        .iter()
        .any(|item| item.statistic == "passtime"));
    }
    let pass = summary.gpu.get_mut("geometry").unwrap();
    *pass = original.clone();
    pass.draws.get_mut(&1).unwrap().total_ns = 400;
    let report = baseline.compare(&summary).unwrap();
    assert!(report.errors.is_empty());
    assert!(report
      .changes
      .iter()
      .any(|item| item.statistic == "drawtime" && item.change == 350.0));
    summary.gpu.get_mut("geometry").unwrap().exhausted_draws = 1;
    assert!(!baseline.compare(&summary).unwrap().errors.is_empty());
    let pass = summary.gpu.get_mut("geometry").unwrap();
    *pass = original;
    pass.draws.get_mut(&1).unwrap().missing = 1;
    assert!(!baseline.compare(&summary).unwrap().errors.is_empty());

    summary.metadata.as_mut().unwrap().detail.clear();
    let pass = summary.gpu.get_mut("geometry").unwrap();
    pass.draws.clear();
    pass.draw_support = None;
    let standard = Baseline::from_summary(&summary).unwrap();
    assert!(standard.compare(&summary).unwrap().errors.is_empty());
  }

  /// Losing an event invalidates its own stream even if the coverage
  /// span looks complete. Independent stream comparisons remain useful.
  #[test]
  fn gap_blocks_only_the_affected_measurements() {
    let mut summary =
      Summary::read(&include_bytes!("../tests/fixtures/summary.json")[..])
        .unwrap();
    summary.metadata = Some(SessionMetadata {
      platform: "test".into(),
      mode: "rolling".into(),
      workload: Some("scene".into()),
      time_unit: "ns".into(),
      threads: 1,
      capacity: 64,
      max_events: 128,
      ..Default::default()
    });
    let baseline = Baseline::from_summary(&summary).unwrap();
    let mut data = Vec::new();
    baseline.write(&mut data).unwrap();
    let reopened = Baseline::read(data.as_slice()).unwrap();
    assert!(reopened.compare(&summary).unwrap().errors.is_empty());
    summary.gaps.push(Gap {
      reason: None,
      stream: Stream::Physics,
      thread: ThreadId(1),
      first: Timestamp(10),
      last: Timestamp(20),
      count: 1,
    });
    let report = reopened.compare(&summary).unwrap();
    assert_eq!(report.errors, ["incomplete Physics coverage"]);
    assert_eq!(report.changes.len(), 6);
    assert!(report.changes.iter().all(|row| row.key != "physics.step"));
    let mut invalid: serde_json::Value = serde_json::from_slice(&data).unwrap();
    invalid["version"] = serde_json::json!(9);
    assert!(Baseline::read(invalid.to_string().as_bytes()).is_err());
  }
}
