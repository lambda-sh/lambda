//! Independent playback on one output stream.

use std::sync::{
  atomic::{
    AtomicBool,
    Ordering,
  },
  Arc,
};

use super::{
  callback::GainRamp,
  CommandQueue,
  PlaybackSharedState,
  PlaybackState,
  DEFAULT_GAIN_RAMP_FRAMES,
  MAX_PLAYBACK_CHANNELS,
  PLAYBACK_COMMAND_CAPACITY,
};
use crate::audio::{
  AudioError,
  SoundBuffer,
};

/// Controls belong to one play, even after the slot has been reused.
pub(super) struct Controls {
  /// Requested transport state, volume and pitch.
  pub(super) playback: PlaybackSharedState,
  /// Whether to wrap the cursor at the end of the source.
  pub(super) looping: AtomicBool,
}

/// Application-side ownership of one voice's controls.
pub(super) struct Handle(
  /// Shared with this playback only. No sample or stream ownership.
  pub(super) Arc<Controls>,
);

impl Drop for Handle {
  /// Let a playing one-shot finish, but end an unattended loop or pause.
  fn drop(&mut self) {
    if self.0.looping.load(Ordering::Acquire)
      || self.0.playback.state() == PlaybackState::Paused
    {
      self.0.playback.set_state(PlaybackState::Stopped);
    }
    return;
  }
}

/// Complete start request with an application-side twin until retirement.
#[derive(Clone)]
struct Start {
  /// Reserved index in both slot arrays.
  index: usize,
  /// Shared, immutable sample storage.
  buffer: SoundBuffer,
  /// Fresh state independent of the previous occupant.
  controls: Arc<Controls>,
}

/// Fixed storage shared by one submitting mixer and its output callback.
struct Shared<const CAPACITY: usize> {
  /// Only the mixer pushes. Only the render callback pops.
  starts: CommandQueue<Start, CAPACITY>,
  /// False once the callback has dropped every reference for this slot.
  occupied: Box<[AtomicBool]>,
}

/// Application-owned reservations, including retired samples awaiting reuse.
struct Pool<const CAPACITY: usize = PLAYBACK_COMMAND_CAPACITY> {
  /// Retain one owner per slot so callback drops cannot free memory.
  owners: Box<[Option<Start>]>,
  /// Queue and occupancy shared with the callback.
  shared: Arc<Shared<CAPACITY>>,
  /// Output rate in frames per second.
  rate: u32,
  /// Interleaved samples per output frame.
  channels: u16,
}

/// Validate decoded metadata before inspecting slot availability.
///
/// # Arguments
/// - `samples` - Total interleaved sample count.
/// - `actual` - Source frame rate and channel count.
/// - `expected` - Configured frame rate and nonzero channel count.
///
/// # Returns
/// Success when the input contains complete matching frames.
///
/// # Errors
/// Returns invalid data for empty, incomplete or mismatched input.
fn validate(
  samples: usize,
  actual: (u32, u16),
  expected: (u32, u16),
) -> Result<(), AudioError> {
  if actual != expected
    || samples == 0
    || !samples.is_multiple_of(expected.1 as usize)
  {
    return Err(AudioError::InvalidData {
      details: format!(
        "expected complete frames at {expected:?} (Hz, channels), got {samples} samples at {actual:?}"
      ),
    });
  }
  return Ok(());
}

impl<const CAPACITY: usize> Pool<CAPACITY> {
  /// Allocate all reservations before opening the stream.
  ///
  /// # Arguments
  /// - `limit` - Concurrent voices, from 1 through 256.
  /// - `rate` - Positive output frame rate in Hz.
  /// - `channels` - Output channel count, from 1 through 8.
  ///
  /// # Returns
  /// An empty pool configured for the requested format.
  ///
  /// # Errors
  /// Reports the invalid capacity, rate or channel count before allocation.
  fn new(limit: usize, rate: u32, channels: u16) -> Result<Self, AudioError> {
    if !(1..=256).contains(&limit) {
      return Err(AudioError::InvalidData {
        details: format!("requested {limit} voices, expected 1..=256"),
      });
    }
    if rate == 0 {
      return Err(AudioError::InvalidSampleRate { requested: rate });
    }
    if !(1..=MAX_PLAYBACK_CHANNELS).contains(&(channels as usize)) {
      return Err(AudioError::InvalidChannels {
        requested: channels,
      });
    }

    return Ok(Self {
      owners: vec![None; limit].into_boxed_slice(),
      shared: Arc::new(Shared {
        starts: CommandQueue::new(),
        occupied: (0..limit).map(|_| AtomicBool::new(false)).collect(),
      }),
      rate,
      channels,
    });
  }

  /// Count reservations, including queued, paused and fading voices.
  ///
  /// # Returns
  /// The number of slots still unavailable for new starts.
  fn count(&self) -> usize {
    return self
      .shared
      .occupied
      .iter()
      .filter(|slot| slot.load(Ordering::Acquire))
      .count();
  }

  /// Validate and publish one complete start from the sole producer.
  ///
  /// # Arguments
  /// - `buffer` - Matching decoded frames, shared until retirement.
  ///
  /// # Returns
  /// A fresh handle or `None` when every slot is occupied.
  ///
  /// # Errors
  /// Rejects invalid data or rolls back a rejected queue publication.
  fn play(
    &mut self,
    buffer: &SoundBuffer,
  ) -> Result<Option<Handle>, AudioError> {
    validate(
      buffer.samples().len(),
      (buffer.sample_rate(), buffer.channels()),
      (self.rate, self.channels),
    )?;
    let Some(index) = self
      .shared
      .occupied
      .iter()
      .position(|slot| !slot.load(Ordering::Acquire))
    else {
      return Ok(None);
    };

    let controls = Arc::new(Controls {
      playback: PlaybackSharedState::new(),
      looping: AtomicBool::new(false),
    });
    controls.playback.set_state(PlaybackState::Playing);
    let start = Start {
      index,
      buffer: buffer.clone(),
      controls: controls.clone(),
    };
    self.owners[index] = Some(start.clone());
    self.shared.occupied[index].store(true, Ordering::Release);

    if self.shared.starts.push(start).is_err() {
      self.owners[index] = None;
      self.shared.occupied[index].store(false, Ordering::Release);
      return Err(AudioError::Platform {
        details: "mixer start queue full, retry after callback progress".into(),
      });
    }
    return Ok(Some(Handle(controls)));
  }
}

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

  /// Verify admission order, full-queue rollback and capacity recovery.
  ///
  /// # Panics
  /// Fails if a rejected request publishes any part of a voice.
  #[test]
  fn admission() {
    for limit in [0, 1, 32, 256, 257] {
      assert_eq!(
        Pool::<1>::new(limit, 48_000, 1).is_ok(),
        (1..=256).contains(&limit)
      );
    }
    assert!(validate(3, (48_000, 2), (48_000, 2)).is_err());
    let mut pool = Pool::<1>::new(2, 48_000, 1).unwrap();
    let source = voice(&[0.5]).buffer;
    let first = pool.play(&source).unwrap().unwrap();
    assert!(matches!(
      pool.play(&source),
      Err(AudioError::Platform { .. })
    ));
    assert_eq!(pool.count(), 1);
    let queued = pool.shared.starts.pop().unwrap();
    assert_eq!(queued.index, 0);
    assert_eq!(queued.buffer, source);
    assert!(Arc::ptr_eq(&queued.controls, &first.0));

    let second = pool.play(&source).unwrap().unwrap();
    assert!(!Arc::ptr_eq(&second.0, &first.0));
    assert!(pool.play(&source).unwrap().is_none());
    for (samples, rate, channels) in [
      (vec![], 48_000, 1),
      (vec![0.0], 1, 1),
      (vec![0.0; 2], 48_000, 2),
    ] {
      let invalid =
        SoundBuffer::from_interleaved_samples_for_test(samples, rate, channels)
          .unwrap();
      assert!(matches!(
        pool.play(&invalid),
        Err(AudioError::InvalidData { .. })
      ));
    }
    assert_eq!(pool.count(), 2);
    return;
  }

  /// Check that controls survive saturation and never resurrect a voice.
  ///
  /// # Panics
  /// Fails on stale state, incorrect defaults or incorrect drop behavior.
  #[test]
  fn controls_before_first_callback() {
    for (paused, looping) in
      [(false, false), (false, true), (true, false), (true, true)]
    {
      let mut pool = Pool::<1>::new(1, 48_000, 1).unwrap();
      let handle = pool.play(&voice(&[0.5]).buffer).unwrap().unwrap();
      let controls = handle.0.clone();
      let playback = &controls.playback;
      assert_eq!(playback.instance_volume(), 1.0);
      assert_eq!(playback.instance_pitch(), 1.0);
      playback.set_instance_volume(-1.0);
      playback.set_instance_pitch(0.0);
      assert_eq!(playback.instance_volume(), 0.0);
      assert_eq!(playback.instance_pitch(), 0.001);

      for playing in [false, false, true, true, !paused] {
        playback.request_playing(playing);
        assert_eq!(playback.state() == PlaybackState::Playing, playing);
      }
      controls.looping.store(looping, Ordering::Release);
      drop(handle);
      assert_eq!(
        playback.state() == PlaybackState::Stopped,
        looping || paused
      );
      playback.set_state(PlaybackState::Stopped);
      playback.request_playing(true);
      assert_eq!(playback.state(), PlaybackState::Stopped);
    }
    return;
  }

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
