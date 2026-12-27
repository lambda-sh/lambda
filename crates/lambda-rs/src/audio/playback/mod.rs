#![allow(clippy::needless_return)]

//! Single-sound playback and optional concurrent mixing.

mod callback;
mod context;
#[cfg(feature = "audio-mixer")]
mod mixer;
mod transport;

use callback::PlaybackController;
use transport::{
  CommandQueue,
  PlaybackCommand,
  PlaybackCommandQueue,
  PlaybackSharedState,
};

const DEFAULT_GAIN_RAMP_FRAMES: usize = 128;
const DEFAULT_OUTPUT_SAMPLE_RATE: u32 = 48_000;
const DEFAULT_OUTPUT_CHANNELS: u16 = 2;
const MAX_PLAYBACK_CHANNELS: usize = 8;
const PLAYBACK_COMMAND_CAPACITY: usize = 256;

/// A queryable playback state for a `SoundInstance`.
///
/// This state is observable from the application thread and is intended to
/// provide basic transport visibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
  /// The sound is currently playing.
  Playing,
  /// The sound is currently paused.
  Paused,
  /// A context sound can restart here. A mixer sound has expired.
  Stopped,
}

pub use context::{
  AudioContext,
  AudioContextBuilder,
  SoundInstance,
};
#[cfg(feature = "audio-mixer")]
pub use mixer::AudioMixer;
