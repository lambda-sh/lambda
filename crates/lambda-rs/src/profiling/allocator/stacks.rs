//! Selection and publication of native allocation stacks.
//!
//! Each bank owns a bounded array prepared before admission. A selected
//! request claims a unique slot. Nothing recycles its addresses until the
//! worker has released the entire bank.

use std::{
  cell::Cell,
  sync::{
    atomic::{
      AtomicBool,
      AtomicU64,
      AtomicUsize,
      Ordering::Relaxed,
    },
    Arc,
    OnceLock,
  },
};

use lambda_platform::stack::{
  StackSlot,
  StackTrace,
  SUPPORTED,
};
use lambda_profiler::{
  StackFrame,
  StackPolicy,
  StackReport,
  StackSample,
  StackStatus,
  STACK_CAPACITY,
};

use super::Change;
use crate::profiling::AllocationStackPolicy;

thread_local! {
  static MATCHES: Cell<bool> = const { Cell::new(false) };
  static IN_AUDIO: Cell<bool> = const { Cell::new(false) };
}

/// Set the innermost scope match outside the allocator.
///
/// # Arguments
/// - `matches` - Whether the active scope matches the configured stack filter.
pub(in crate::profiling) fn select(matches: bool) {
  let _ = MATCHES.try_with(|current| current.set(matches));
}

/// Restore the previous real-time exclusion across nested callbacks.
#[cfg(any(test, feature = "audio-output-device"))]
pub(crate) struct AudioGuard(bool);

#[cfg(any(test, feature = "audio-output-device"))]
impl AudioGuard {
  /// Exclude this thread until callback exit.
  ///
  /// # Returns
  /// A guard that excludes stack walks during the audio callback.
  pub(crate) fn enter() -> Self {
    return Self(IN_AUDIO.try_with(|flag| flag.replace(true)).unwrap_or(true));
  }

  /// Inspect the same exclusion used by the allocator in callback tests.
  ///
  /// # Returns
  /// True when this thread is excluded from stack walking.
  #[cfg(all(test, feature = "audio-output-device"))]
  pub(crate) fn active() -> bool {
    return in_audio();
  }
}

#[cfg(any(test, feature = "audio-output-device"))]
impl Drop for AudioGuard {
  fn drop(&mut self) {
    let _ = IN_AUDIO.try_with(|flag| flag.set(self.0));
  }
}

/// Avoid native walks when thread-local storage is unavailable at teardown.
///
/// # Returns
/// True inside an audio callback or when thread-local state is unavailable.
fn in_audio() -> bool {
  return IN_AUDIO.try_with(Cell::get).unwrap_or(true);
}

/// One preallocated sample written in the allocator and read by the worker.
#[derive(Default)]
struct Slot {
  /// Sequence number among eligible allocations.
  ordinal: AtomicU64,
  /// Requested size of the sampled allocation in bytes.
  bytes: AtomicU64,
  /// Bounded raw addresses published before symbol resolution.
  trace: StackSlot,
}

/// Only the allocator updates these counts. Copy them under the bank's
/// revision check before beginning potentially slow symbol resolution.
#[derive(Default)]
pub(super) struct Counts {
  /// Requests passing the active size and scope filters.
  eligible: u64,
  /// Eligible requests chosen by the sampling policy.
  selected: u64,
  /// Requests excluded to protect real-time callback deadlines.
  excluded_audio: u64,
  /// Selected requests whose stack could not be captured.
  failed: u64,
  /// Requests that bypassed sampling because recording was unsafe.
  skipped: u64,
}

/// Independent admission rules and counters for one allocator bank.
pub(super) struct Store {
  /// Lazy fixed storage allocated before a stack-enabled recording begins.
  slots: OnceLock<Box<[Slot]>>,
  /// Sampling stride. Zero disables collection.
  every: AtomicU64,
  /// Selected remainder within each sampling stride.
  offset: AtomicU64,
  /// Smallest eligible allocation in bytes, inclusive.
  minimum: AtomicU64,
  /// Largest eligible allocation in bytes, inclusive.
  maximum: AtomicU64,
  /// Whether only the configured scope can contribute samples.
  filtered: AtomicBool,
  /// Maximum selected samples retained during this recording.
  capacity: AtomicUsize,
  /// Maximum number of stack frames retained per sample.
  depth: AtomicUsize,
  /// Requests that passed the recording filters.
  eligible: AtomicU64,
  /// Sampling decisions, including any beyond the storage limit.
  selected: AtomicU64,
  /// Requests omitted because they ran inside an audio callback.
  excluded_audio: AtomicU64,
  /// Selected walks that did not yield a usable stack.
  failed: AtomicU64,
  /// Requests excluded because the hook could not observe them safely.
  skipped: AtomicU64,
}

impl Store {
  /// Leave native buffers unallocated until the first selected session.
  ///
  /// # Returns
  /// An inactive stack store with no allocated native frame buffers.
  pub(super) const fn new() -> Self {
    return Self {
      slots: OnceLock::new(),
      every: AtomicU64::new(0),
      offset: AtomicU64::new(0),
      minimum: AtomicU64::new(0),
      maximum: AtomicU64::new(0),
      filtered: AtomicBool::new(false),
      capacity: AtomicUsize::new(0),
      depth: AtomicUsize::new(0),
      eligible: AtomicU64::new(0),
      selected: AtomicU64::new(0),
      excluded_audio: AtomicU64::new(0),
      failed: AtomicU64::new(0),
      skipped: AtomicU64::new(0),
    };
  }

  /// Prepare a validated policy before the bank's activation barrier.
  ///
  /// # Arguments
  /// - `policy` - Stack selection settings for this session, or `None` to
  ///   disable collection.
  pub(super) fn reset(&self, policy: Option<AllocationStackPolicy>) {
    let Some(policy) = policy else {
      self.every.store(0, Relaxed);
      return;
    };
    for counter in [
      &self.eligible,
      &self.selected,
      &self.excluded_audio,
      &self.failed,
      &self.skipped,
    ] {
      counter.store(0, Relaxed);
    }
    if SUPPORTED {
      let slots = self
        .slots
        .get_or_init(|| (0..STACK_CAPACITY).map(|_| Slot::default()).collect());
      for slot in slots.iter().take(policy.capacity) {
        slot.trace.clear();
      }
    }
    self.every.store(policy.every, Relaxed);
    self.offset.store(policy.seed % policy.every, Relaxed);
    self.minimum.store(policy.minimum_bytes, Relaxed);
    self.maximum.store(policy.maximum_bytes, Relaxed);
    self.filtered.store(policy.scope.is_some(), Relaxed);
    self.capacity.store(policy.capacity, Relaxed);
    self.depth.store(policy.depth, Relaxed);
  }

  /// Only successful allocations and new resize layouts are candidates.
  ///
  /// # Arguments
  /// - `change` - Successful heap operation or skipped request to evaluate for
  ///   stack collection.
  #[inline]
  pub(super) fn apply(&self, change: Change) {
    self.observe(change, SUPPORTED, |trace, depth| {
      trace.capture(depth).is_ok()
    });
  }

  /// Claim at most one slot. A full buffer never incurs a native walk.
  ///
  /// # Arguments
  /// - `change` - Allocation outcome to test against the active policy.
  /// - `supported` - Whether the platform provides a bounded stack walker.
  /// - `walk` - Captures addresses into a reserved trace up to the requested
  ///   depth and reports success.
  #[inline]
  fn observe(
    &self,
    change: Change,
    supported: bool,
    walk: impl FnOnce(&mut StackTrace, usize) -> bool,
  ) {
    let every = self.every.load(Relaxed);
    if every == 0 {
      return;
    }

    let bytes = match change {
      Change::Allocate(size)
      | Change::Zeroed(size)
      | Change::Replace(_, size) => size as u64,
      Change::Free(_) => return,
      Change::Skipped => {
        self.skipped.fetch_add(1, Relaxed);
        return;
      }
    };
    if in_audio() {
      self.excluded_audio.fetch_add(1, Relaxed);
      return;
    }
    if bytes < self.minimum.load(Relaxed)
      || bytes > self.maximum.load(Relaxed)
      || (self.filtered.load(Relaxed)
        && !MATCHES.try_with(Cell::get).unwrap_or(false))
    {
      return;
    }

    let ordinal = self.eligible.fetch_add(1, Relaxed);
    if ordinal % every != self.offset.load(Relaxed) {
      return;
    }

    let index = self.selected.fetch_add(1, Relaxed);
    if !supported || index >= self.capacity.load(Relaxed) as u64 {
      return;
    }
    let Some(slot) =
      self.slots.get().and_then(|slots| slots.get(index as usize))
    else {
      self.failed.fetch_add(1, Relaxed);
      return;
    };

    let mut trace = StackTrace::new();
    if !walk(&mut trace, self.depth.load(Relaxed)) {
      self.failed.fetch_add(1, Relaxed);
      return;
    }

    slot.ordinal.store(ordinal, Relaxed);
    slot.bytes.store(bytes, Relaxed);
    slot.trace.publish(&trace);
  }

  /// Copy counters without inspecting frames inside the consistency check.
  ///
  /// # Returns
  /// A snapshot of selection, capture, exclusion and loss counts.
  pub(super) fn counts(&self) -> Counts {
    return Counts {
      eligible: self.eligible.load(Relaxed),
      selected: self.selected.load(Relaxed),
      excluded_audio: self.excluded_audio.load(Relaxed),
      failed: self.failed.load(Relaxed),
      skipped: self.skipped.load(Relaxed),
    };
  }
}

/// Preserve raw addresses if the system cannot describe a frame.
/// Bound the length of each retained symbol even for long generic names.
///
/// # Arguments
/// - `addresses` - Raw program addresses in capture order.
/// - `symbols` - Optional platform symbol descriptions in the same order.
///
/// # Returns
/// Stack frames retaining addresses and bounded symbol text where available.
fn frames(
  addresses: &[usize],
  symbols: Option<Vec<String>>,
) -> Vec<StackFrame> {
  let mut descriptions = symbols.unwrap_or_default().into_iter();
  return addresses
    .iter()
    .map(|&address| {
      let symbol = descriptions
        .next()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.chars().take(192).collect());
      StackFrame {
        address: address as u64,
        symbol,
      }
    })
    .collect();
}

/// Extend a report once per completed slot on the background worker.
/// Later callers can append new requests while symbol resolution runs.
///
/// # Arguments
/// - `output` - Accumulated report extended with newly completed samples.
/// - `policy` - Selection, depth and capacity settings for this recording.
/// - `store` - Leased frame storage when stack collection is available.
/// - `counts` - Consistent snapshot of allocation selection and loss counts.
/// - `supported` - Whether native stack walks are available on this target.
pub(super) fn publish(
  output: &mut Option<StackReport>,
  policy: AllocationStackPolicy,
  store: Option<&Store>,
  counts: Counts,
  supported: bool,
) {
  let report = output.get_or_insert_with(|| StackReport {
    status: if store.is_none() {
      StackStatus::MissingAllocator
    } else if !supported {
      StackStatus::Unsupported
    } else {
      StackStatus::Available
    },
    policy: StackPolicy {
      every: policy.every,
      seed: policy.seed,
      minimum_bytes: policy.minimum_bytes,
      maximum_bytes: policy.maximum_bytes,
      scope: policy.scope.map(str::to_owned),
      capacity: policy.capacity,
      depth: policy.depth,
    },
    eligible: 0,
    selected: 0,
    excluded_audio: 0,
    unsupported: 0,
    failed: 0,
    dropped: 0,
    skipped: 0,
    truncated: 0,
    missing_symbols: 0,
    samples: Vec::new(),
  });
  let start = report.selected.min(policy.capacity as u64) as usize;
  report.eligible = counts.eligible;
  report.selected = counts.selected;
  report.excluded_audio = counts.excluded_audio;
  report.failed = counts.failed;
  report.skipped = counts.skipped;

  if !supported {
    report.unsupported = counts.selected;
    return;
  }
  report.dropped = counts.selected.saturating_sub(policy.capacity as u64);

  let end = counts.selected.min(policy.capacity as u64) as usize;
  let Some(slots) = store.and_then(|storage| storage.slots.get()) else {
    return;
  };

  for slot in slots.iter().take(end).skip(start) {
    let Some(trace) = slot.trace.read() else {
      // A failed attempt consumed this position and incremented failed.
      continue;
    };
    let frames = frames(trace.addresses(), trace.symbols());
    report.missing_symbols +=
      frames.iter().filter(|frame| frame.symbol.is_none()).count() as u64;
    report.truncated += u64::from(trace.truncated());
    report.samples.push(Arc::new(StackSample {
      ordinal: slot.ordinal.load(Relaxed),
      bytes: slot.bytes.load(Relaxed),
      truncated: trace.truncated(),
      frames,
    }));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Missing or incomplete symbols leave every raw frame in place.
  #[test]
  fn retain_unresolved_frames() {
    let missing = frames(&[4, 8], None);
    assert_eq!(missing[1].address, 8);
    assert!(missing.iter().all(|frame| frame.symbol.is_none()));
    let partial = frames(&[9, 10], Some(vec!["known".into()]));
    assert_eq!(partial[0].symbol.as_deref(), Some("known"));
    assert_eq!(partial[1].symbol, None);
  }

  /// Exercise the exclusion before invoking even a mock native walker.
  #[test]
  fn callback_and_unsupported_target_never_walk() {
    let store = Store::new();
    let policy = AllocationStackPolicy {
      every: 1,
      ..Default::default()
    };
    store.reset(Some(policy));
    let forbidden =
      |_: &mut StackTrace, _: usize| -> bool { panic!("unexpected walk") };
    {
      let _outer = AudioGuard::enter();
      {
        let _inner = AudioGuard::enter();
        store.observe(Change::Allocate(1), true, forbidden);
      }
      store.observe(Change::Replace(1, 2), true, forbidden);
    }
    store.observe(Change::Zeroed(2), false, forbidden);
    let mut output = None;
    publish(&mut output, policy, Some(&store), store.counts(), false);
    let report = output.unwrap();
    assert_eq!(report.status, StackStatus::Unsupported);
    assert_eq!(report.excluded_audio, 2);
    assert_eq!(
      (report.eligible, report.selected, report.unsupported),
      (1, 1, 1)
    );
    assert!(report.samples.is_empty());
    assert_eq!(report.dropped, 0);
  }

  /// An earlier stack session cannot leave a walker active in any of
  /// the eight combinations that omit stacks. Use a positive control
  /// before retiring the policy so the callback counter is meaningful.
  #[test]
  fn disabled_stream_never_calls_the_walker() {
    let store = Store::new();
    let calls = Cell::new(0);
    let walk = |_: &mut StackTrace, _: usize| {
      calls.set(calls.get() + 1);
      return false;
    };
    store.reset(Some(AllocationStackPolicy {
      every: 1,
      ..Default::default()
    }));
    if SUPPORTED {
      store.observe(Change::Allocate(64), true, walk);
      assert_eq!(calls.replace(0), 1);
    }
    store.reset(None);
    for _ in 0..129 {
      for change in [
        Change::Allocate(64),
        Change::Zeroed(64),
        Change::Replace(32, 64),
        Change::Free(64),
        Change::Skipped,
      ] {
        store.observe(change, true, walk);
      }
    }
    assert_eq!(calls.get(), 0);
  }

  /// Invalid selections and exhausted capacity must skip the walker.
  #[test]
  fn failed_walk_is_distinct_from_full_or_filtered() {
    let store = Store::new();
    let policy = AllocationStackPolicy {
      every: 2,
      minimum_bytes: 2,
      capacity: 1,
      ..Default::default()
    };
    store.reset(Some(policy));
    let forbidden =
      |_: &mut StackTrace, _: usize| -> bool { panic!("unexpected walk") };
    store.observe(Change::Allocate(1), true, forbidden);
    store.observe(Change::Allocate(2), true, |_, _| false);
    store.observe(Change::Allocate(2), true, forbidden);
    store.observe(Change::Allocate(2), true, forbidden);
    let counts = store.counts();
    assert_eq!((counts.eligible, counts.selected, counts.failed), (3, 2, 1));
    store.reset(None);
    store.observe(Change::Allocate(2), true, forbidden);
    assert_eq!(store.counts().eligible, 3);
  }
}
