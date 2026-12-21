//! Audio control probes run on the application thread. The real-time
//! writer publishes to separate, preallocated storage.

#[cfg(feature = "audio-output-device")]
pub(crate) mod callback;

use super::{
  with_state,
  ManualSession,
  Stream,
};
#[cfg(feature = "audio-output-device")]
use super::{
  Aggregation,
  HashSet,
  ManualConfig,
  MetricDefinition,
  MetricId,
  MetricKind,
  ProfilerError,
};
use crate::profiling::ScopeGuard;

/// Assign units and aggregation policies before the application starts.
///
/// # Arguments
/// - `config` - Recorder configuration receiving the audio metric definitions.
/// - `names` - Application counter names reserved before audio registration.
///
/// # Returns
/// Success after registering all required audio counters.
///
/// # Errors
/// Reports a name collision or an exhausted dictionary.
#[cfg(feature = "audio-output-device")]
pub(super) fn register(
  config: &mut ManualConfig,
  names: &HashSet<String>,
) -> Result<(), ProfilerError> {
  for (key, unit, aggregation) in [
    ("audio.callbacks", "count", Aggregation::Sum),
    ("audio.callback_ns", "ns", Aggregation::Maximum),
    ("audio.budget_ns", "ns", Aggregation::Last),
    ("audio.overrun_risks", "count", Aggregation::Sum),
    #[cfg(feature = "audio-playback")]
    ("audio.plays", "count", Aggregation::Sum),
    #[cfg(feature = "audio-playback")]
    ("audio.queue_failures", "count", Aggregation::Sum),
  ] {
    if names.contains(key) || config.metrics.len() == 65_536 {
      return Err(ProfilerError::Invalid(format!(
        "reserve a free counter definition for {key}"
      )));
    }
    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: key.into(),
      stream: Stream::Audio,
      kind: MetricKind::Counter,
      unit: unit.into(),
      aggregation,
    });
  }
  return Ok(());
}

/// Time setup or decoding, including unsuccessful calls.
///
/// # Arguments
/// - `name` - Static metric name for the audio phase.
///
/// # Returns
/// A scope guard that times the phase when audio recording is enabled.
pub(crate) fn phase(name: &'static str) -> ScopeGuard {
  if !ManualSession::is_reserved() {
    return ScopeGuard::inactive();
  }
  return ScopeGuard::from_token(
    with_state(|state| {
      let component = state.stack.last().and_then(|scope| scope.component);
      return state.open_selected(
        name,
        Stream::Audio,
        component,
        state.owner.audio,
      );
    })
    .flatten(),
  );
}

/// Measure individual controls only when playback detail was selected.
///
/// # Arguments
/// - `name` - Static name of the playback control operation.
///
/// # Returns
/// A guard that stays inert when playback detail is disabled.
#[cfg(all(feature = "audio-playback", feature = "profiling-audio-detail"))]
pub(crate) fn operation(name: &'static str) -> ScopeGuard {
  if !ManualSession::is_reserved()
    || !with_state(|state| state.owner.audio_detail).unwrap_or(false)
  {
    return ScopeGuard::inactive();
  }
  return phase(name);
}

/// Count accepted play requests separately from rejected transport commands.
///
/// # Arguments
/// - `play` - Whether the command starts a sound.
/// - `accepted` - Whether the playback queue accepted the command.
#[cfg(feature = "audio-playback")]
pub(crate) fn command(play: bool, accepted: bool) {
  use super::Payload;
  if !ManualSession::is_reserved() {
    return;
  }
  with_state(|state| {
    if !state.owner.audio {
      return;
    }
    let time = state.now();
    state.emit(
      Stream::Audio,
      "audio.queue_failures",
      time,
      Payload::Counter(f64::from(u8::from(!accepted))),
    );
    if play {
      state.emit(
        Stream::Audio,
        "audio.plays",
        time,
        Payload::Counter(f64::from(u8::from(accepted))),
      );
    }
  });
}
