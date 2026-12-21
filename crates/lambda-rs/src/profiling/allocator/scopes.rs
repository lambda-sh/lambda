//! Keep name registration on scope entry and copying on the consumer.
//! The allocator reads only a constant-initialized index and fixed counters.

use std::{
  cell::Cell,
  collections::HashMap,
  sync::{
    atomic::{
      AtomicBool,
      AtomicU64,
      Ordering::Relaxed,
    },
    Arc,
    OnceLock,
  },
};

use lambda_profiler::{
  AllocationGroup,
  AllocationReport,
  Stream,
  ALLOCATION_SCOPE_LIMIT,
};

use super::Change;

type Name = (Stream, &'static str);
const UNKNOWN: usize = ALLOCATION_SCOPE_LIMIT + 1;
thread_local! {
  static CURRENT: Cell<usize> = const { Cell::new(0) };
}

/// Shared by registered producers. Each slot accepts a single label.
pub(in crate::profiling) type Names = Arc<[NameSlot]>;

/// Only the thread that claims a vacant slot writes its label. Readers
/// never wait for the writer, even if it is preempted during publication.
#[derive(Default)]
pub(in crate::profiling) struct NameSlot {
  /// Whether a producer has reserved this label position.
  claimed: AtomicBool,
  /// Stream and static scope name installed once for this position.
  label: OnceLock<Name>,
}

/// Allocate labels before enabling the allocator hook.
///
/// # Returns
/// Shared, fixed-capacity table for the session's allocation labels.
pub(in crate::profiling) fn names() -> Names {
  return (0..ALLOCATION_SCOPE_LIMIT)
    .map(|_| NameSlot::default())
    .collect();
}

/// A bounded lookup used only outside the allocator.
pub(in crate::profiling) struct Registry {
  /// Fixed set of scope labels shared across registered threads.
  names: Names,
  /// Local lookup from a scope identity to its shared slot.
  indices: HashMap<Name, usize>,
}

impl Registry {
  /// Reserve enough space for every valid label before recording starts.
  ///
  /// # Arguments
  /// - `names` - Label table shared by all threads in this recording.
  ///
  /// # Returns
  /// A thread-local registry with reserved space for the shared labels.
  pub(in crate::profiling) fn new(names: Names) -> Self {
    return Self {
      names,
      indices: HashMap::with_capacity(ALLOCATION_SCOPE_LIMIT),
    };
  }

  /// Publish a label before its first request. Use an explicit lost slot
  /// for invalid or excess labels so the parent never inherits their bytes.
  ///
  /// # Arguments
  /// - `stream` - Stream owning the active scope.
  /// - `label` - Static name to register or reuse.
  ///
  /// # Returns
  /// The selected one-based slot or the unknown slot if the name cannot be
  /// registered.
  pub(in crate::profiling) fn enter(
    &mut self,
    stream: Stream,
    label: &'static str,
  ) -> usize {
    let key = (stream, label);
    let index = if label.len() > 256 || label.trim().is_empty() {
      UNKNOWN
    } else if let Some(existing) = self.indices.get(&key) {
      *existing
    } else {
      // Workers discover labels in different orders. Only scan the fixed
      // table on first use, then retain the shared slot in the local cache.
      let mut index = UNKNOWN;
      for (position, slot) in self.names.iter().enumerate() {
        if let Some(existing) = slot.label.get() {
          if *existing != key {
            continue;
          }
        } else if !slot.claimed.swap(true, Relaxed) {
          let _ = slot.label.set(key);
        } else {
          // The previous label is still unknown. Report skipped requests
          // rather than claiming another slot for a possible duplicate.
          break;
        }
        index = position + 1;
        break;
      }
      if index != UNKNOWN {
        self.indices.insert(key, index);
      }
      index
    };
    select(index);
    return index;
  }
}

/// Restore the parent slot on normal exit, early return or abandoned guards.
///
/// # Arguments
/// - `index` - Previously selected attribution slot, including the unscoped or
///   unknown slot.
pub(in crate::profiling) fn select(index: usize) {
  let _ = CURRENT.try_with(|current| current.set(index));
}

/// Allocation traffic charged to one scope, independent of later frees.
struct Volume {
  /// Successful allocation requests attributed to this slot.
  allocations: AtomicU64,
  /// Cumulative requested bytes for those allocations.
  bytes: AtomicU64,
}

/// A session owns the same generation lease as its optional heap totals.
/// Slot zero collects requests outside registered scopes on every thread.
pub(super) struct Slots {
  /// Whether the current lease records allocation attribution.
  enabled: AtomicBool,
  /// Requests that could not be charged to a valid slot.
  skipped: AtomicU64,
  /// Sticky flag indicating that an attribution counter wrapped.
  overflow: AtomicBool,
  /// Per-scope totals with slot zero reserved for unattributed requests.
  values: [Volume; ALLOCATION_SCOPE_LIMIT + 1],
}

impl Slots {
  /// Prepare the fixed attribution array before entering allocator callbacks.
  ///
  /// # Returns
  /// Disabled slots containing no allocation volume.
  pub(super) const fn new() -> Self {
    return Self {
      enabled: AtomicBool::new(false),
      skipped: AtomicU64::new(0),
      overflow: AtomicBool::new(false),
      values: [const {
        Volume {
          allocations: AtomicU64::new(0),
          bytes: AtomicU64::new(0),
        }
      }; ALLOCATION_SCOPE_LIMIT + 1],
    };
  }

  /// Reinitialize the unused bank before publishing its generation.
  ///
  /// # Arguments
  /// - `enabled` - Whether to collect scope attribution during the next
  ///   recording.
  pub(super) fn reset(&self, enabled: bool) {
    self.enabled.store(enabled, Relaxed);
    if enabled {
      for value in &self.values {
        value.allocations.store(0, Relaxed);
        value.bytes.store(0, Relaxed);
      }
      self.skipped.store(0, Relaxed);
      self.overflow.store(false, Relaxed);
    }
  }

  /// Update exactly one origin. A release never establishes a new origin.
  ///
  /// # Arguments
  /// - `change` - Allocator outcome to attribute to the current origin.
  pub(super) fn apply(&self, change: Change) {
    if !self.enabled.load(Relaxed) {
      return;
    }
    let size = match change {
      Change::Allocate(size)
      | Change::Zeroed(size)
      | Change::Replace(_, size) => size as u64,
      Change::Free(_) => return,
      Change::Skipped => {
        self.skip();
        return;
      }
    };
    let index = CURRENT.try_with(Cell::get).unwrap_or(UNKNOWN);
    let Some(value) = self.values.get(index) else {
      self.skip();
      return;
    };
    let count = value.allocations.fetch_add(1, Relaxed);
    let bytes = value.bytes.fetch_add(size, Relaxed);
    if count == u64::MAX || bytes > u64::MAX - size {
      self.overflow.store(true, Relaxed);
    }
  }

  /// Retain the gap even if its count exceeds the supported representation.
  fn skip(&self) {
    if self.skipped.fetch_add(1, Relaxed) == u64::MAX {
      self.overflow.store(true, Relaxed);
    }
  }

  /// Materialize only populated groups on the recorder thread. The caller
  /// checks the bank revision before publishing this result.
  ///
  /// # Arguments
  /// - `names` - Published table associating occupied slots with stream and
  ///   scope names.
  ///
  /// # Returns
  /// An owned attribution report with measured groups and skipped requests.
  pub(super) fn snapshot(&self, names: &Names) -> AllocationReport {
    if self.overflow.load(Relaxed) {
      return AllocationReport::Overflow;
    }
    let mut groups = Vec::new();
    for (index, value) in self.values.iter().enumerate() {
      let allocations = value.allocations.load(Relaxed);
      if allocations == 0 {
        continue;
      }
      let (stream, scope) = if index == 0 {
        (None, None)
      } else if let Some(&(stream, label)) = names[index - 1].label.get() {
        (Some(stream), Some(label.to_owned()))
      } else {
        return AllocationReport::Overflow;
      };
      groups.push(AllocationGroup {
        stream,
        scope,
        allocations,
        bytes: value.bytes.load(Relaxed),
      });
    }
    return AllocationReport::Measured {
      groups,
      skipped: self.skipped.load(Relaxed),
    };
  }
}
