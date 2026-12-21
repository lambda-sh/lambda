//! Process sampling is independent of heap accounting and frame boundaries.

use serde::{
  Deserialize,
  Serialize,
};

/// Last completed system query or the reason no measurement exists.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProcessReading {
  /// Waiting for the first response.
  Pending,
  /// No native query exists for this platform.
  Unsupported,
  /// A worker or system query failed. Do not reuse an older byte count.
  Unavailable {
    /// Detection time relative to the session origin.
    at_ns: u64,
  },
  /// A complete measurement, including a genuine zero if reported.
  Sampled {
    /// Completion time relative to the session origin.
    at_ns: u64,
    /// Native byte count without rounding to display units.
    bytes: u64,
  },
}

/// Sampling policy and the latest outcome as of the enclosing summary.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProcessMemory {
  /// Stable platform-specific byte counter key, absent on unsupported hosts.
  pub measure: Option<String>,
  /// Minimum delay between one result and the next request.
  pub interval_ns: u64,
  /// Last query result, separate from cumulative counter statistics.
  pub reading: ProcessReading,
}

impl ProcessMemory {
  /// Calculate freshness against the session clock, even after reopening.
  ///
  /// # Arguments
  /// - `elapsed_ns` - Time at which the snapshot or summary was published.
  ///
  /// # Returns
  /// Sample age in nanoseconds, or `None` without a valid measurement.
  pub fn age_ns(&self, elapsed_ns: u64) -> Option<u64> {
    if let ProcessReading::Sampled { at_ns, .. } = self.reading {
      return elapsed_ns.checked_sub(at_ns);
    }
    return None;
  }

  /// Reject inconsistent source identities and observations from the future.
  ///
  /// # Arguments
  /// - `elapsed_ns` - Session duration in nanoseconds.
  ///
  /// # Returns
  /// True when the source and sample time are consistent with this session.
  pub(crate) fn valid(&self, elapsed_ns: u64) -> bool {
    if self.interval_ns == 0 {
      return false;
    }
    if self.reading == ProcessReading::Unsupported {
      return self.measure.is_none();
    }
    if self
      .measure
      .as_ref()
      .is_none_or(|key| key.trim().is_empty())
    {
      return false;
    }
    return match self.reading {
      ProcessReading::Sampled { at_ns, .. }
      | ProcessReading::Unavailable { at_ns } => at_ns <= elapsed_ns,
      _ => true,
    };
  }
}
