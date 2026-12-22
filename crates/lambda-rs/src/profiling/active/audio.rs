//! Audio control probes run on the application thread. The real-time
//! writer publishes to separate, preallocated storage.

#[cfg(feature = "audio-output-device")]
pub(crate) mod callback;

#[cfg(feature = "audio-output-device")]
use super::Aggregation;
use super::{
  with_state,
  ManualSession,
  Stream,
};
use crate::profiling::ScopeGuard;

/// Built-in counter keys, units and aggregation rules in registration order.
#[cfg(feature = "audio-output-device")]
pub(super) const COUNTERS: &[(&str, &str, Aggregation)] = &[
  ("audio.callbacks", "count", Aggregation::Sum),
  ("audio.callback_ns", "ns", Aggregation::Maximum),
  ("audio.budget_ns", "ns", Aggregation::Last),
  ("audio.overrun_risks", "count", Aggregation::Sum),
  #[cfg(feature = "audio-playback")]
  ("audio.plays", "count", Aggregation::Sum),
  #[cfg(feature = "audio-playback")]
  ("audio.queue_failures", "count", Aggregation::Sum),
];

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
        state.owner.selection.enabled(Stream::Audio),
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
    || !with_state(|state| state.owner.selection.detailed(Stream::Audio))
      .unwrap_or(false)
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
    if !state.owner.selection.enabled(Stream::Audio) {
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
