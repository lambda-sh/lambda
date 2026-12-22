//! Build the measurement dictionary once before attaching producers.

use std::collections::HashSet;

use super::{
  Aggregation,
  CounterAggregation,
  MetricDefinition,
  MetricId,
  MetricKind,
  ProfilerError,
  Stream,
};

const LIMIT: usize = 65_536;

/// Counter declarations accumulated in stable registration order.
#[derive(Default)]
pub(super) struct Registry {
  /// Reserved names, including disabled application declarations.
  names: HashSet<String>,
  /// Selected definitions, numbered consecutively starting at one.
  pub(super) metrics: Vec<MetricDefinition>,
}

impl Registry {
  /// Reserve a key across the application and all engine subsystems.
  ///
  /// # Arguments
  /// - `key` - Unique metric name, validated by the caller.
  ///
  /// # Returns
  /// Success after reserving the name.
  ///
  /// # Errors
  /// Reports the conflicting key on duplicate registration.
  pub(super) fn reserve(&mut self, key: &str) -> Result<(), ProfilerError> {
    if !self.names.insert(key.to_owned()) {
      return Err(ProfilerError::Invalid(format!(
        "counter {key} has multiple definitions"
      )));
    }
    return Ok(());
  }

  /// Assign the next available counter identifier.
  ///
  /// # Arguments
  /// - `stream` - Owner of the counter.
  /// - `key` - Stable name shared with application probes.
  /// - `unit` - Unit used when comparing recordings.
  /// - `aggregation` - Rule applied to samples in each window.
  ///
  /// # Returns
  /// Success after appending the selected definition.
  ///
  /// # Errors
  /// Reports a full dictionary or conflicting name before appending.
  pub(super) fn register(
    &mut self,
    stream: Stream,
    key: &str,
    unit: &str,
    aggregation: Aggregation,
  ) -> Result<(), ProfilerError> {
    if self.metrics.len() >= LIMIT {
      return Err(ProfilerError::Invalid(format!(
        "reserve a free counter definition for {key}"
      )));
    }
    self.reserve(key)?;

    self.metrics.push(MetricDefinition {
      id: MetricId(self.metrics.len() as u32 + 1),
      key: key.into(),
      unit: unit.into(),
      stream,
      kind: MetricKind::Counter,
      aggregation,
    });
    return Ok(());
  }

  /// Validate application declarations before installing engine counters.
  ///
  /// # Arguments
  /// - `counters` - Names, units and policies supplied by the builder.
  /// - `enabled` - Include definitions when true, otherwise reserve names only.
  ///
  /// # Returns
  /// Success after all declarations have been validated.
  ///
  /// # Errors
  /// Reports excessive definitions, invalid names or units and duplicates.
  pub(super) fn application(
    &mut self,
    counters: Vec<(String, String, CounterAggregation)>,
    enabled: bool,
  ) -> Result<(), ProfilerError> {
    if counters.len() > LIMIT {
      return Err(ProfilerError::Invalid(
        "at most 65536 counters are supported".into(),
      ));
    }
    for (name, unit, rule) in counters {
      if name.trim().is_empty()
        || name.len() > 256
        || unit.trim().is_empty()
        || unit.len() > 256
      {
        return Err(ProfilerError::Invalid(
          "use nonempty counter names and units up to 256 bytes".into(),
        ));
      }

      if !enabled {
        self.reserve(&name)?;
        continue;
      }

      let aggregation = match rule {
        CounterAggregation::Last => Aggregation::Last,
        CounterAggregation::Sum => Aggregation::Sum,
        CounterAggregation::Maximum => Aggregation::Maximum,
        CounterAggregation::Count => Aggregation::Count,
      };
      self.register(Stream::Application, &name, &unit, aggregation)?;
    }
    return Ok(());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Rejections across subsystems must leave existing definitions intact.
  #[test]
  fn conflicts_do_not_consume_identifiers() {
    let mut registry = Registry::default();
    registry
      .application(
        vec![("hidden".into(), "count".into(), CounterAggregation::Last)],
        false,
      )
      .unwrap();
    assert!(registry
      .register(Stream::Runtime, "hidden", "ns", Aggregation::Last)
      .is_err());
    registry
      .register(Stream::Runtime, "work", "ns", Aggregation::Sum)
      .unwrap();
    assert!(registry
      .register(Stream::Render, "work", "count", Aggregation::Last)
      .is_err());
    registry
      .register(Stream::Render, "draws", "count", Aggregation::Last)
      .unwrap();

    assert_eq!(registry.metrics.len(), 2);
    assert_eq!(registry.metrics[0].id, MetricId(1));
    assert_eq!(registry.metrics[0].unit, "ns");
    assert_eq!(registry.metrics[0].aggregation, Aggregation::Sum);
    assert_eq!(registry.metrics[1].id, MetricId(2));
    assert_eq!(registry.metrics[1].stream, Stream::Render);
  }

  /// The shared limit includes both engine and application counters.
  #[test]
  fn last_slot_is_usable_and_overflow_is_atomic() {
    let mut registry = Registry::default();
    for index in 0..LIMIT {
      registry
        .register(
          Stream::Application,
          &index.to_string(),
          "count",
          Aggregation::Last,
        )
        .unwrap();
    }
    assert!(registry
      .register(Stream::Runtime, "extra", "ns", Aggregation::Last)
      .is_err());
    assert!(!registry.names.contains("extra"));
    assert_eq!(registry.metrics.len(), LIMIT);
  }
}
