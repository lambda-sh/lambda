//! Combine the saved detail windows independently of aggregate coverage.

use std::{
  collections::{
    BTreeMap,
    HashMap,
  },
  ops::Range,
};

use crate::{
  Coverage,
  CoverageStatus,
  Summary,
  Timestamp,
};

/// Sweep the endpoints once. Overlapping or adjacent saves retain continuous
/// detail. Segment bounds describe sparse event times, so only a missing
/// segment can interrupt an otherwise continuous recording.
///
/// # Arguments
/// - `end` - Exclusive end of the sweep in session nanoseconds.
/// - `windows` - Intervals covered by retained captures.
/// - `missing` - Intervals belonging to missing artifacts.
/// - `segmented` - Whether continuous segments supply the detail between
///   windows.
///
/// # Returns
/// Ordered nanosecond ranges labeled as lost or expired.
pub(super) fn unavailable(
  end: u64,
  windows: &[Range<u64>],
  missing: &[Range<u64>],
  segmented: bool,
) -> Vec<(Range<u64>, CoverageStatus)> {
  let mut changes = BTreeMap::<u64, (i64, i64)>::new();
  for range in windows {
    changes.entry(range.start).or_default().0 += 1;
    changes.entry(range.end).or_default().0 -= 1;
  }
  for range in missing {
    changes.entry(range.start).or_default().1 += 1;
    changes.entry(range.end).or_default().1 -= 1;
  }
  changes.entry(end).or_default();
  let mut result = Vec::new();
  let (mut previous, mut present, mut absent) = (0, 0, 0);
  for (at, (added, removed)) in changes {
    if previous < at {
      if absent > 0 {
        result.push((previous..at, CoverageStatus::Lost));
      } else if !segmented && present == 0 {
        result.push((previous..at, CoverageStatus::Expired));
      }
    }
    previous = at;
    present += added;
    absent += removed;
  }
  return result;
}

/// Clip summary spans to the request and split around unavailable detail.
/// Keep real losses visible even when they fall outside saved windows.
///
/// # Arguments
/// - `summary` - Source stream coverage for the recording.
/// - `range` - Requested half-open interval in session nanoseconds.
/// - `unavailable` - Intervals with lost or expired detail.
///
/// # Returns
/// Coverage spans restricted to the export interval with missing detail
/// identified.
pub(super) fn coverage(
  summary: &Summary,
  range: &Range<u64>,
  unavailable: &[(Range<u64>, CoverageStatus)],
) -> Vec<Coverage> {
  let mut result = Vec::new();

  for span in &summary.coverage {
    let mut start = span.start_ns.0.max(range.start);
    let end = span.end_ns.0.min(range.end);
    if start >= end {
      continue;
    }

    let mut append = |left, right, status| {
      if left < right {
        result.push(Coverage {
          stream: span.stream,
          start_ns: Timestamp(left),
          end_ns: Timestamp(right),
          status,
        });
      }
    };

    let first = unavailable.partition_point(|(gap, _)| gap.end <= start);
    for (gap, status) in &unavailable[first..] {
      if gap.start >= end {
        break;
      }
      append(start, gap.start, span.status);
      let status = if span.status == CoverageStatus::Lost {
        span.status
      } else {
        *status
      };
      append(start.max(gap.start), gap.end.min(end), status);
      start = gap.end;
    }
    append(start, end, span.status);
  }

  return result;
}

/// A value before an interruption may have changed while detail was missing.
/// Only carry samples whose entire path to the left edge is observable.
///
/// # Arguments
/// - `window` - Collected events and pending counter values to update.
/// - `summary` - Source of stream coverage and metric identities.
/// - `start` - Export start in session nanoseconds.
/// - `unavailable` - Lost or expired detail between counter samples and the
///   export start.
pub(super) fn filter_counters(
  window: &mut super::Window,
  summary: &Summary,
  start: u64,
  unavailable: &[(Range<u64>, CoverageStatus)],
) {
  if window.carried.is_empty() {
    return;
  }

  let earliest = unavailable
    .iter()
    .rev()
    .find(|(gap, _)| gap.start <= start)
    .map_or(0, |(gap, _)| gap.end);
  let mut since = HashMap::new();
  for span in &summary.coverage {
    if span.start_ns.0 <= start
      && !matches!(
        span.status,
        CoverageStatus::Complete | CoverageStatus::Sampled
      )
    {
      let bound = since.entry(span.stream).or_insert(earliest);
      *bound = (*bound).max(span.end_ns.0);
    }
  }

  let bounds: HashMap<_, _> = summary
    .metrics
    .iter()
    .map(|metric| {
      (
        u64::from(metric.id.0),
        since.get(&metric.stream).copied().unwrap_or(earliest),
      )
    })
    .collect();
  window.carried.retain(|(_, metric), (time, _)| {
    *time >= bounds.get(metric).copied().unwrap_or(earliest)
  });
}

/// Sparse segment timestamps still describe continuous recording. A missing
/// indexed file, however, invalidates the data it should have contained.
#[test]
fn missing_segments_are_distinct_from_quiet_intervals() {
  let windows = [1..2, 8..10];
  assert!(unavailable(12, &windows, &[], true).is_empty());
  let missing = 3..7;
  assert_eq!(
    unavailable(12, &windows, std::slice::from_ref(&missing), true),
    vec![(missing, CoverageStatus::Lost)]
  );
}
