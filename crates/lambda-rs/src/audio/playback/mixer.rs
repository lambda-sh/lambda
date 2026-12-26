//! Independent playback on one output stream.

use super::{
  callback::GainRamp,
  PlaybackState,
  DEFAULT_GAIN_RAMP_FRAMES,
  MAX_PLAYBACK_CHANNELS,
};
use crate::audio::SoundBuffer;

/// Callback-owned playback of a validated buffer.
struct Voice {
  /// Immutable samples shared with the mixer.
  buffer: SoundBuffer,
  /// Position in source frames, including fractional pitch steps.
  cursor: f64,
  /// Transport state applied by the callback.
  state: PlaybackState,
  /// Transition gain independent of volume.
  gain: GainRamp,
  /// Last interpolated frame held during a fade to silence.
  last: [f64; MAX_PLAYBACK_CHANNELS],
}

impl Voice {
  /// Begin a new voice with a fade from silence.
  ///
  /// # Arguments
  /// - `buffer` - Nonempty complete frames matching the output format.
  ///
  /// # Returns
  /// A playing voice positioned at frame zero.
  fn new(buffer: SoundBuffer) -> Self {
    let mut gain = GainRamp::silent();
    gain.start(1.0, DEFAULT_GAIN_RAMP_FRAMES);

    return Self {
      buffer,
      cursor: 0.0,
      state: PlaybackState::Playing,
      gain,
      last: [0.0; MAX_PLAYBACK_CHANNELS],
    };
  }

  /// Change direction only when a transition crosses the playing state.
  ///
  /// # Arguments
  /// - `state` - Requested transport state. Stop is terminal.
  fn transition(&mut self, state: PlaybackState) {
    if self.state == state || self.state == PlaybackState::Stopped {
      return;
    }

    if state == PlaybackState::Playing {
      self.gain.start(1.0, DEFAULT_GAIN_RAMP_FRAMES);
    } else if self.state == PlaybackState::Playing {
      self.gain.start(0.0, DEFAULT_GAIN_RAMP_FRAMES);
    }
    self.state = state;
    return;
  }

  /// Add one frame without clearing or limiting any other contribution.
  ///
  /// # Arguments
  /// - `frame` - Accumulator with one entry per configured channel.
  /// - `volume` - Normalized linear voice gain.
  /// - `pitch` - Positive source frames per output frame.
  /// - `looping` - Whether interpolation and advancement wrap at the end.
  fn mix(&mut self, frame: &mut [f64], volume: f64, pitch: f64, looping: bool) {
    let length = self.buffer.frames();
    if self.state == PlaybackState::Playing {
      let base = self.cursor as usize;
      let fraction = self.cursor.fract();
      let next = if base + 1 < length {
        base + 1
      } else if looping {
        0
      } else {
        base
      };

      let samples = self.buffer.samples();
      let channels = frame.len();
      for (channel, value) in self.last.iter_mut().take(channels).enumerate() {
        let sample = |index: usize| {
          let source = samples[index * channels + channel];
          return if source.is_finite() {
            f64::from(source)
          } else {
            0.0
          };
        };
        let first = sample(base);
        *value = first + (sample(next) - first) * fraction;
      }
      self.cursor += pitch;
    }

    let gain = f64::from(self.gain.current) * volume;
    for (output, sample) in frame.iter_mut().zip(&self.last) {
      *output += sample * gain;
    }
    self.gain.advance_frame();

    if self.state == PlaybackState::Playing && self.cursor >= length as f64 {
      if looping {
        self.cursor %= length as f64;
      } else {
        self.transition(PlaybackState::Stopped);
      }
    }
    return;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Create a short mono voice for interpolation and fade checks.
  ///
  /// # Arguments
  /// - `samples` - Nonempty mono source frames.
  ///
  /// # Returns
  /// A new voice at 48 kHz.
  ///
  /// # Panics
  /// Fails if the fixture cannot be constructed.
  fn voice(samples: &[f32]) -> Voice {
    return Voice::new(
      SoundBuffer::from_interleaved_samples_for_test(
        samples.to_vec(),
        48_000,
        1,
      )
      .unwrap(),
    );
  }

  /// Check fractional neighbors, multi-loop steps, mute and natural expiry.
  ///
  /// # Panics
  /// Fails if advancement or the held final sample differs from the source.
  #[test]
  fn fractional_cursor_and_wrap() {
    let mut sound = voice(&[0.0, 1.0]);
    sound.mix(&mut [0.0], 0.0, 0.5, true);
    let mut frame = [0.25];
    sound.mix(&mut frame, 1.0, 2.0, true);
    assert_eq!(frame, [0.25 + 0.5 / 128.0]);
    assert_eq!(sound.cursor, 0.5);

    sound.mix(&mut [0.0], 1.0, 11.0, true);
    assert_eq!(sound.cursor, 1.5);
    sound.mix(&mut [0.0], 1.0, 2.0, true);
    assert_eq!(sound.last[0], 0.5);
    sound.mix(&mut [0.0], 1.0, 0.5, false);
    assert_eq!(sound.last[0], 1.0);
    assert_eq!(sound.state, PlaybackState::Stopped);
    assert!(!sound.gain.is_silent());
    return;
  }

  /// Verify pause freezes position, resume reverses a fade and stop expires.
  ///
  /// # Panics
  /// Fails on a missed ramp step, discontinuity or cursor change while paused.
  #[test]
  fn interrupted_ramps() {
    let mut sound = voice(&[1.0, 1.0, 1.0]);
    for index in 0..128 {
      let mut frame = [0.0];
      sound.mix(&mut frame, 1.0, 1.0, true);
      assert_eq!(frame, [f64::from(index) / 128.0]);
    }

    sound.transition(PlaybackState::Paused);
    for index in 0..37 {
      let mut frame = [0.0];
      sound.mix(&mut frame, 1.0, 1.0, true);
      assert_eq!(frame, [1.0 - f64::from(index) / 128.0]);
    }
    assert_eq!(sound.cursor, 2.0);

    sound.transition(PlaybackState::Playing);
    let mut frame = [0.0];
    sound.mix(&mut frame, 1.0, 1.0, true);
    assert_eq!(frame, [91.0 / 128.0]);
    assert_eq!(sound.cursor, 0.0);

    sound.transition(PlaybackState::Stopped);
    sound.transition(PlaybackState::Playing);
    let level = f64::from(sound.gain.current);
    for index in 0..128 {
      let mut frame = [0.0];
      sound.mix(&mut frame, 1.0, 1.0, true);
      assert_eq!(frame, [level * (1.0 - f64::from(index) / 128.0)]);
    }
    assert!(sound.gain.is_silent());

    let mut silent = voice(&[0.0]);
    silent.transition(PlaybackState::Stopped);
    assert!(silent.gain.is_silent());
    return;
  }
}
