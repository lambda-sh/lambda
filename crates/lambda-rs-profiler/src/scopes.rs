//! Aggregate completed spans without adding parallel work to elapsed time.

use std::{
  borrow::Borrow,
  collections::BTreeMap,
};

use serde::{
  Deserialize,
  Serialize,
};

use crate::{
  FrameId,
  MetricId,
  ScopeId,
  SummaryError,
  ThreadId,
  Timestamp,
};

/// One completed operation, measured relative to its session origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScopeSpan {
  /// Producer that owns the nesting stack.
  pub thread: ThreadId,
  /// Initiating update when the operation belongs to a frame.
  pub frame: Option<FrameId>,
  /// Registered scope definition.
  pub metric: MetricId,
  /// Local entry sequence, unique on this thread.
  pub id: ScopeId,
  /// Direct enclosing scope on the same thread.
  pub parent: Option<ScopeId>,
  /// Inclusive entry point.
  pub start_ns: Timestamp,
  /// Exclusive exit point.
  pub end_ns: Timestamp,
  /// Direct child entries observed before any queue loss.
  pub child_count: u32,
}

/// Cumulative timing for a named operation across all its invocations.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ScopeTotals {
  /// Definition shared by these invocations.
  pub metric: MetricId,
  /// Number of completed operations.
  pub count: u64,
  /// Accumulated durations, including child work.
  pub inclusive_ns: u64,
  /// Accumulated exclusive durations, absent if any child is missing.
  pub self_ns: Option<u64>,
}

/// Subtract the union of direct child intervals exactly once. Out-of-order
/// arrival is expected, and a missing child makes self time unknowable.
///
/// # Arguments
/// - `span` - Parent interval and declared child count.
/// - `children` - Observed direct children, sorted in place by start time.
///
/// # Returns
/// Self time in nanoseconds, or `None` when a declared child is missing.
///
/// # Errors
/// Reports excess children or a child extending outside the parent.
pub(crate) fn exclusive_time(
  span: &ScopeSpan,
  children: &mut [impl Borrow<ScopeSpan>],
) -> Result<Option<u64>, SummaryError> {
  if children.len() > span.child_count as usize {
    return Err(SummaryError::Invalid(format!(
      "scope {:?} has more children than declared",
      span.id
    )));
  }
  children.sort_unstable_by_key(|child| child.borrow().start_ns);
  let mut cursor = span.start_ns;
  let mut exclusive = 0;
  for child in children.iter() {
    let child = child.borrow();
    if child.start_ns < span.start_ns || child.end_ns > span.end_ns {
      return Err(SummaryError::Invalid(format!(
        "child {:?} extends outside scope {:?}",
        child.id, span.id
      )));
    }
    exclusive += child.start_ns.0.saturating_sub(cursor.0);
    cursor = cursor.max(child.end_ns);
  }
  exclusive += span.end_ns.0 - cursor.0;
  return Ok(
    (children.len() == span.child_count as usize).then_some(exclusive),
  );
}

/// Combine one session's completed scopes in metric order.
///
/// A child may outlive the retention of its parent. Such a child keeps its
/// own measurement. Nesting references never cross producer boundaries.
///
/// # Arguments
/// - `spans` - Completed operations in arbitrary delivery order.
///
/// # Returns
/// One total per observed metric. Concurrent work remains separately timed.
///
/// # Errors
/// Rejects duplicate identities, invalid nesting or intervals, and totals
/// that cannot be represented in nanoseconds.
pub fn summarize_scopes(
  spans: &[ScopeSpan],
) -> Result<Vec<ScopeTotals>, SummaryError> {
  let mut by_identity = BTreeMap::new();
  let mut children = BTreeMap::<_, Vec<_>>::new();
  for span in spans {
    let identity = (span.thread, span.id);
    if span.end_ns < span.start_ns
      || by_identity.insert(identity, span).is_some()
    {
      return Err(SummaryError::Invalid(format!(
        "reversed or duplicate scope {identity:?}"
      )));
    }
    if let Some(parent) = span.parent {
      if parent >= span.id {
        return Err(SummaryError::Invalid(format!(
          "parent must precede scope {identity:?}"
        )));
      }
      children
        .entry((span.thread, parent))
        .or_default()
        .push(span);
    }
  }

  let mut totals = BTreeMap::new();
  for (identity, span) in by_identity {
    let mut direct = children.remove(&identity).unwrap_or_default();
    let exclusive = exclusive_time(span, &mut direct)?;
    let total = totals.entry(span.metric).or_insert(ScopeTotals {
      metric: span.metric,
      count: 0,
      inclusive_ns: 0,
      self_ns: Some(0),
    });
    total.count += 1;
    total.inclusive_ns = total
      .inclusive_ns
      .checked_add(span.end_ns.0 - span.start_ns.0)
      .ok_or_else(|| SummaryError::Invalid("scope duration overflow".into()))?;
    total.self_ns = total.self_ns.zip(exclusive).map(|(sum, time)| sum + time);
  }
  return Ok(totals.into_values().collect());
}
