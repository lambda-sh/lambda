//! Reconcile scopes on the consumer before history or segments leave memory.

use std::collections::BTreeMap;

use crate::{
  event::{
    Event,
    Payload,
  },
  scopes::exclusive_time,
  MetricId,
  ScopeId,
  ScopeSpan,
  ThreadId,
};

/// Bound both missing parents and missing children independently of the
/// session length. One record may be a child and a parent at the same time.
const MAX_PENDING_LINKS: usize = 16_384;

/// Scope and direct children retained until their durations can be reconciled.
#[derive(Default)]
struct Family {
  /// Enclosing scope, absent while its earlier children are being collected.
  parent: Option<ScopeSpan>,
  /// Direct child spans to exclude from the parent's inclusive time.
  children: Vec<ScopeSpan>,
}

/// Keep one sum per metric and only the families still waiting for events.
/// Publishing, saving and expiring history never reset the pending links.
#[derive(Default)]
pub(super) struct SelfTimes {
  /// Incomplete families keyed by thread and enclosing scope identifier.
  pending: BTreeMap<(ThreadId, ScopeId), Family>,
  /// Total pending spans counted against the fixed link budget.
  links: usize,
  /// Resolved call count and cumulative self nanoseconds by metric.
  resolved: BTreeMap<MetricId, (u64, u64)>,
}

impl SelfTimes {
  /// A single unresolved call makes the aggregate exclusive time unknown.
  ///
  /// # Arguments
  /// - `metric` - Metric whose exclusive time is requested.
  /// - `count` - Number of completed calls in the inclusive aggregate.
  ///
  /// # Returns
  /// Total self time in nanoseconds, or `None` when the resolved call count is
  /// incomplete.
  pub(super) fn total(&self, metric: MetricId, count: u64) -> Option<u64> {
    let &(resolved, duration) = self.resolved.get(&metric)?;
    return (resolved == count).then_some(duration);
  }

  /// A child's entire interval belongs to its parent, even when the
  /// child's own exclusive time is incomplete because a grandchild is lost.
  ///
  /// # Arguments
  /// - `thread` - Producer whose local scope identifiers appear in the event.
  /// - `event` - Observation to reconcile with its parent and children.
  pub(super) fn observe(&mut self, thread: ThreadId, event: Event) {
    let Payload::Scope {
      id,
      parent,
      child_count,
      start,
      ..
    } = event.payload
    else {
      return;
    };
    if start > event.time || parent.is_some_and(|parent| parent >= id) {
      return;
    }
    let span = ScopeSpan {
      thread,
      frame: event.frame,
      metric: event.metric,
      id,
      parent,
      start_ns: start,
      end_ns: event.time,
      child_count,
    };
    if child_count == 0 {
      self.add(span.metric, event.time.0 - start.0);
    } else {
      self.link(id, span);
    }
    if let Some(parent) = parent {
      self.link(parent, span);
    }
  }

  /// Match either delivery order using thread-local scope identities.
  /// Exhaustion discards only unresolved links. Missing calls cannot
  /// contribute a guessed self time, and later families can still resolve.
  ///
  /// # Arguments
  /// - `identity` - Scope identifier within the current producer's namespace.
  /// - `span` - Completed scope and its expected child count.
  fn link(&mut self, identity: ScopeId, span: ScopeSpan) {
    let key = (span.thread, identity);
    let family = self.pending.entry(key).or_default();
    if span.id == identity {
      if family.parent.is_some() {
        return;
      }
      family.parent = Some(span);
    } else {
      family.children.push(span);
    }
    self.links += 1;
    if let Some(parent) = family.parent {
      if family.children.len() >= parent.child_count as usize {
        let mut children = std::mem::take(&mut family.children);
        self.pending.remove(&key);
        self.links -= children.len() + 1;
        if let Ok(Some(duration)) = exclusive_time(&parent, &mut children) {
          self.add(parent.metric, duration);
        }
        return;
      }
    }
    if self.links > MAX_PENDING_LINKS {
      if let Some((_, discarded)) = self.pending.pop_first() {
        self.links -=
          discarded.children.len() + usize::from(discarded.parent.is_some());
      }
    }
  }

  /// Count a call only if the aggregate remains representable.
  ///
  /// # Arguments
  /// - `metric` - Scope metric receiving the resolved call.
  /// - `duration` - Exclusive duration in nanoseconds.
  fn add(&mut self, metric: MetricId, duration: u64) {
    let (count, total) = self.resolved.entry(metric).or_default();
    if let Some(sum) = total.checked_add(duration) {
      *count += 1;
      *total = sum;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    summarize_scopes,
    Timestamp,
  };

  /// Use the complete manual reader as an independent ordering oracle.
  #[test]
  fn delivery_order_overlap_and_thread_identity() {
    let spans = [
      (1, 1, None, 0, 12, 2),
      (1, 2, Some(1), 1, 10, 1),
      (1, 3, Some(2), 2, 4, 0),
      (1, 4, Some(1), 8, 11, 0),
      (2, 1, None, 0, 20, 1),
      (2, 2, Some(1), 5, 11, 0),
    ]
    .map(
      |(thread, identity, parent, start, end, children)| ScopeSpan {
        thread: ThreadId(thread),
        id: ScopeId(identity),
        parent: parent.map(ScopeId),
        start_ns: Timestamp(start),
        end_ns: Timestamp(end),
        child_count: children,
        metric: MetricId(if parent.is_some() { 2 } else { 1 }),
        frame: None,
      },
    );

    let expected = summarize_scopes(&spans).unwrap();

    for order in [[0, 4, 1, 3, 2, 5], [2, 5, 1, 3, 4, 0]] {
      let mut times = SelfTimes::default();
      for index in order {
        let span = spans[index];
        times.observe(
          span.thread,
          Event {
            metric: span.metric,
            time: span.end_ns,
            stream: crate::Stream::Application,
            frame: None,
            payload: Payload::Scope {
              id: span.id,
              parent: span.parent,
              child_count: span.child_count,
              start: span.start_ns,
              component: None,
            },
          },
        );
      }
      assert_eq!(times.links, 0);
      assert!(times.pending.is_empty());
      for scope in &expected {
        assert_eq!(times.total(scope.metric, scope.count), scope.self_ns);
      }
    }
  }

  /// Thousands of orphaned children cannot pin an entire recording.
  /// Resolving later calls never turns a partial metric into a complete one.
  #[test]
  fn unresolved_links_are_bounded_and_recover() {
    let mut times = SelfTimes::default();
    let mut child = ScopeSpan {
      thread: ThreadId(1),
      id: ScopeId(2),
      parent: Some(ScopeId(1)),
      start_ns: Timestamp(1),
      end_ns: Timestamp(10),
      child_count: 0,
      metric: MetricId(2),
      frame: None,
    };
    for number in 1..=MAX_PENDING_LINKS as u64 + 5 {
      let parent = ScopeId(2 * number - 1);
      child.id = ScopeId(2 * number);
      child.parent = Some(parent);
      times.link(parent, child);
      assert!(times.links <= MAX_PENDING_LINKS);
    }
    let parent = ScopeSpan {
      id: child.parent.unwrap(),
      parent: None,
      child_count: 1,
      metric: MetricId(1),
      start_ns: Timestamp(0),
      end_ns: Timestamp(12),
      ..child
    };
    times.link(parent.id, parent);
    assert_eq!(times.total(parent.metric, 1), Some(3));
    assert_eq!(times.total(parent.metric, 2), None);
  }
}
