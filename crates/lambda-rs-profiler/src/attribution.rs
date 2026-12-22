//! Requested allocation volume attributed once to the innermost scope.

use std::collections::HashSet;

use serde::{
  Deserialize,
  Serialize,
};

use crate::Stream;

/// Limit on distinct subsystem and name pairs, excluding unscoped requests.
pub const ALLOCATION_SCOPE_LIMIT: usize = 256;

/// Independent coverage of allocation origins for one session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AllocationReport {
  /// No profiling wrapper was observed.
  MissingAllocator,
  /// At least one count exceeded its representation.
  Overflow,
  /// Cumulative requests by origin, excluding frees.
  Measured {
    /// Nonempty groups, including unscoped activity if present.
    groups: Vec<AllocationGroup>,
    /// Missed observations and requests without a valid registered label.
    skipped: u64,
  },
}

/// One exclusive group. Both identity fields are absent for unscoped volume.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AllocationGroup {
  /// Subsystem owning the scope, independently of its timing selection.
  pub stream: Option<Stream>,
  /// Application or engine label.
  pub scope: Option<String>,
  /// Successful allocations, including each replacement once.
  pub allocations: u64,
  /// Requested bytes, counting the full new size on replacement.
  pub bytes: u64,
}

impl AllocationReport {
  /// Reject duplicate groups, partial names and impossible counts on input.
  ///
  /// # Returns
  /// True when every attribution group is unique and its names and counts are
  /// consistent.
  pub(crate) fn valid(&self) -> bool {
    let Self::Measured { groups, .. } = self else {
      return true;
    };
    if groups.len() > ALLOCATION_SCOPE_LIMIT + 1 {
      return false;
    }
    let mut names = HashSet::new();
    let mut named = 0;
    for group in groups {
      let key = (group.stream, group.scope.as_deref());
      match key {
        (None, None) => {}
        (
          Some(
            Stream::Application
            | Stream::Runtime
            | Stream::Render
            | Stream::Physics
            | Stream::Audio,
          ),
          Some(label),
        ) if label.len() <= 256 && !label.trim().is_empty() => {
          named += 1;
        }
        _ => return false,
      }
      if group.allocations == 0
        || group.bytes < group.allocations
        || !names.insert(key)
      {
        return false;
      }
    }
    return named <= ALLOCATION_SCOPE_LIMIT;
  }

  /// Return the cumulative count of missed attribution requests.
  ///
  /// # Returns
  /// Missed requests for a measured report, or zero when no measurements are
  /// present.
  #[cfg(feature = "record")]
  pub(crate) fn skipped(&self) -> u64 {
    return match self {
      Self::Measured { skipped, .. } => *skipped,
      _ => 0,
    };
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A missing origin is valid only as one distinct unscoped group.
  #[test]
  fn require_unique_and_complete_origins() {
    let unscoped = AllocationGroup {
      stream: None,
      scope: None,
      allocations: 1,
      bytes: 16,
    };
    let check =
      |groups| AllocationReport::Measured { groups, skipped: 0 }.valid();
    let mut named = unscoped.clone();
    named.scope = Some("game.loader".into());
    assert!(!check(vec![named.clone()]));
    named.stream = Some(Stream::Application);
    assert!(check(vec![named.clone(), unscoped.clone()]));
    assert!(!check(vec![named.clone(), named]));
    assert!(!check(vec![unscoped.clone(), unscoped]));
  }
}
