//! Preserve recovered intervals while bounding the cost of repeated losses.

use crate::Gap;

/// Beyond this budget retain one conservative tail per producer, source
/// and reason. Their cardinality is bounded by the registration limits.
const INTERVALS: usize = 1024;

/// Combine counts and inclusive bounds within one interruption.
///
/// # Arguments
/// - `previous` - Existing interval with the same producer, stream and reason.
/// - `next` - Additional lost observations, possibly delivered out of order.
pub(super) fn extend(previous: &mut Gap, next: Gap) {
  previous.first = previous.first.min(next.first);
  previous.last = previous.last.max(next.last);
  previous.count = previous.count.saturating_add(next.count);
}

/// Join adjacent loss reports and retain complete spans between bursts.
///
/// # Arguments
/// - `gaps` - Bounded session loss reports for publication.
/// - `gap` - Rejected observations with inclusive times in nanoseconds.
pub(super) fn record(gaps: &mut Vec<Gap>, mut gap: Gap) {
  let mut index = gaps.len();
  while index > 0 {
    index -= 1;
    let previous = gaps[index];
    if previous.thread != gap.thread
      || previous.stream != gap.stream
      || previous.reason != gap.reason
    {
      continue;
    }

    if gaps.len() >= INTERVALS {
      extend(&mut gaps[index], gap);
      return;
    }
    if previous.first.0 <= gap.last.0.saturating_add(1)
      && gap.first.0 <= previous.last.0.saturating_add(1)
    {
      extend(&mut gap, gaps.remove(index));
    }
  }
  gaps.push(gap);
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    Stream,
    ThreadId,
    Timestamp,
  };

  /// A late report may bridge two bursts. Saturation preserves every count.
  #[test]
  fn late_bridge_and_bounded_tail() {
    let mut gaps = Vec::new();
    let rejected = |time| Gap {
      thread: ThreadId(1),
      stream: Stream::Runtime,
      reason: None,
      first: Timestamp(time),
      last: Timestamp(time),
      count: 1,
    };
    for time in [3, 1, 2] {
      record(&mut gaps, rejected(time));
    }
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].count, 3);
    for index in 0..2 * INTERVALS {
      record(&mut gaps, rejected(10 + 3 * index as u64));
    }
    assert_eq!(gaps.len(), INTERVALS);
    assert_eq!(
      gaps.iter().map(|gap| gap.count).sum::<u64>(),
      3 + 2 * INTERVALS as u64
    );
  }
}
