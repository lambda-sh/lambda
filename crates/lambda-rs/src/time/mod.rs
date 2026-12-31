//! Fixed-interval callbacks driven by caller-supplied elapsed time.
//!
//! Keep one clock per simulation. Each advance bounds work independently
//! of the number of missed ticks. A clock never requests a wakeup.

use std::{
  error::Error,
  fmt::{
    self,
    Display,
    Formatter,
  },
  time::Duration,
};

/// Handling of whole intervals left unstarted after an advance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickRetention {
  /// Drop all unstarted whole intervals and preserve the fraction.
  Discard,
  /// Carry at most this many whole intervals. Zero discards them all.
  KeepUpTo(u32),
  /// Carry every unstarted interval, even under sustained overload.
  KeepAll,
}

/// Invalid final settings for a fixed-step clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixedStepConfigError {
  /// The duration of one tick is zero.
  ZeroInterval,
  /// No callback would be allowed to start.
  ZeroTickLimit,
}

impl Display for FixedStepConfigError {
  /// Describe the rejected setting and its permitted range.
  ///
  /// # Arguments
  /// - `formatter` - Destination for the diagnostic.
  ///
  /// # Returns
  /// Success after writing the message.
  ///
  /// # Errors
  /// Returns the destination's formatting error.
  fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
    return formatter.write_str(match self {
      Self::ZeroInterval => "tick interval must be at least 1 ns",
      Self::ZeroTickLimit => "tick limit must be at least 1 tick per update",
    });
  }
}

impl Error for FixedStepConfigError {}

/// Accounting for a single advance, including any failed callback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedStepReport {
  /// Intervals charged immediately before invoking the callback.
  pub started: u32,
  /// Started callbacks that returned success.
  pub completed: u32,
  /// Whole intervals carried to the next advance.
  pub retained: Duration,
  /// Unspent time strictly shorter than one interval.
  pub remainder: Duration,
  /// Whole intervals discarded by the retention policy.
  pub dropped: Duration,
}

/// Failure to accept elapsed time or complete a tick.
#[derive(Debug, PartialEq, Eq)]
pub enum FixedStepError<E> {
  /// Adding these durations would exceed the range of `Duration`.
  TimeOverflow {
    /// Previously retained time including its fraction, left unchanged.
    pending: Duration,
    /// Rejected increment. A smaller increment may fit.
    elapsed: Duration,
  },
  /// The callback failed after its interval was charged.
  Tick {
    /// Original application error, without conversion.
    source: E,
    /// Final accounting. The one-based failed tick is `report.started`.
    report: FixedStepReport,
  },
}

impl<E: Display> Display for FixedStepError<E> {
  /// Describe the rejected time or the failed tick and its accounting.
  ///
  /// # Arguments
  /// - `formatter` - Destination for the diagnostic.
  ///
  /// # Returns
  /// Success after writing the message.
  ///
  /// # Errors
  /// Returns the destination's formatting error.
  fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
    return match self {
      Self::TimeOverflow { pending, elapsed } => write!(
        formatter,
        "cannot add {elapsed:?} to {pending:?} pending, try a smaller advance"
      ),
      Self::Tick { source, report } => write!(
        formatter,
        "fixed tick {} failed: {source} ({report:?})",
        report.started
      ),
    };
  }
}

impl<E: Error + 'static> Error for FixedStepError<E> {
  /// Expose the original application error.
  ///
  /// # Returns
  /// The callback failure, or `None` for duration overflow.
  fn source(&self) -> Option<&(dyn Error + 'static)> {
    return match self {
      Self::Tick { source, .. } => Some(source),
      Self::TimeOverflow { .. } => None,
    };
  }
}

/// Configuration for a clock with a caller-selected tick interval.
#[derive(Debug)]
pub struct FixedStepSchedulerBuilder {
  /// Duration charged per started callback.
  interval: Duration,
  /// Maximum number of callbacks per advance.
  limit: u32,
  /// Policy for unstarted whole intervals.
  retention: TickRetention,
}

impl FixedStepSchedulerBuilder {
  /// Configure up to four ticks per advance with excess time discarded.
  ///
  /// # Arguments
  /// - `interval` - Duration of one full tick. Must be positive at build.
  ///
  /// # Returns
  /// A builder that validates settings on [build](Self::build).
  pub fn new(interval: Duration) -> Self {
    return Self {
      interval,
      limit: 4,
      retention: TickRetention::Discard,
    };
  }

  /// Replace the callback budget.
  ///
  /// # Arguments
  /// - `limit` - Positive maximum number of ticks per advance.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_max_ticks_per_update(mut self, limit: u32) -> Self {
    self.limit = limit;
    return self;
  }

  /// Set the disposition of unstarted whole ticks.
  ///
  /// # Arguments
  /// - `policy` - Retention after a limit or callback failure.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_retention(mut self, policy: TickRetention) -> Self {
    self.retention = policy;
    return self;
  }

  /// Validate the interval before the tick limit.
  ///
  /// # Returns
  /// An independent clock with no pending time.
  ///
  /// # Errors
  /// Returns the first zero setting in validation order.
  pub fn build(self) -> Result<FixedStepScheduler, FixedStepConfigError> {
    if self.interval.is_zero() {
      return Err(FixedStepConfigError::ZeroInterval);
    }
    if self.limit == 0 {
      return Err(FixedStepConfigError::ZeroTickLimit);
    }

    return Ok(FixedStepScheduler {
      settings: self,
      pending: Duration::ZERO,
    });
  }
}

/// A clock that bounds callback count and retains fractional progress.
#[derive(Debug)]
pub struct FixedStepScheduler {
  /// Validated settings, immutable for the lifetime of the clock.
  settings: FixedStepSchedulerBuilder,
  /// Retained whole time and remainder combined.
  pending: Duration,
}

impl FixedStepScheduler {
  /// Read the fixed tick duration.
  ///
  /// # Returns
  /// The positive interval passed to every callback.
  pub fn interval(&self) -> Duration {
    return self.settings.interval;
  }

  /// Dispatch due ticks synchronously and account for all supplied time.
  ///
  /// Each started callback consumes its interval even on failure. A
  /// callback may already have changed state. The clock never retries it.
  ///
  /// # Arguments
  /// - `elapsed` - Additional time, possibly zero to drain retained ticks.
  /// - `tick` - Fallible operation receiving one fixed interval per call.
  ///
  /// # Returns
  /// The completed work and remaining or discarded time, even if idle.
  ///
  /// # Errors
  /// Overflow leaves the clock untouched and runs no callbacks. The first
  /// callback failure stops dispatch and includes the committed report.
  pub fn advance<E>(
    &mut self,
    elapsed: Duration,
    mut tick: impl FnMut(Duration) -> Result<(), E>,
  ) -> Result<FixedStepReport, FixedStepError<E>> {
    let total = self.pending.checked_add(elapsed).ok_or(
      FixedStepError::TimeOverflow {
        pending: self.pending,
        elapsed,
      },
    )?;
    let interval = self.interval();
    let width = interval.as_nanos();
    let due = total.as_nanos() / width;
    let budget = due.min(u128::from(self.settings.limit)) as u32;
    let mut report = FixedStepReport::default();
    let mut failure = None;

    for _ in 0..budget {
      report.started += 1;
      if let Err(source) = tick(interval) {
        failure = Some(source);
        break;
      }
      report.completed += 1;
    }

    let unstarted = due - u128::from(report.started);
    let keep = match self.settings.retention {
      TickRetention::Discard => 0,
      TickRetention::KeepUpTo(limit) => unstarted.min(u128::from(limit)),
      TickRetention::KeepAll => unstarted,
    };

    report.remainder = duration_from_nanos(total.as_nanos() - due * width);
    report.retained = duration_from_nanos(keep * width);
    report.dropped = duration_from_nanos((unstarted - keep) * width);
    self.pending = report.retained + report.remainder;

    if let Some(source) = failure {
      return Err(FixedStepError::Tick { source, report });
    }
    return Ok(report);
  }
}

/// Split a portion of an existing duration without narrowing total nanos.
///
/// # Arguments
/// - `nanos` - Nanoseconds bounded by the checked total for this advance.
///
/// # Returns
/// The same time expressed as whole seconds and fractional nanoseconds.
fn duration_from_nanos(nanos: u128) -> Duration {
  const NANOS_PER_SECOND: u128 = 1_000_000_000;
  return Duration::new(
    (nanos / NANOS_PER_SECOND) as u64,
    (nanos % NANOS_PER_SECOND) as u32,
  );
}

#[cfg(test)]
mod tests;
