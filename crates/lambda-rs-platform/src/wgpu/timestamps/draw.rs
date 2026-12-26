//! Per-encoder draw pairs share the pass lease and its asynchronous map.
//! The separate query set and aligned offset protect the pass budget.

use super::{
  elapsed,
  Ordering,
  Readback,
  MAPPED,
  PASSES,
  QUERIES,
};

/// Maximum number of timestamped draws across the passes of one submission.
pub const DRAWS: usize = 64;
const OFFSET: u64 = QUERIES as u64 * 8;
const _: () =
  assert!(OFFSET.is_multiple_of(wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT));

/// Count the overflow tail without allocating one entry per missed draw.
#[derive(Debug, Default)]
pub(super) struct Batch {
  /// Eligible draws per pass, including draws beyond the query budget.
  counts: [u32; PASSES],
  /// Draw query indices reserved so far, two per accepted draw.
  used: u32,
}

impl Batch {
  /// Advance the position even when the query budget has been consumed.
  ///
  /// # Arguments
  /// - `pass` - Zero-based pass index within this submission.
  ///
  /// # Returns
  /// The first query index of the pair, or `None` for an invalid pass or an
  /// exhausted draw budget.
  fn reserve(&mut self, pass: usize) -> Option<u32> {
    let count = self.counts.get_mut(pass)?;
    *count = count.saturating_add(1);
    if self.used == DRAWS as u32 * 2 {
      return None;
    }
    let first = self.used;
    self.used += 2;
    return Some(first);
  }
}

impl Readback {
  /// Both the recording and device must opt into draw timing.
  pub(in crate::wgpu) fn enable_draws(&mut self) {
    if self.slot.draws.is_some() && self.used == 0 {
      self.draws = Some(Batch::default());
    }
  }

  /// Assign the current pass's next pair before encoding a nonempty draw.
  ///
  /// # Returns
  /// The draw query set and start index, or `None` without an active pass, draw
  /// support or available pair.
  pub(in crate::wgpu) fn draw_pair(
    &mut self,
  ) -> Option<(&wgpu::QuerySet, u32)> {
    let index = (self.used / 2).checked_sub(1)?;
    let start = self.draws.as_mut()?.reserve(index as usize)?;
    return Some((self.slot.draws.as_ref()?, start));
  }

  /// Report eligible draws, including those beyond query capacity.
  ///
  /// # Arguments
  /// - `index` - Zero-based pass index within this submission.
  ///
  /// # Returns
  /// The number of nonempty draws or zero without detail.
  pub fn draw_count(&self, index: usize) -> u32 {
    return self
      .draws
      .as_ref()
      .and_then(|draws| draws.counts.get(index))
      .copied()
      .unwrap_or_default();
  }

  /// End of the draw portion of the shared mapping, when present.
  ///
  /// # Returns
  /// Exclusive byte offset after the last draw query, or `None` if no draw
  /// queries were written.
  pub(super) fn draw_end(&self) -> Option<u64> {
    let used = self.draws.as_ref()?.used;
    return (used > 0).then_some(OFFSET + u64::from(used) * 8);
  }

  /// Copy only initialized queries. Leave the gap after pass results unused.
  ///
  /// # Arguments
  /// - `encoder` - Command encoder receiving the draw resolve and copy into the
  ///   shared readback buffer.
  pub(super) fn resolve_draws(&self, encoder: &mut wgpu::CommandEncoder) {
    if let (Some(set), Some(end)) = (&self.slot.draws, self.draw_end()) {
      let bytes = end - OFFSET;
      encoder.resolve_query_set(
        set,
        0..(bytes / 8) as u32,
        &self.slot.resolve,
        OFFSET,
      );
      encoder.copy_buffer_to_buffer(
        &self.slot.resolve,
        OFFSET,
        &self.slot.readback,
        OFFSET,
        bytes,
      );
    }
  }

  /// Decode draw pairs after the worker receives a ready pass readback.
  ///
  /// # Arguments
  /// - `durations` - Nanoseconds in submission order. Unavailable, invalid
  ///   and unused samples are cleared to `None`.
  pub fn read_draws(&self, durations: &mut [Option<u64>; DRAWS]) {
    durations.fill(None);
    let Some(end) = self.draw_end() else {
      return;
    };
    if !self
      .mapping
      .as_ref()
      .is_some_and(|flag| flag.load(Ordering::Acquire) == MAPPED)
    {
      return;
    }
    let Ok(view) = self.slot.readback.get_mapped_range(OFFSET..end) else {
      return;
    };
    for (duration, pair) in durations.iter_mut().zip(view.as_chunks::<16>().0) {
      let mut start = [0; 8];
      let mut finish = [0; 8];
      start.copy_from_slice(&pair[..8]);
      finish.copy_from_slice(&pair[8..]);
      *duration = elapsed(
        u64::from_ne_bytes(start),
        u64::from_ne_bytes(finish),
        self.slot.resources.period,
        self.slot.resources.deferred_queue.is_some(),
      );
    }
  }
}

/// Overflow in one submission must never reuse an index or poison the next.
#[test]
fn draw_budget_is_separate_and_restarts_with_each_batch() {
  let mut batch = Batch::default();
  for index in 0..DRAWS {
    assert_eq!(batch.reserve(0), Some(index as u32 * 2));
  }
  assert_eq!(batch.reserve(0), None);
  assert_eq!(batch.reserve(1), None);
  assert_eq!(&batch.counts[..2], &[DRAWS as u32 + 1, 1]);
  assert_eq!(batch.used, DRAWS as u32 * 2);
  assert_eq!(Batch::default().reserve(0), Some(0));
}
