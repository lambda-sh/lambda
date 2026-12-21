//! Observe the world's existing work on the registered simulation thread.

use super::{
  with_state,
  Aggregation,
  HashSet,
  ManualConfig,
  ManualSession,
  MetricDefinition,
  MetricId,
  MetricKind,
  Payload,
  ProfilerError,
  Stream,
};
use crate::profiling::ScopeGuard;

/// Reserve the counters once. Body count is a gauge across catch-up steps.
///
/// # Arguments
/// - `config` - Recorder configuration receiving physics counters.
/// - `names` - Names already reserved for application counters.
///
/// # Returns
/// Success once all physics counters are registered.
///
/// # Errors
/// Reports a conflicting metric name or an exhausted dictionary.
pub(super) fn register(
  config: &mut ManualConfig,
  names: &HashSet<String>,
) -> Result<(), ProfilerError> {
  for (key, aggregation) in [
    ("physics.steps", Aggregation::Sum),
    ("physics.bodies", Aggregation::Last),
    ("physics.collisions", Aggregation::Sum),
  ] {
    if names.contains(key) || config.metrics.len() == 65_536 {
      return Err(ProfilerError::Invalid(format!(
        "reserve a free counter definition for {key}"
      )));
    }
    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: key.into(),
      stream: Stream::Physics,
      kind: MetricKind::Counter,
      unit: "count".into(),
      aggregation,
    });
  }
  return Ok(());
}

/// Preserve frame and component ancestry without a clock read when idle.
///
/// # Arguments
/// - `name` - Static name of the simulation operation.
/// - `detailed` - Whether this operation requires detailed physics probes.
///
/// # Returns
/// A timing or attribution guard, or `None` if no applicable probe is active.
fn phase(name: &'static str, detailed: bool) -> Option<ScopeGuard> {
  if !ManualSession::is_reserved() {
    return None;
  }
  return with_state(|state| {
    #[cfg(feature = "profiling-physics-detail")]
    if detailed && !state.owner.physics_detail {
      return None;
    }
    #[cfg(not(feature = "profiling-physics-detail"))]
    let _ = detailed;
    let component = state.stack.last().and_then(|scope| scope.component);
    let token = state.open_selected(
      name,
      Stream::Physics,
      component,
      state.owner.physics,
    )?;
    return Some(ScopeGuard::from_token(Some(token)));
  })
  .flatten();
}

/// Time one public step, including all substeps and collision delivery.
///
/// # Returns
/// A guard for the complete physics step, or `None` if the operation is not
/// being observed.
pub(crate) fn step() -> Option<ScopeGuard> {
  return phase("physics.step", false);
}

/// Only collect per-operation spans when the caller requested detail.
///
/// # Arguments
/// - `name` - Static metric identifying the substep or query.
///
/// # Returns
/// A guard for an enabled detailed probe, or `None` if disabled or unavailable.
#[cfg(feature = "profiling-physics-detail")]
pub(crate) fn detail(name: &'static str) -> Option<ScopeGuard> {
  return phase(name, true);
}

/// Sample once per measured step before the backend batch is consumed.
///
/// # Arguments
/// - `bodies` - Current number of bodies in the world.
/// - `collisions` - Number of collisions observed in the completed step.
pub(crate) fn counts(bodies: usize, collisions: usize) {
  with_state(|state| {
    if !state.owner.physics {
      return;
    }
    let time = state.now();
    for (key, value) in [
      ("physics.steps", 1),
      ("physics.bodies", bodies),
      ("physics.collisions", collisions),
    ] {
      state.emit(Stream::Physics, key, time, Payload::Counter(value as f64));
    }
  });
}
