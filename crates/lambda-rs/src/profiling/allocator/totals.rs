//! Session-specific counters shared by all threads using the wrapper.
//! The allocator never owns a pointer into a recording or a worker queue.

use std::sync::atomic::{
  AtomicBool,
  AtomicU64,
  Ordering::{
    Acquire,
    Relaxed,
    Release,
    SeqCst,
  },
};

use lambda_profiler::{
  recording::{
    is_recorder_thread,
    HeapSample,
    HeapSource,
  },
  HeapReport,
  HeapTotals,
};

#[cfg(feature = "profiling-allocation-scopes")]
use super::scopes;
#[cfg(feature = "profiling-heap-baseline")]
use super::startup::StartupHeap;
use super::Change;
use crate::profiling::ProfilerError;

const BANK_COUNT: usize = 4;
static BANKS: [Bank; BANK_COUNT] = [const { Bank::new() }; BANK_COUNT];
static OBSERVED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(1);

#[cfg(any(
  feature = "profiling-allocation-scopes",
  feature = "profiling-allocation-stacks"
))]
thread_local! {
  // Heap lease, exclusive scope slot and stack filter match. No lazy allocation.
  static ORIGIN: std::cell::Cell<(u64, usize, bool)> =
    const { std::cell::Cell::new((0, 0, false)) };
}

/// Select the calling thread's attribution for one heap generation.
///
/// # Arguments
/// - `ticket` - Generation owning the scope, or zero to clear selection.
/// - `slot` - Exclusive scope slot, zero when unattributed.
/// - `matches` - Whether the innermost scope passes the stack filter.
#[cfg(any(
  feature = "profiling-allocation-scopes",
  feature = "profiling-allocation-stacks"
))]
pub(in crate::profiling) fn select(ticket: u64, slot: usize, matches: bool) {
  let _ = ORIGIN.try_with(|origin| origin.set((ticket, slot, matches)));
}

/// Fixed storage outlives delayed requests and overlapping finalizers.
struct Bank {
  /// Per-scope counters tied to this bank's recording.
  #[cfg(feature = "profiling-allocation-scopes")]
  scopes: scopes::Slots,
  /// Filtered stack samples kept separate from aggregate allocation totals.
  #[cfg(feature = "profiling-allocation-stacks")]
  stacks: super::stacks::Store,
  /// Whether to update aggregate counters for this lease.
  #[cfg(any(
    feature = "profiling-allocation-scopes",
    feature = "profiling-allocation-stacks"
  ))]
  totals_enabled: AtomicBool,
  /// Exclusive reservation held until the worker finishes reading this bank.
  leased: AtomicBool,
  /// Operations in flight, checked before and after a worker snapshot.
  writers: AtomicU64,
  /// Change sequence used to detect writes during a read.
  revision: AtomicU64,
  /// Sticky flag indicating arithmetic overflow in this recording.
  overflow: AtomicBool,
  /// Count of successful ordinary allocations.
  allocations: AtomicU64,
  /// Count of successful zero-initialized allocations.
  zeroed: AtomicU64,
  /// Count of successful replacements of an existing allocation.
  replacements: AtomicU64,
  /// Count of deallocation operations.
  frees: AtomicU64,
  /// Cumulative requested bytes, including new sizes after replacement.
  allocated: AtomicU64,
  /// Cumulative released bytes, including old sizes before replacement.
  freed: AtomicU64,
  /// Operations that could not be observed safely.
  skipped: AtomicU64,
}

impl Bank {
  /// Create an unleased bank without entering the global allocator.
  ///
  /// # Returns
  /// Static counter storage ready to be prepared for a recording.
  const fn new() -> Self {
    return Self {
      #[cfg(feature = "profiling-allocation-scopes")]
      scopes: scopes::Slots::new(),
      #[cfg(feature = "profiling-allocation-stacks")]
      stacks: super::stacks::Store::new(),
      #[cfg(any(
        feature = "profiling-allocation-scopes",
        feature = "profiling-allocation-stacks"
      ))]
      totals_enabled: AtomicBool::new(true),
      leased: AtomicBool::new(false),
      writers: AtomicU64::new(0),
      revision: AtomicU64::new(0),
      overflow: AtomicBool::new(false),
      allocations: AtomicU64::new(0),
      zeroed: AtomicU64::new(0),
      replacements: AtomicU64::new(0),
      frees: AtomicU64::new(0),
      allocated: AtomicU64::new(0),
      freed: AtomicU64::new(0),
      skipped: AtomicU64::new(0),
    };
  }

  /// Only the new lease can reset counts. A delayed caller may still touch
  /// the writer count, but cannot pass the generation check.
  fn reset(&self) {
    for counter in [
      &self.allocations,
      &self.zeroed,
      &self.replacements,
      &self.frees,
      &self.allocated,
      &self.freed,
      &self.skipped,
    ] {
      counter.store(0, Relaxed);
    }
    self.overflow.store(false, Relaxed);
  }

  /// Record overflow independently so a wrapped count is never published.
  ///
  /// # Arguments
  /// - `counter` - Atomic heap counter to increment.
  /// - `amount` - Unsigned increment in the counter's own units.
  #[inline]
  fn add(&self, counter: &AtomicU64, amount: u64) {
    if counter.fetch_add(amount, Relaxed) > u64::MAX - amount {
      self.overflow.store(true, Relaxed);
    }
  }

  /// A successful replacement contributes both layouts as one transaction.
  ///
  /// # Arguments
  /// - `change` - Heap operation contributing its request count and size
  ///   changes.
  fn apply(&self, change: Change) {
    #[cfg(any(
      feature = "profiling-allocation-scopes",
      feature = "profiling-allocation-stacks"
    ))]
    if !self.totals_enabled.load(Relaxed) {
      return;
    }
    match change {
      Change::Allocate(size) | Change::Zeroed(size) => {
        self.add(&self.allocations, 1);
        self.add(&self.allocated, size as u64);
        if matches!(change, Change::Zeroed(_)) {
          self.add(&self.zeroed, 1);
        }
      }
      Change::Replace(old, new) => {
        self.add(&self.replacements, 1);
        self.add(&self.frees, 1);
        self.add(&self.freed, old as u64);
        self.add(&self.allocations, 1);
        self.add(&self.allocated, new as u64);
      }
      Change::Free(size) => {
        self.add(&self.frees, 1);
        self.add(&self.freed, size as u64);
      }
      Change::Skipped => self.add(&self.skipped, 1),
    }
  }

  /// Reject partial transactions by checking both active and intervening
  /// writers. A reader retries on a future poll without delaying a writer.
  ///
  /// # Returns
  /// A measured or overflow report, or `None` if a concurrent update requires a
  /// retry.
  fn snapshot(&self) -> Option<HeapReport> {
    let revision = self.revision.load(SeqCst);
    if self.writers.load(SeqCst) != 0 {
      return None;
    }
    let allocated_bytes = self.allocated.load(Relaxed);
    let freed_bytes = self.freed.load(Relaxed);
    let net = i128::from(allocated_bytes) - i128::from(freed_bytes);
    let totals = HeapTotals {
      allocations: self.allocations.load(Relaxed),
      zeroed_allocations: self.zeroed.load(Relaxed),
      reallocations: self.replacements.load(Relaxed),
      frees: self.frees.load(Relaxed),
      allocated_bytes,
      freed_bytes,
      skipped: self.skipped.load(Relaxed),
      ..HeapTotals::default()
    };
    let overflow = self.overflow.load(Relaxed);
    // Keep the count reads between the two admission checks on weakly
    // ordered processors as well as on the development host.
    std::sync::atomic::fence(SeqCst);
    if self.writers.load(SeqCst) != 0 || revision != self.revision.load(SeqCst)
    {
      return None;
    }
    let Ok(net_bytes) = i64::try_from(net) else {
      return Some(HeapReport::Overflow);
    };
    if overflow {
      return Some(HeapReport::Overflow);
    }
    return Some(HeapReport::Measured(HeapTotals {
      net_bytes,
      ..totals
    }));
  }
}

/// Identify wrapper use even when the application never starts a recording.
/// The first wrapped request publishes availability without allocating.
///
/// # Returns
/// An admission ticket, or zero when recording is inactive or this thread
/// belongs to the recorder.
#[inline]
pub(super) fn begin() -> u64 {
  if !OBSERVED.load(Relaxed) {
    OBSERVED.store(true, Release);
  }
  let ticket = ACTIVE.load(Acquire);
  if ticket == 0 || is_recorder_thread() {
    return 0;
  }
  return ticket;
}

/// Check admission after forwarding. Never hold a writer slot while the
/// application allocator executes or admit a late result into a restart.
///
/// # Arguments
/// - `ticket` - Admission generation observed before calling the allocator.
/// - `change` - Outcome to apply only if the same generation is still active.
#[inline]
pub(super) fn finish(ticket: u64, change: Change) {
  let bank = &BANKS[ticket as usize % BANK_COUNT];
  bank.writers.fetch_add(1, SeqCst);
  if ACTIVE.load(SeqCst) == ticket && ticket != 0 {
    #[cfg(any(
      feature = "profiling-allocation-scopes",
      feature = "profiling-allocation-stacks"
    ))]
    {
      let (generation, _slot, _matches) =
        ORIGIN.try_with(std::cell::Cell::get).unwrap_or_default();
      #[cfg(feature = "profiling-allocation-scopes")]
      bank
        .scopes
        .apply(change, if generation == ticket { _slot } else { 0 });
      #[cfg(feature = "profiling-allocation-stacks")]
      bank.stacks.apply(change, generation == ticket && _matches);
    }
    bank.apply(change);
    bank.revision.fetch_add(1, SeqCst);
  }
  bank.writers.fetch_sub(1, SeqCst);
}

/// Identify missing wrapper support using the same signal as admission.
///
/// # Returns
/// Installation guidance if the allocator wrapper has not been observed,
/// otherwise `None`.
pub(in crate::profiling) fn diagnostic() -> Option<&'static str> {
  return (!OBSERVED.load(Acquire)).then_some(
    "install ProfilingAllocator around the application's \
     global allocator to record the selected heap streams",
  );
}

/// Claim a bounded set of counters before starting the recorder.
///
/// # Arguments
/// - `totals` - Whether to count allocation requests and byte changes.
/// - `opening` - Startup balance read before recorder setup when baseline
///   accounting is compiled.
/// - `names` - Optional shared label table for allocation attribution.
/// - `policy` - Optional selection policy for stack collection.
///
/// # Returns
/// An activation ticket and worker source, with ticket zero for a missing
/// wrapper.
///
/// # Errors
/// Reports exhausted generation identifiers or banks still draining prior
/// sessions.
pub(in crate::profiling) fn prepare(
  totals: bool,
  #[cfg(feature = "profiling-heap-baseline")] opening: StartupHeap,
  #[cfg(feature = "profiling-allocation-scopes")] names: Option<scopes::Names>,
  #[cfg(feature = "profiling-allocation-stacks")] policy: Option<
    crate::profiling::AllocationStackPolicy,
  >,
) -> Result<(u64, Box<dyn HeapSource>), ProfilerError> {
  let source = |bank| Source {
    bank,
    totals,
    #[cfg(feature = "profiling-heap-baseline")]
    opening,
    #[cfg(feature = "profiling-allocation-scopes")]
    names: names.clone(),
    #[cfg(feature = "profiling-allocation-stacks")]
    policy,
    #[cfg(feature = "profiling-allocation-scopes")]
    published: std::cell::Cell::new(None),
  };

  if diagnostic().is_some() {
    return Ok((0, Box::new(source(None))));
  }

  let generation = GENERATION
    .try_update(Relaxed, Relaxed, |current| {
      return (current < u64::MAX / BANK_COUNT as u64).then(|| current + 1);
    })
    .map_err(|_| {
      ProfilerError::Recording("heap session identifiers exhausted".into())
    })?;
  for (index, bank) in BANKS.iter().enumerate() {
    if bank
      .leased
      .compare_exchange(false, true, Acquire, Relaxed)
      .is_ok()
    {
      bank.reset();
      let ticket = generation * BANK_COUNT as u64 + index as u64;
      #[cfg(feature = "profiling-allocation-scopes")]
      bank.scopes.reset(names.is_some());
      #[cfg(feature = "profiling-allocation-stacks")]
      bank.stacks.reset(policy);
      #[cfg(any(
        feature = "profiling-allocation-scopes",
        feature = "profiling-allocation-stacks"
      ))]
      bank.totals_enabled.store(totals, Relaxed);
      let source = source(Some(bank));
      return Ok((ticket, Box::new(source)));
    }
  }

  return Err(ProfilerError::Recording(
    "heap counters are still draining, wait for an earlier recording".into(),
  ));
}

/// Open the measurement window after all recording setup allocations.
///
/// # Arguments
/// - `ticket` - Reservation ticket for the fully prepared recording.
pub(in crate::profiling) fn activate(ticket: u64) {
  ACTIVE.store(ticket, SeqCst);
}

/// Close admission before the caller releases any recorder storage.
pub(in crate::profiling) fn deactivate() {
  ACTIVE.store(0, SeqCst);
}

/// The worker releases this lease after reading the final counts.
struct Source {
  /// Bank reserved by this recording, absent when tracking is unavailable.
  bank: Option<&'static Bank>,
  /// Filter and sampling settings used to interpret the retained stacks.
  #[cfg(feature = "profiling-allocation-stacks")]
  policy: Option<crate::profiling::AllocationStackPolicy>,
  /// Whether aggregate allocation totals should appear in the report.
  totals: bool,
  /// Live requested bytes and coverage at the start of the recording.
  #[cfg(feature = "profiling-heap-baseline")]
  opening: StartupHeap,
  /// Shared attribution labels kept alive for the worker.
  #[cfg(feature = "profiling-allocation-scopes")]
  names: Option<scopes::Names>,
  /// Last revision whose scope statistics were successfully published.
  #[cfg(feature = "profiling-allocation-scopes")]
  published: std::cell::Cell<Option<u64>>,
}

impl Source {
  /// Retain the pre-setup balance through asynchronous finalization.
  ///
  /// # Arguments
  /// - `bank` - Counter storage leased to the recording being finalized.
  ///
  /// # Returns
  /// Heap totals or overflow status, or `None` while a concurrent update
  /// prevents a consistent read.
  fn totals(&self, bank: &Bank) -> Option<HeapReport> {
    let report = bank.snapshot()?;
    #[cfg(feature = "profiling-heap-baseline")]
    if let HeapReport::Measured(mut totals) = report {
      self.opening.include(&mut totals);
      return Some(HeapReport::Measured(totals));
    }
    return Some(report);
  }
}

impl HeapSource for Source {
  #[cfg(feature = "profiling-allocation-stacks")]
  fn read_stacks(
    &self,
    output: &mut Option<lambda_profiler::StackReport>,
  ) -> bool {
    let Some(policy) = self.policy else {
      return true;
    };
    let counts = if let Some(bank) = self.bank {
      let revision = bank.revision.load(SeqCst);
      if bank.writers.load(SeqCst) != 0 {
        return false;
      }
      let counts = bank.stacks.counts();
      std::sync::atomic::fence(SeqCst);
      if bank.writers.load(SeqCst) != 0
        || bank.revision.load(SeqCst) != revision
      {
        return false;
      }
      counts
    } else {
      super::stacks::Counts::default()
    };
    super::stacks::publish(
      output,
      policy,
      self.bank.map(|bank| &bank.stacks),
      counts,
      lambda_platform::stack::SUPPORTED,
    );
    return true;
  }

  fn read(&self) -> Option<HeapSample> {
    let Some(bank) = self.bank else {
      return Some(HeapSample {
        totals: self.totals.then_some(HeapReport::MissingAllocator),
        #[cfg(feature = "profiling-allocation-scopes")]
        scopes: self
          .names
          .as_ref()
          .map(|_| lambda_profiler::AllocationReport::MissingAllocator),
        #[cfg(not(feature = "profiling-allocation-scopes"))]
        scopes: None,
      });
    };
    #[cfg(feature = "profiling-allocation-scopes")]
    let revision = bank.revision.load(SeqCst);
    let totals = if self.totals {
      Some(self.totals(bank)?)
    } else {
      None
    };
    #[cfg(feature = "profiling-allocation-scopes")]
    if let Some(names) = &self.names {
      if self.published.get() != Some(revision) {
        if bank.writers.load(SeqCst) != 0 {
          return None;
        }
        let report = bank.scopes.snapshot(names);
        std::sync::atomic::fence(SeqCst);
        if bank.writers.load(SeqCst) != 0
          || bank.revision.load(SeqCst) != revision
        {
          return None;
        }
        self.published.set(Some(revision));
        return Some(HeapSample {
          totals,
          scopes: Some(report),
        });
      }
    }
    return Some(HeapSample {
      totals,
      scopes: None,
    });
  }
}

impl Drop for Source {
  fn drop(&mut self) {
    if let Some(bank) = self.bank {
      bank.leased.store(false, Release);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A request returning after a restart must not affect the next session.
  #[test]
  fn stale_ticket_cannot_write_to_reused_bank() {
    OBSERVED.store(true, Release);
    let (first, previous) = prepare(
      true,
      #[cfg(feature = "profiling-heap-baseline")]
      StartupHeap::Disabled,
      #[cfg(feature = "profiling-allocation-scopes")]
      None,
      #[cfg(feature = "profiling-allocation-stacks")]
      None,
    )
    .unwrap();
    activate(first);
    let delayed = begin();
    deactivate();
    drop(previous);
    let (second, current) = prepare(
      true,
      #[cfg(feature = "profiling-heap-baseline")]
      StartupHeap::Disabled,
      #[cfg(feature = "profiling-allocation-scopes")]
      None,
      #[cfg(feature = "profiling-allocation-stacks")]
      None,
    )
    .unwrap();
    activate(second);
    finish(delayed, Change::Allocate(128));
    deactivate();
    assert_eq!(
      current.read().unwrap().totals,
      Some(HeapReport::Measured(HeapTotals::default()))
    );
  }

  /// A concurrent write delays publication. An overflow invalidates the
  /// balance until the next owner resets its counters.
  #[test]
  fn transaction_and_overflow_boundaries() {
    let bank = Bank::new();
    bank.apply(Change::Replace(128, 64));
    let Some(HeapReport::Measured(totals)) = bank.snapshot() else {
      panic!("expected complete counts");
    };
    assert_eq!(totals.net_bytes, -64);
    bank.writers.store(1, SeqCst);
    assert!(bank.snapshot().is_none());
    bank.writers.store(0, SeqCst);
    bank.allocated.store(u64::MAX, Relaxed);
    bank.apply(Change::Allocate(1));
    assert_eq!(bank.snapshot(), Some(HeapReport::Overflow));
    bank.reset();
    assert_eq!(
      bank.snapshot(),
      Some(HeapReport::Measured(HeapTotals::default()))
    );
  }
}
