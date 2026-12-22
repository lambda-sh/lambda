//! Resolve application and render labels on the consumer. Producers copy the
//! label reference without hashing, formatting or allocating a string.

use std::collections::BTreeMap;

use super::{
  Event,
  Payload,
};
use crate::{
  Aggregation,
  CounterValue,
  MetricDefinition,
  MetricId,
  MetricKind,
  Timestamp,
};

/// Session-local lookup for both explicit definitions and probe labels.
pub(super) struct Dictionary {
  /// Registered names mapped to indices in the session metric list.
  labels: BTreeMap<String, usize>,
  /// Counter reduction rules keyed by the session metric identifier.
  rules: BTreeMap<MetricId, Aggregation>,
  /// Timestamp and cumulative value of each observed counter.
  counters: BTreeMap<MetricId, (Timestamp, CounterValue)>,
  /// Counter values accumulated since the previous snapshot window.
  recent: BTreeMap<MetricId, (Timestamp, CounterValue)>,
  /// Candidate identifier for the next dynamically discovered metric.
  next: u32,
}

impl Dictionary {
  /// Preserve identifiers explicitly supplied by a recording's owner.
  ///
  /// # Arguments
  /// - `metrics` - Initial metric definitions with session-local identifiers.
  ///
  /// # Returns
  /// A lookup table initialized with the supplied identifiers.
  pub(super) fn new(metrics: &[MetricDefinition]) -> Self {
    return Self {
      labels: metrics
        .iter()
        .enumerate()
        .map(|(index, metric)| (metric.key.clone(), index))
        .collect(),
      rules: metrics
        .iter()
        .map(|metric| (metric.id, metric.aggregation))
        .collect(),
      counters: BTreeMap::new(),
      recent: BTreeMap::new(),
      next: 1,
    };
  }

  /// Convert a label to a stable identifier. A conflicting probe
  /// must leave the original definition intact.
  ///
  /// # Arguments
  /// - `metrics` - Session dictionary extended on the first use of a valid
  ///   label.
  /// - `event` - Observation whose label must resolve to a compatible
  ///   definition.
  ///
  /// # Returns
  /// The observation with its resolved metric identifier.
  ///
  /// # Errors
  /// Identifies invalid probes, conflicting definitions or a full registry.
  pub(super) fn resolve(
    &mut self,
    metrics: &mut Vec<MetricDefinition>,
    event: Event<&str>,
  ) -> Result<Event, crate::GapReason> {
    let key = event.metric;
    let (kind, unit, aggregation) = match event.payload {
      Payload::Scope { .. } => (MetricKind::Scope, "ns", Aggregation::Sum),
      Payload::Marker | Payload::Queue { .. } => {
        (MetricKind::Marker, "events", Aggregation::Count)
      }
      Payload::Counter(value) if value.is_finite() => {
        (MetricKind::Counter, "count", Aggregation::Last)
      }
      Payload::Counter(_) => return Err(crate::GapReason::InvalidProbe),
    };

    let metric = if let Some(&index) = self.labels.get(key) {
      let definition = &metrics[index];
      if definition.kind != kind || definition.stream != event.stream {
        return Err(crate::GapReason::ConflictingDefinition);
      }
      definition.id
    } else {
      if key.len() > 256 || key.trim().is_empty() {
        return Err(crate::GapReason::InvalidProbe);
      }
      if metrics.len() >= 65_536 {
        return Err(crate::GapReason::RegistryFull);
      }
      while self.rules.contains_key(&MetricId(self.next)) {
        self.next += 1;
      }
      let identity = MetricId(self.next);
      self.next += 1;
      self.labels.insert(key.to_owned(), metrics.len());
      self.rules.insert(identity, aggregation);
      metrics.push(MetricDefinition {
        id: identity,
        key: key.to_owned(),
        stream: event.stream,
        kind,
        unit: unit.to_owned(),
        aggregation,
      });
      identity
    };

    return Ok(Event {
      metric,
      frame: event.frame,
      time: event.time,
      stream: event.stream,
      payload: event.payload,
    });
  }

  /// Aggregate before detail retention. Producers may drain out of order,
  /// so a late delivery of an older sample must not replace a newer one.
  ///
  /// # Arguments
  /// - `event` - Resolved observation to include in the running aggregates.
  ///
  /// # Returns
  /// False if either counter window would overflow, true otherwise.
  pub(super) fn sample(&mut self, event: Event) -> bool {
    let Payload::Counter(value) = event.payload else {
      return true;
    };
    let Some(rule) = self.rules.get(&event.metric) else {
      return true;
    };

    // A recent window may overflow even if earlier negative samples keep
    // the cumulative value in range. Commit the two updates together.
    if !value.is_finite()
      || (*rule == Aggregation::Sum
        && [&self.counters, &self.recent].into_iter().any(|window| {
          window
            .get(&event.metric)
            .is_some_and(|(_, current)| !(current.value + value).is_finite())
        }))
    {
      return false;
    }

    for counters in [&mut self.counters, &mut self.recent] {
      let (latest, result) = counters.entry(event.metric).or_insert((
        event.time,
        CounterValue {
          metric: event.metric,
          samples: 0,
          value: 0.0,
        },
      ));
      result.value = match rule {
        Aggregation::Last if event.time >= *latest => value,
        Aggregation::Last => result.value,
        Aggregation::Maximum if result.samples == 0 => value,
        Aggregation::Maximum => result.value.max(value),
        Aggregation::Sum => result.value + value,
        Aggregation::Count => (result.samples + 1) as f64,
      };
      *latest = (*latest).max(event.time);
      result.samples += 1;
    }
    return true;
  }

  /// Return only measured counters, ordered by session-local identifier.
  ///
  /// # Returns
  /// Recorded counter aggregates in increasing metric identifier order.
  pub(super) fn counters(&self) -> Vec<CounterValue> {
    return self.counters.values().map(|(_, value)| *value).collect();
  }

  /// Reset only the interval values. Cumulative samples survive publication.
  ///
  /// # Returns
  /// Counter aggregates since the previous publication, leaving session totals
  /// intact.
  pub(super) fn take_recent(&mut self) -> Vec<CounterValue> {
    return std::mem::take(&mut self.recent)
      .into_values()
      .map(|(_, result)| result)
      .collect();
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::Stream;

  /// The worker may encounter a slow thread's earlier observation last.
  #[test]
  fn last_uses_sample_time_instead_of_arrival_order() {
    let mut dictionary = Dictionary::new(&[]);
    let mut metrics = Vec::new();
    for (time, value) in [(10, 4.0), (30, 3.0), (20, 2.0)] {
      let event = dictionary
        .resolve(
          &mut metrics,
          Event {
            metric: "game.steps",
            stream: Stream::Application,
            time: Timestamp(time),
            payload: Payload::Counter(value),
            frame: None,
          },
        )
        .unwrap();
      dictionary.sample(event);
    }
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0].aggregation, Aggregation::Last);
    assert_eq!(dictionary.counters()[0].value, 3.0);
  }
}
