//! Bounded distributions of complete runtime intervals. Only the consumer
//! mutates the current bucket. Older publications share immutable buckets.

use std::{
  collections::BTreeMap,
  sync::Arc,
};

use serde::{
  Deserialize,
  Serialize,
};

use crate::{
  FrameId,
  Timestamp,
};

const MAX_BUCKETS: usize = 128;
const MAX_ENTRIES: usize = 65_536;
#[cfg(any(feature = "record", test))]
const SECOND: u64 = 1_000_000_000;

/// A selected nearest-rank frame time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Percentile {
  /// Frame duration in nanoseconds.
  pub duration_ns: u64,
  /// True for a histogram estimate with at most 0.2% relative error.
  pub estimated: bool,
}

/// A complete frame interval, preserved without rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramePeak {
  /// Original update identifier within this recording.
  pub frame: FrameId,
  /// Timestamp of the start of the next update.
  pub end_ns: Timestamp,
  /// Elapsed nanoseconds between the two starts.
  pub duration_ns: u64,
}

/// A single range of the trend graph. Intersect its bounds with the
/// session coverage to find measurement gaps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameBucket {
  /// Start of the first observed interval.
  pub start_ns: Timestamp,
  /// End of the last observed interval.
  pub end_ns: Timestamp,
  /// Number of complete intervals, independent of retention.
  pub count: u64,
  /// Earliest maximum in this bucket.
  pub peak: FramePeak,
  /// True when keys represent lower bounds instead of individual values.
  pub compacted: bool,
  /// Nanosecond values or compacted lower bounds mapped to sample counts.
  frequencies: BTreeMap<u64, u64>,
}

/// Within an octave starting at 2^k, use steps of 2^(k-8). Half a
/// step is at most 1/512 of any represented value. Singletons stay exact.
///
/// # Arguments
/// - `value` - Duration in nanoseconds used to select the scale.
///
/// # Returns
/// Width of the corresponding histogram bin in nanoseconds.
fn width(value: u64) -> u64 {
  return 1 << value.checked_ilog2().unwrap_or(0).saturating_sub(8);
}

/// Round down to a stable bin boundary. Rebinning that key is idempotent.
///
/// # Arguments
/// - `value` - Duration in nanoseconds to quantize.
///
/// # Returns
/// Inclusive lower edge of its bin in nanoseconds.
fn lower(value: u64) -> u64 {
  return value & !(width(value) - 1);
}

/// Add weighted counts, preserving exact keys until compaction is required.
///
/// # Arguments
/// - `target` - Destination histogram keyed by duration in nanoseconds.
/// - `source` - Weighted counts to merge into the destination.
/// - `compacted` - Whether to group source keys by their lower bin edges.
fn combine(
  target: &mut BTreeMap<u64, u64>,
  source: &BTreeMap<u64, u64>,
  compacted: bool,
) {
  for (&value, &count) in source {
    let key = if compacted { lower(value) } else { value };
    *target.entry(key).or_default() += count;
  }
}

/// Integer nearest rank with wide arithmetic for long recordings.
///
/// # Arguments
/// - `count` - Number of observations.
/// - `rank` - Requested percentile from 1 through 100.
///
/// # Returns
/// One-based nearest rank, or `None` for an empty sample or invalid percentile.
pub(crate) fn position(count: u64, rank: u8) -> Option<u64> {
  if count == 0 || !(1..=100).contains(&rank) {
    return None;
  }
  return Some((u128::from(count) * u128::from(rank)).div_ceil(100) as u64);
}

/// Locate a weighted rank in the ordered frame distribution.
///
/// # Arguments
/// - `frequencies` - Observation counts by exact duration or interval start.
/// - `compacted` - Whether keys represent compacted intervals.
/// - `remaining` - One-based rank still to locate.
///
/// # Returns
/// The duration and its approximation status, or no value beyond the sample
/// count.
fn select(
  frequencies: &BTreeMap<u64, u64>,
  compacted: bool,
  mut remaining: u64,
) -> Option<Percentile> {
  for (&key, &weight) in frequencies {
    if remaining <= weight {
      let span = if compacted { width(key) } else { 1 };
      return Some(Percentile {
        duration_ns: key + (span - 1) / 2,
        estimated: span > 1,
      });
    }
    remaining -= weight;
  }
  return None;
}

impl FrameBucket {
  /// Select a frame time weighted by actual observations.
  ///
  /// # Arguments
  /// - `rank` - A percentile from 1 through 100.
  ///
  /// # Returns
  /// The duration and precision, or `None` for an invalid rank.
  pub fn percentile(&self, rank: u8) -> Option<Percentile> {
    if rank == 100 {
      return Some(Percentile {
        duration_ns: self.peak.duration_ns,
        estimated: false,
      });
    }
    return select(
      &self.frequencies,
      self.compacted,
      position(self.count, rank)?,
    );
  }

  /// Convert raw values exactly once. Keep the true peak outside the bins.
  #[cfg(any(feature = "record", test))]
  fn compact(&mut self) {
    if !self.compacted {
      let exact = std::mem::take(&mut self.frequencies);
      combine(&mut self.frequencies, &exact, true);
      self.compacted = true;
    }
  }

  /// Merge consecutive periods with different numbers of frames.
  ///
  /// # Arguments
  /// - `newer` - Later bucket whose counts and peak are merged into this
  ///   bucket.
  #[cfg(any(feature = "record", test))]
  fn merge(&mut self, newer: &Self) {
    if newer.compacted {
      self.compact();
    }
    combine(&mut self.frequencies, &newer.frequencies, self.compacted);
    self.count += newer.count;
    self.end_ns = newer.end_ns;
    if self.peak.duration_ns < newer.peak.duration_ns {
      self.peak = newer.peak;
    }
  }
}

/// A bounded, time-ordered history of observed start-to-start intervals.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameHistory {
  /// Time-ordered buckets shared with immutable reader snapshots.
  buckets: Vec<Arc<FrameBucket>>,
  /// Total frequency entries counted against the history budget.
  entries: usize,
}

impl FrameHistory {
  /// Inspect trend data in chronological order.
  ///
  /// # Returns
  /// The observed buckets, with no synthetic intervals for idle periods.
  pub fn buckets(&self) -> impl ExactSizeIterator<Item = &FrameBucket> {
    return self.buckets.iter().map(Arc::as_ref);
  }

  /// Count all complete intervals represented in the history.
  ///
  /// # Returns
  /// The total sample weight.
  pub fn count(&self) -> u64 {
    return self
      .buckets()
      .fold(0_u64, |total, bucket| total.saturating_add(bucket.count));
  }

  /// Find the slowest observed frame without reading detailed events.
  ///
  /// # Returns
  /// The earliest peak, or `None` when no complete interval was recorded.
  pub fn peak(&self) -> Option<FramePeak> {
    return self
      .buckets()
      .map(|bucket| bucket.peak)
      .min_by_key(|peak| (std::cmp::Reverse(peak.duration_ns), peak.end_ns));
  }

  /// Merge distributions and query the combined observations.
  ///
  /// # Arguments
  /// - `rank` - A percentile from 1 through 100.
  ///
  /// # Returns
  /// A value with its precision, or `None` for invalid or absent data.
  pub fn percentile(&self, rank: u8) -> Option<Percentile> {
    let remaining = position(self.count(), rank)?;
    if rank == 100 {
      return Some(Percentile {
        duration_ns: self.peak()?.duration_ns,
        estimated: false,
      });
    }
    let compacted = self.buckets().any(|bucket| bucket.compacted);
    let mut frequencies = BTreeMap::new();
    for bucket in self.buckets() {
      combine(&mut frequencies, &bucket.frequencies, compacted);
    }
    return select(&frequencies, compacted, remaining);
  }

  /// Retain exact frequencies when reducing the graph's time resolution.
  #[cfg(any(feature = "record", test))]
  fn coalesce(&mut self) {
    let previous = std::mem::take(&mut self.buckets);
    for pair in previous.chunks(2) {
      let mut bucket = pair[0].clone();
      if let Some(newer) = pair.get(1) {
        Arc::make_mut(&mut bucket).merge(newer);
      }
      self.buckets.push(bucket);
    }
    self.entries = self.buckets().map(|bucket| bucket.frequencies.len()).sum();
  }

  /// Update the current graph range on the consumer. Compact the older
  /// ranges in batches to leave headroom for subsequent observations.
  ///
  /// # Arguments
  /// - `sample` - Completed frame with its interval and session identity.
  #[cfg(any(feature = "record", test))]
  pub(crate) fn observe(&mut self, sample: FramePeak) {
    let start = sample.end_ns.0.saturating_sub(sample.duration_ns);
    if self
      .buckets
      .last()
      .is_none_or(|last| start.saturating_sub(last.start_ns.0) >= SECOND)
    {
      if self.buckets.len() >= MAX_BUCKETS {
        self.coalesce();
      }
      self.buckets.push(Arc::new(FrameBucket {
        start_ns: Timestamp(start),
        end_ns: sample.end_ns,
        peak: sample,
        count: 0,
        compacted: false,
        frequencies: BTreeMap::new(),
      }));
    }

    let Some(last) = self.buckets.last_mut() else {
      return;
    };
    let bucket = Arc::make_mut(last);
    bucket.end_ns = sample.end_ns;
    bucket.count += 1;
    if sample.duration_ns > bucket.peak.duration_ns {
      bucket.peak = sample;
    }

    let key = if bucket.compacted {
      lower(sample.duration_ns)
    } else {
      sample.duration_ns
    };
    let frequency = bucket.frequencies.entry(key).or_default();
    self.entries += usize::from(*frequency == 0);
    *frequency += 1;

    if self.entries > MAX_ENTRIES {
      for entry in &mut self.buckets {
        Arc::make_mut(entry).compact();
      }
      self.entries = self.buckets().map(|block| block.frequencies.len()).sum();
      // Even across all u64 values a single compacted distribution has
      // fewer than 15,000 bins, so merging always terminates.
      while self.entries > MAX_ENTRIES * 3 / 4 {
        self.coalesce();
      }
    }
  }

  /// Reject overlapping intervals, invalid peak attribution, malformed
  /// histogram keys and count overflow before exposing an imported history.
  ///
  /// # Arguments
  /// - `elapsed` - Recorded session duration in nanoseconds.
  ///
  /// # Returns
  /// True when the buckets, their distributions and peak frames agree with the
  /// session bounds.
  pub(crate) fn valid(&self, elapsed: u64) -> bool {
    if self.buckets.len() > MAX_BUCKETS || self.entries > MAX_ENTRIES {
      return false;
    }

    let mut previous = 0;
    let mut entries = 0;
    let mut total = 0_u64;

    for bucket in self.buckets() {
      let peak = bucket.peak;
      let maximum = if bucket.compacted {
        lower(peak.duration_ns)
      } else {
        peak.duration_ns
      };
      if bucket.start_ns.0 < previous
        || bucket.end_ns.0 > elapsed
        || bucket.start_ns > bucket.end_ns
        || peak.end_ns > bucket.end_ns
        || peak
          .end_ns
          .0
          .checked_sub(peak.duration_ns)
          .is_none_or(|start| start < bucket.start_ns.0)
        || bucket.frequencies.last_key_value().map(|(&key, _)| key)
          != Some(maximum)
        || bucket.frequencies.iter().any(|(&key, &weight)| {
          weight == 0 || (bucket.compacted && lower(key) != key)
        })
        || bucket
          .frequencies
          .values()
          .try_fold(0_u64, |sum, &frequency| sum.checked_add(frequency))
          != Some(bucket.count)
      {
        return false;
      }

      let Some(updated) = total.checked_add(bucket.count) else {
        return false;
      };
      total = updated;
      entries += bucket.frequencies.len();
      previous = bucket.end_ns.0;
    }

    return entries == self.entries;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Every integer bin contains its endpoints. A second compaction cannot
  /// move a previous endpoint. Use u128 for the relative error test.
  #[test]
  fn all_bin_boundaries_stay_inside_two_tenths_percent() {
    for exponent in 0..=55 {
      for prefix in 256_u64..512 {
        let first = prefix << exponent;
        let last = first + (width(first) - 1);
        let midpoint = first + (width(first) - 1) / 2;
        for value in [first, last] {
          assert_eq!(lower(value), first);
          assert!(
            u128::from(value.abs_diff(midpoint)) * 500 <= u128::from(value)
          );
        }
      }
    }
    for value in 0..512 {
      assert_eq!(lower(value), value);
      assert_eq!(width(value), 1);
    }
  }

  /// Ninety-nine ordinary intervals and one hitch must merge by weight.
  /// The two per-bucket medians cannot reconstruct the overall median.
  #[test]
  fn unequal_ranges_preserve_true_rank_peak_and_identity() {
    let mut history = FrameHistory::default();
    assert_eq!(history.percentile(50), None);
    for frame in 1..=99 {
      history.observe(FramePeak {
        frame: FrameId(frame),
        end_ns: Timestamp(frame * 10_000_000),
        duration_ns: 10_000_000,
      });
    }
    let peak = FramePeak {
      frame: FrameId(100),
      end_ns: Timestamp(1_080_000_000),
      duration_ns: 80_000_000,
    };
    history.observe(peak);
    assert_eq!(history.buckets().len(), 2);
    assert!(history.valid(1_080_000_000));
    history.coalesce();
    assert_eq!(history.buckets().len(), 1);
    assert_eq!(history.count(), 100);
    assert_eq!(history.peak(), Some(peak));
    for rank in [1, 50, 99] {
      assert_eq!(
        history.percentile(rank),
        Some(Percentile {
          duration_ns: 10_000_000,
          estimated: false
        })
      );
    }
    assert_eq!(history.percentile(100).unwrap().duration_ns, 80_000_000);
    assert_eq!(history.percentile(0), None);
    assert_eq!(history.percentile(101), None);
  }

  /// Cross both budgets repeatedly, then serialize the bounded summary.
  #[test]
  fn repeated_compaction_preserves_error_bound_and_exact_peak() {
    let mut history = FrameHistory::default();
    let mut end = 0;
    let frames = 170_000;
    for frame in 1..=frames {
      let duration_ns = 8_000_000 + frame;
      end += duration_ns;
      history.observe(FramePeak {
        frame: FrameId(frame),
        end_ns: Timestamp(end),
        duration_ns,
      });
    }
    assert!(history.valid(end));
    assert_eq!(history.count(), frames);
    let saved = serde_json::to_vec(&history).unwrap();
    let read: FrameHistory = serde_json::from_slice(&saved).unwrap();
    assert_eq!(read, history);
    assert_eq!(read.peak().unwrap().frame, FrameId(frames));
    assert_eq!(read.peak().unwrap().duration_ns, 8_000_000 + frames);
    assert!(!read.percentile(100).unwrap().estimated);
    for rank in 1..100 {
      let exact = 8_000_000 + frames * u64::from(rank) / 100;
      let result = read.percentile(rank).unwrap();
      assert!(result.estimated);
      assert!(result.duration_ns.abs_diff(exact) * 500 <= exact);
    }
    let mut invalid = read.clone();
    Arc::make_mut(&mut invalid.buckets[0]).count += 1;
    assert!(!invalid.valid(end));
  }
}
