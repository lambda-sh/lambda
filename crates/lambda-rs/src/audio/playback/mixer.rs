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
  AudioCallbackInfo,
  AudioError,
  AudioOutputDevice,
  AudioOutputWriter,
  SoundBuffer,
  SoundInstance,
};

/// Mix independent sounds on one device with the `audio-mixer` feature.
///
/// Use [`AudioContext`](super::AudioContext) for replacement playback.
/// Keep the mixer and any looping or paused handles alive.
///
/// ```no_run
/// use lambda::audio::{AudioContextBuilder, AudioError, SoundBuffer};
/// use std::path::Path;
///
/// # fn main() -> Result<(), AudioError> {
/// let engine = SoundBuffer::from_ogg_file(Path::new("engine.ogg"))?;
/// let impact = SoundBuffer::from_wav_file(Path::new("impact.wav"))?;
/// let mut mixer = AudioContextBuilder::new().build_mixer(32)?;
/// if let Some(mut motor) = mixer.play(&engine)? {
///   motor.set_looping(true);
///   motor.set_volume(0.4);
///   drop(mixer.play(&impact)?);
///   motor.set_pitch(1.25);
///   std::thread::sleep(std::time::Duration::from_secs(2));
/// }
/// # return Ok(());
/// # }
/// ```
pub struct AudioMixer {
  /// Stop the stream before releasing the pool's retained sample owners.
  device: Option<AudioOutputDevice>,
  /// Reservations for the requested output format.
  pool: VoiceSlotPool,
}

impl AudioMixer {
  /// Allocate the voice slots and renderer without opening a device.
  ///
  /// [`Self::open_with_device`] uses this pair to start the output stream.
  /// Tests and benchmarks drive the same renderer with an in-memory writer.
  ///
  /// # Arguments
  /// - `max_voices` - Simultaneous voices, 1 through 256.
  /// - `sample_rate` - Positive output rate in Hz.
  /// - `channels` - Output channel count, 1 through 8.
  ///
  /// # Returns
  /// The application owner and its device-free render endpoint.
  ///
  /// # Errors
  /// Returns the invalid capacity, rate or channel count.
  pub(super) fn prepare_without_device(
    max_voices: usize,
    sample_rate: u32,
    channels: u16,
  ) -> Result<(Self, MixerRenderer), AudioError> {
    let pool = VoiceSlotPool::new(max_voices, sample_rate, channels)?;
    let renderer = MixerRenderer::new(&pool);
    return Ok((Self { device: None, pool }, renderer));
  }

  /// Attach the preallocated renderer to one output stream.
  ///
  /// `AudioContextBuilder::build_mixer` supplies `attach`, which installs
  /// the renderer as the output callback and starts the stream. The mixer
  /// retains the device handle until drop.
  ///
  /// # Arguments
  /// - `max_voices` - Maximum number of voices.
  /// - `sample_rate` - Output rate in Hz.
  /// - `channels` - Samples per output frame.
  /// - `attach` - Transfers the renderer to the device on success.
  ///
  /// # Returns
  /// An empty mixer owning the active stream.
  ///
  /// # Errors
  /// Propagates validation and device errors, discarding partial setup.
  pub(super) fn open_with_device(
    max_voices: usize,
    sample_rate: u32,
    channels: u16,
    attach: impl FnOnce(MixerRenderer) -> Result<AudioOutputDevice, AudioError>,
  ) -> Result<Self, AudioError> {
    let (mut mixer, renderer) =
      Self::prepare_without_device(max_voices, sample_rate, channels)?;
    mixer.device = Some(attach(renderer)?);
    return Ok(mixer);
  }

  /// Start independent playback at frame zero with unity volume and pitch.
  ///
  /// # Arguments
  /// - `buffer` - Complete frames matching the mixer. Samples are shared.
  ///
  /// # Returns
  /// A fresh handle or `None` at capacity. Dropped one-shots finish.
  ///
  /// # Errors
  /// Rejects invalid input or a failed start without taking a slot.
  pub fn play(
    &mut self,
    buffer: &SoundBuffer,
  ) -> Result<Option<SoundInstance>, AudioError> {
    let handle = self.pool.queue_voice_start(buffer)?;
    return Ok(handle.map(SoundInstance::from_mixer_handle));
  }

  /// Count occupied slots.
  ///
  /// # Returns
  /// The number of pending, playing, paused and fading voices.
  pub fn active_voice_count(&self) -> usize {
    return self.pool.occupied_slot_count();
  }

  /// Set the linear gain applied before final limiting.
  ///
  /// # Arguments
  /// - `volume` - Negative values mute and non-finite values select unity.
  pub fn set_master_volume(&mut self, volume: f32) {
    self.pool.shared.master.set_master_volume(volume);
    return;
  }

  /// Read the requested master gain.
  ///
  /// # Returns
  /// The normalized linear multiplier, initially 1.0.
  pub fn master_volume(&self) -> f32 {
    return self.pool.shared.master.master_volume();
  }
}

impl Drop for AudioMixer {
  /// Expire live and queued voices before the stream and pool drop in order.
  fn drop(&mut self) {
    for owner in self.pool.owners.iter().flatten() {
      owner.controls.playback.set_state(PlaybackState::Stopped);
    }
    return;
  }
}

/// Controls belong to one play, even after the slot has been reused.
pub(super) struct VoiceControls {
  /// Requested transport state, volume and pitch.
  pub(super) playback: PlaybackSharedState,
  /// Whether to wrap the cursor at the end of the source.
  pub(super) looping: AtomicBool,
}

/// Application-side ownership of one voice's controls.
pub(super) struct VoiceHandle(
  /// Shared with this playback only. No sample or stream ownership.
  pub(super) Arc<VoiceControls>,
);

impl Drop for VoiceHandle {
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

/// A queued voice start. The pool retains a copy until slot reuse or drop.
#[derive(Clone)]
struct VoiceStartRequest {
  /// Reserved index in both slot arrays.
  index: usize,
  /// Shared, immutable sample storage.
  buffer: SoundBuffer,
  /// Fresh state independent of the previous occupant.
  controls: Arc<VoiceControls>,
}

/// Master gain, queued starts and slot occupancy shared with the renderer.
struct MixerSharedState<const QUEUE_CAPACITY: usize> {
  /// Master volume sampled once per output buffer.
  master: PlaybackSharedState,
  /// Only the mixer pushes. Only the render callback pops.
  starts: CommandQueue<VoiceStartRequest, QUEUE_CAPACITY>,
  /// False once the callback has dropped every reference for this slot.
  occupied: Box<[AtomicBool]>,
}

/// Application-owned voice slots that retain samples until reuse or teardown.
struct VoiceSlotPool<const QUEUE_CAPACITY: usize = PLAYBACK_COMMAND_CAPACITY> {
  /// Retain one owner per slot so callback drops cannot free memory.
  owners: Box<[Option<VoiceStartRequest>]>,
  /// Mixer controls and slot coordination shared with the callback.
  shared: Arc<MixerSharedState<QUEUE_CAPACITY>>,
  /// Output rate in frames per second.
  sample_rate: u32,
  /// Interleaved samples per output frame.
  channels: u16,
}

/// Validate decoded metadata before inspecting slot availability.
///
/// # Arguments
/// - `sample_count` - Total interleaved sample count.
/// - `source_format` - Source frame rate and channel count.
/// - `output_format` - Configured frame rate and nonzero channel count.
///
/// # Returns
/// Success when the input contains complete matching frames.
///
/// # Errors
/// Returns invalid data for empty, incomplete or mismatched input.
fn validate_buffer_format(
  sample_count: usize,
  source_format: (u32, u16),
  output_format: (u32, u16),
) -> Result<(), AudioError> {
  if source_format != output_format
    || sample_count == 0
    || !sample_count.is_multiple_of(output_format.1 as usize)
  {
    return Err(AudioError::InvalidData {
      details: format!(
        "expected complete frames at {output_format:?} (Hz, channels), \
         got {sample_count} samples at {source_format:?}"
      ),
    });
  }
  return Ok(());
}

impl<const QUEUE_CAPACITY: usize> VoiceSlotPool<QUEUE_CAPACITY> {
  /// Allocate all reservations before opening the stream.
  ///
  /// # Arguments
  /// - `max_voices` - Concurrent voices, from 1 through 256.
  /// - `sample_rate` - Positive output frame rate in Hz.
  /// - `channels` - Output channel count, from 1 through 8.
  ///
  /// # Returns
  /// An empty pool configured for the requested format.
  ///
  /// # Errors
  /// Reports the invalid capacity, rate or channel count before allocation.
  fn new(
    max_voices: usize,
    sample_rate: u32,
    channels: u16,
  ) -> Result<Self, AudioError> {
    if !(1..=256).contains(&max_voices) {
      return Err(AudioError::InvalidData {
        details: format!("requested {max_voices} voices, expected 1..=256"),
      });
    }
    if sample_rate == 0 {
      return Err(AudioError::InvalidSampleRate {
        requested: sample_rate,
      });
    }
    if !(1..=MAX_PLAYBACK_CHANNELS).contains(&(channels as usize)) {
      return Err(AudioError::InvalidChannels {
        requested: channels,
      });
    }

    return Ok(Self {
      owners: vec![None; max_voices].into_boxed_slice(),
      shared: Arc::new(MixerSharedState {
        master: PlaybackSharedState::new(),
        starts: CommandQueue::new(),
        occupied: (0..max_voices).map(|_| AtomicBool::new(false)).collect(),
      }),
      sample_rate,
      channels,
    });
  }

  /// Count reservations, including queued, paused and fading voices.
  ///
  /// # Returns
  /// The number of slots still unavailable for new starts.
  fn occupied_slot_count(&self) -> usize {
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
  fn queue_voice_start(
    &mut self,
    buffer: &SoundBuffer,
  ) -> Result<Option<VoiceHandle>, AudioError> {
    validate_buffer_format(
      buffer.samples().len(),
      (buffer.sample_rate(), buffer.channels()),
      (self.sample_rate, self.channels),
    )?;
    let Some(index) = self
      .shared
      .occupied
      .iter()
      .position(|slot| !slot.load(Ordering::Acquire))
    else {
      return Ok(None);
    };

    let controls = Arc::new(VoiceControls {
      playback: PlaybackSharedState::new(),
      looping: AtomicBool::new(false),
    });
    controls.playback.set_state(PlaybackState::Playing);
    let start = VoiceStartRequest {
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
    return Ok(Some(VoiceHandle(controls)));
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

  /// Apply a transport change and redirect the gain ramp if needed.
  ///
  /// # Arguments
  /// - `requested_state` - Requested transport state. Stop is terminal.
  fn apply_transport_state(&mut self, requested_state: PlaybackState) {
    if self.state == requested_state || self.state == PlaybackState::Stopped {
      return;
    }

    if requested_state == PlaybackState::Playing {
      self.gain.start(1.0, DEFAULT_GAIN_RAMP_FRAMES);
    } else if self.state == PlaybackState::Playing {
      self.gain.start(0.0, DEFAULT_GAIN_RAMP_FRAMES);
    }
    self.state = requested_state;
    return;
  }

  /// Add one frame without clearing or limiting any other contribution.
  ///
  /// # Arguments
  /// - `frame` - Accumulator with one entry per configured channel.
  /// - `volume` - Normalized linear voice gain.
  /// - `pitch` - Positive source frames per output frame.
  /// - `looping` - Whether interpolation and advancement wrap at the end.
  fn mix_into_frame(
    &mut self,
    frame: &mut [f64],
    volume: f64,
    pitch: f64,
    looping: bool,
  ) {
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
        self.apply_transport_state(PlaybackState::Stopped);
      }
    }
    return;
  }
}

/// Callback-owned cursors and scratch storage allocated before playback.
pub(super) struct MixerRenderer {
  /// The only consumer of the mixer start queue.
  shared: Arc<MixerSharedState<PLAYBACK_COMMAND_CAPACITY>>,
  /// Configured output rate and channels.
  format: (u32, u16),
  /// Persistent cursors paired with their unique playback identities.
  slots: Vec<Option<(Voice, Arc<VoiceControls>)>>,
  /// Slot index, gain, pitch and loop flag in stable summation order.
  active: Vec<(usize, f64, f64, bool)>,
}

impl MixerRenderer {
  /// Allocate callback storage for the configured capacity.
  ///
  /// # Arguments
  /// - `pool` - Mixer reservations for this single output stream.
  ///
  /// # Returns
  /// A silent renderer with space for every slot.
  fn new(pool: &VoiceSlotPool) -> Self {
    let max_voices = pool.owners.len();
    return Self {
      shared: pool.shared.clone(),
      format: (pool.sample_rate, pool.channels),
      slots: (0..max_voices).map(|_| None).collect(),
      active: Vec::with_capacity(max_voices),
    };
  }

  /// Admit a bounded batch and snapshot controls for the entire buffer.
  fn prepare_voices_for_buffer(&mut self) {
    let starts = &self.shared.starts;
    for _ in 0..starts.pending_command_count() {
      if let Some(start) = starts.pop() {
        self.slots[start.index] =
          Some((Voice::new(start.buffer), start.controls));
      }
    }

    self.active.clear();
    for (index, slot) in self.slots.iter_mut().enumerate() {
      let Some((voice, controls)) = slot else {
        continue;
      };
      let playback = &controls.playback;
      voice.apply_transport_state(playback.state());
      if voice.state != PlaybackState::Paused || !voice.gain.is_silent() {
        self.active.push((
          index,
          f64::from(playback.instance_volume()),
          f64::from(playback.instance_pitch()),
          controls.looping.load(Ordering::Acquire),
        ));
      }
    }
    return;
  }

  /// Fill every output frame, limiting only the final channel sum.
  ///
  /// # Arguments
  /// - `writer` - Device output for this callback.
  /// - `callback_info` - Negotiated format, checked before consuming starts.
  pub(super) fn render(
    &mut self,
    writer: &mut dyn AudioOutputWriter,
    callback_info: AudioCallbackInfo,
  ) {
    if self.format != (callback_info.sample_rate, callback_info.channels)
      || writer.channels() != callback_info.channels
    {
      writer.clear();
      return;
    }
    if writer.frames() == 0 {
      return;
    }

    self.prepare_voices_for_buffer();
    let master = f64::from(self.shared.master.master_volume());
    for index in 0..writer.frames() {
      let mut sums = [0.0; MAX_PLAYBACK_CHANNELS];
      let frame = &mut sums[..callback_info.channels as usize];
      for &(slot, volume, pitch, looping) in &self.active {
        if let Some((voice, _)) = &mut self.slots[slot] {
          voice.mix_into_frame(frame, volume, pitch, looping);
        }
      }

      let mut peak = 0.0_f64;
      for sample in frame.iter_mut() {
        *sample *= master;
        peak = peak.max(sample.abs());
      }
      let scale = if peak > 0.95 {
        (1.0 - 0.0025 / (peak - 0.90)) / peak
      } else {
        1.0
      };
      for (channel, sample) in frame.iter().enumerate() {
        writer.set_sample(index, channel, (sample * scale) as f32);
      }
    }

    for (index, slot) in self.slots.iter_mut().enumerate() {
      let Some((voice, controls)) = slot else {
        continue;
      };
      if voice.state == PlaybackState::Stopped {
        controls.playback.set_state(PlaybackState::Stopped);
        if voice.gain.is_silent() {
          // The producer retains both owners until this release is visible.
          *slot = None;
          self.shared.occupied[index].store(false, Ordering::Release);
        }
      }
    }
    return;
  }
}

#[cfg(test)]
mod tests {
  use super::{
    super::callback::tests::TestAudioOutput,
    *,
  };
  use crate::audio::AudioSampleFormat;

  /// Output format used by the deterministic stereo fixtures.
  const STEREO: AudioCallbackInfo = AudioCallbackInfo {
    channels: 2,
    sample_rate: 48_000,
    sample_format: AudioSampleFormat::F32,
  };

  /// Create a decoded stereo fixture.
  ///
  /// # Arguments
  /// - `samples` - Complete interleaved stereo frames.
  ///
  /// # Returns
  /// A matching buffer for the output writer.
  ///
  /// # Panics
  /// Fails on invalid test input.
  fn stereo_buffer(samples: &[f32]) -> SoundBuffer {
    return SoundBuffer::from_interleaved_samples_for_test(
      samples.to_vec(),
      48_000,
      2,
    )
    .unwrap();
  }

  /// Verify 32 independent contributions and capacity across uneven fades.
  ///
  /// # Panics
  /// Fails if a silent or expiring voice changes another contribution.
  #[test]
  fn simultaneous_voices() {
    let mut pool = VoiceSlotPool::new(32, 48_000, 2).unwrap();
    let mut renderer = MixerRenderer::new(&pool);
    let source = stereo_buffer(&[1.0 / 64.0, -1.0 / 128.0]);
    let mut handles = Vec::new();
    for _ in 0..32 {
      let handle = pool.queue_voice_start(&source).unwrap().unwrap();
      handle.0.looping.store(true, Ordering::Release);
      handles.push(handle);
    }
    drop(source);
    assert_eq!(pool.occupied_slot_count(), 32);
    let mut output = TestAudioOutput::new(2, 129);
    renderer.render(&mut output, STEREO);
    assert_eq!(&output.samples[256..], &[0.5, -0.25]);

    handles[0].0.playback.set_instance_volume(0.0);
    handles[1].0.playback.request_playing(false);
    assert!(pool
      .queue_voice_start(&stereo_buffer(&[0.0; 2]))
      .unwrap()
      .is_none());
    renderer.render(&mut output, STEREO);
    assert_eq!(output.samples[0], 31.0 / 64.0);
    assert_eq!(output.samples[256], 30.0 / 64.0);
    drop(handles.pop());
    renderer.render(&mut output, STEREO);
    assert_eq!(pool.occupied_slot_count(), 31);
    assert!(pool
      .queue_voice_start(&stereo_buffer(&[0.0; 2]))
      .unwrap()
      .is_some());
    return;
  }

  /// Compare a full mix with and without rejected requests.
  ///
  /// # Panics
  /// Fails if rejection changes any cursor, sample or reservation.
  #[test]
  fn rejection_preserves_output() {
    let source = stereo_buffer(&[0.01, 0.0, 0.0, 0.01, 0.02, 0.01]);
    let run = |submit: bool| {
      let (mut mixer, mut renderer) =
        AudioMixer::prepare_without_device(32, 48_000, 2).unwrap();
      let mut handles = Vec::new();
      for _ in 0..32 {
        let mut handle = mixer.play(&source).unwrap().unwrap();
        handle.set_looping(true);
        handles.push(handle);
      }

      let mut output = TestAudioOutput::new(2, 131);
      renderer.render(&mut output, STEREO);
      handles[0].pause();
      if submit {
        assert!(mixer.play(&source).unwrap().is_none());
        assert!(matches!(
          mixer.play(&mono_voice(&[0.5]).buffer),
          Err(AudioError::InvalidData { .. })
        ));
      }
      renderer.render(&mut output, STEREO);
      assert_eq!(mixer.active_voice_count(), 32);
      handles[1].stop();
      assert!(mixer.play(&source).unwrap().is_none());
      renderer.render(&mut TestAudioOutput::new(2, 128), STEREO);
      assert_eq!(mixer.active_voice_count(), 31);
      assert!(mixer.play(&source).unwrap().is_some());
      return output.samples;
    };
    assert_eq!(run(true), run(false));
    return;
  }

  /// Compare discarded one-shots with retained playback, including fades.
  ///
  /// # Panics
  /// Fails on changed samples, early release or a leaked paused voice.
  #[test]
  fn dropping_one_shot_and_paused_handles() {
    let source = stereo_buffer(&[0.25; 600]);
    let run = |drop_at| {
      let (mut mixer, mut renderer) =
        AudioMixer::prepare_without_device(1, 48_000, 2).unwrap();
      let mut handle = mixer.play(&source).unwrap();
      let mut output = TestAudioOutput::new(2, 113);
      let mut samples = Vec::new();
      for index in 0..4 {
        if index == drop_at {
          drop(handle.take());
        }
        renderer.render(&mut output, STEREO);
        samples.extend_from_slice(&output.samples);
        assert_eq!(mixer.active_voice_count(), usize::from(index < 3));
      }
      return samples;
    };
    let retained = run(4);
    assert_eq!(run(0), retained);
    assert_eq!(run(2), retained);

    for looping in [false, true] {
      let (mut mixer, mut renderer) =
        AudioMixer::prepare_without_device(1, 48_000, 2).unwrap();
      let mut handle = mixer.play(&source).unwrap().unwrap();
      handle.set_looping(looping);
      let mut output = TestAudioOutput::new(2, 128);
      renderer.render(&mut output, STEREO);
      handle.pause();
      renderer.render(&mut output, STEREO);
      assert_eq!(mixer.active_voice_count(), 1);
      drop(handle);
      renderer.render(&mut output, STEREO);
      assert_eq!(mixer.active_voice_count(), 0);
      assert!(output.samples.iter().all(|sample| *sample == 0.0));
    }
    return;
  }

  /// Pause a slow left channel without interrupting the right channel.
  ///
  /// # Panics
  /// Fails if a pitch or pause affects the other playback's position.
  #[test]
  fn pause_preserves_independent_playheads() {
    let mut pool = VoiceSlotPool::new(2, 48_000, 2).unwrap();
    let mut renderer = MixerRenderer::new(&pool);
    let left = pool
      .queue_voice_start(&stereo_buffer(&[0.0, 0.0, 0.5, 0.0]))
      .unwrap()
      .unwrap();
    let right = pool
      .queue_voice_start(&stereo_buffer(&[0.0, 0.25, 0.0, 0.5, 0.0, 0.75]))
      .unwrap()
      .unwrap();
    left.0.looping.store(true, Ordering::Release);
    left.0.playback.set_instance_pitch(0.5);
    right.0.looping.store(true, Ordering::Release);
    right.0.playback.set_instance_pitch(2.0);

    let mut output = TestAudioOutput::new(2, 130);
    renderer.render(&mut output, STEREO);
    assert_eq!(output.samples[258], 0.25);
    left.0.playback.request_playing(false);
    renderer.render(&mut output, STEREO);
    assert_eq!(&output.samples[256..], &[0.0, 0.25, 0.0, 0.75]);
    left.0.playback.request_playing(true);
    renderer.render(&mut output, STEREO);
    assert_eq!(&output.samples[256..], &[0.5, 0.75, 0.25, 0.5]);
    return;
  }

  /// Verify master gain, shared limiting and cancellation of extreme samples.
  ///
  /// # Panics
  /// Fails if gain order, channel balance or sample sanitization changes.
  #[test]
  fn final_gain_and_limiting() {
    let mut pool = VoiceSlotPool::new(2, 48_000, 2).unwrap();
    let mut renderer = MixerRenderer::new(&pool);
    let mut output = TestAudioOutput::new(2, 132);
    let mut handles = Vec::new();
    for sign in [-1.0, 1.0] {
      let source = stereo_buffer(&[
        0.75,
        0.375,
        f32::MAX * sign,
        f32::NAN,
        0.475,
        0.0,
        0.5,
        -0.5,
      ]);
      let handle = pool.queue_voice_start(&source).unwrap().unwrap();
      handle.0.looping.store(true, Ordering::Release);
      handles.push(handle);
    }
    pool.shared.master.set_master_volume(0.5);
    renderer.render(&mut output, STEREO);
    assert_eq!(output.samples[256], 0.75);
    pool.shared.master.set_master_volume(1.0);
    renderer.render(&mut output, STEREO);
    assert!((output.samples[0] - 0.995833).abs() < 0.00001);
    assert!((output.samples[1] - 0.497917).abs() < 0.00001);
    assert_eq!(&output.samples[2..5], &[0.0, 0.0, 0.95]);
    pool.shared.master.set_master_volume(f32::MAX);
    handles[0].0.playback.set_instance_volume(f32::MAX);
    renderer.render(&mut output, STEREO);
    assert!(output.samples.iter().all(|value| value.abs() <= 1.0));
    return;
  }

  /// Verify format recovery, natural expiry and retirement across callbacks.
  ///
  /// # Panics
  /// Fails if invalid output consumes starts or an old handle affects reuse.
  #[test]
  fn retire_after_fade() {
    for channels in [1, 8] {
      let mut pool = VoiceSlotPool::new(1, 48_000, channels).unwrap();
      let mut renderer = MixerRenderer::new(&pool);
      let source = SoundBuffer::from_interleaved_samples_for_test(
        vec![0.25; channels as usize * 129],
        48_000,
        channels,
      )
      .unwrap();
      let old = pool.queue_voice_start(&source).unwrap().unwrap();
      let info = AudioCallbackInfo { channels, ..STEREO };
      let mut output = TestAudioOutput::new(channels, 129);
      output.samples.fill(1.0);
      renderer.render(&mut output, STEREO);
      renderer.render(
        &mut output,
        AudioCallbackInfo {
          sample_rate: 1,
          ..info
        },
      );
      renderer.render(&mut TestAudioOutput::new(2, 10), info);
      renderer.render(&mut TestAudioOutput::new(channels, 0), info);
      assert!(output.samples.iter().all(|value| *value == 0.0));
      assert_eq!(pool.shared.starts.pending_command_count(), 1);

      renderer.render(&mut output, info);
      assert_eq!(old.0.playback.state(), PlaybackState::Stopped);
      renderer.render(&mut TestAudioOutput::new(channels, 127), info);
      assert_eq!(pool.occupied_slot_count(), 1);
      renderer.render(&mut TestAudioOutput::new(channels, 1), info);
      assert_eq!(pool.occupied_slot_count(), 0);

      drop(pool.queue_voice_start(&source).unwrap());
      old.0.playback.set_instance_volume(0.0);
      drop(old);
      let mut tail = TestAudioOutput::new(channels, 2049);
      renderer.render(&mut tail, info);
      assert_eq!(&tail.samples[..output.samples.len()], &output.samples);
      assert_eq!(pool.occupied_slot_count(), 0);
      renderer.render(&mut tail, info);
      assert!(tail.samples.iter().all(|value| *value == 0.0));
    }
    return;
  }

  /// Race independent controls against submissions and slot reuse.
  ///
  /// # Panics
  /// Fails if a completed sound revives or cross-talk changes the final mix.
  #[test]
  fn mixer_concurrency() {
    let (mut mixer, mut renderer) =
      AudioMixer::prepare_without_device(3, 48_000, 2).unwrap();
    let mut left = mixer.play(&stereo_buffer(&[0.5, 0.0])).unwrap().unwrap();
    let mut right = mixer.play(&stereo_buffer(&[0.0, 0.25])).unwrap().unwrap();
    left.set_looping(true);
    right.set_looping(true);

    let start = std::sync::Barrier::new(3);
    let mut output = TestAudioOutput::new(2, 259);
    std::thread::scope(|scope| {
      scope.spawn(|| {
        start.wait();
        for _ in 0..10_000 {
          left.pause();
          left.play();
          left.set_volume(0.5);
        }
      });
      scope.spawn(|| {
        start.wait();
        for _ in 0..10_000 {
          right.set_volume(2.0);
          right.set_pitch(0.5);
        }
      });
      start.wait();
      let mut previous: Option<SoundInstance> = None;
      for _ in 0..128 {
        let next = mixer.play(&stereo_buffer(&[0.0; 2])).unwrap().unwrap();
        if let Some(mut old) = previous.take() {
          old.play();
          old.stop();
          assert!(old.is_stopped());
        }
        renderer.render(&mut output, STEREO);
        assert!(next.is_stopped());
        previous = Some(next);
      }
    });

    renderer.render(&mut output, STEREO);
    assert_eq!(&output.samples[512..514], &[0.25, 0.5]);
    assert_eq!(mixer.active_voice_count(), 2);
    drop(mixer);
    assert!(left.is_stopped() && right.is_stopped());
    return;
  }

  /// Verify failed device setup, handle lifetime and pending teardown.
  ///
  /// # Panics
  /// Fails on leaked setup storage, stale control or incorrect readback.
  #[test]
  fn mixer_setup_and_handle_lifetime() {
    let mut storage = std::sync::Weak::new();
    let result = AudioMixer::open_with_device(2, 48_000, 2, |renderer| {
      storage = Arc::downgrade(&renderer.shared);
      return Err(AudioError::NoDefaultDevice);
    });
    assert!(matches!(result, Err(AudioError::NoDefaultDevice)));
    assert!(storage.upgrade().is_none());

    let (mut mixer, mut renderer) =
      AudioMixer::prepare_without_device(1, 48_000, 2).unwrap();
    assert_eq!(mixer.master_volume(), 1.0);
    mixer.set_master_volume(-1.0);
    assert_eq!(mixer.master_volume(), 0.0);
    mixer.set_master_volume(f32::NAN);
    assert_eq!(mixer.master_volume(), 1.0);
    let source = stereo_buffer(&[0.25; 2]);
    let mut first = mixer.play(&source).unwrap().unwrap();
    first.set_looping(true);
    first.set_volume(2.0);
    first.set_pitch(0.5);
    first.pause();
    assert!(first.is_paused());
    first.play();
    assert!(first.is_playing());
    let mut output = TestAudioOutput::new(2, 129);
    renderer.render(&mut output, STEREO);
    assert_eq!(output.samples[256], 0.5);
    first.stop();
    first.play();
    assert!(first.is_stopped());
    assert_eq!((first.volume(), first.pitch()), (1.0, 1.0));
    assert_eq!(mixer.active_voice_count(), 1);
    renderer.render(&mut output, STEREO);
    assert_eq!(mixer.active_voice_count(), 0);

    let mut live = mixer.play(&source).unwrap().unwrap();
    live.set_looping(true);
    first.stop();
    drop(first);
    renderer.render(&mut output, STEREO);
    assert!(live.is_playing());
    assert_eq!(output.samples[256], 0.25);

    let (mut mixer, mut renderer) =
      AudioMixer::prepare_without_device(2, 48_000, 2).unwrap();
    let mut live = mixer.play(&source).unwrap().unwrap();
    live.set_looping(true);
    renderer.render(&mut output, STEREO);
    let pending = mixer.play(&source).unwrap().unwrap();
    assert_eq!(mixer.active_voice_count(), 2);
    assert!(live.is_playing());
    drop(mixer);
    assert!(pending.is_stopped() && live.is_stopped());
    return;
  }

  /// Verify admission order, full-queue rollback and capacity recovery.
  ///
  /// # Panics
  /// Fails if a rejected request publishes any part of a voice.
  #[test]
  fn voice_admission_and_queue_rollback() {
    for (limit, accepted) in
      [(0, false), (1, true), (32, true), (256, true), (257, false)]
    {
      assert_eq!(VoiceSlotPool::<1>::new(limit, 48_000, 1).is_ok(), accepted);
    }
    assert!(validate_buffer_format(3, (48_000, 2), (48_000, 2)).is_err());
    let mut pool = VoiceSlotPool::<1>::new(2, 48_000, 1).unwrap();
    let source = mono_voice(&[0.5]).buffer;
    let first = pool.queue_voice_start(&source).unwrap().unwrap();
    assert!(matches!(
      pool.queue_voice_start(&source),
      Err(AudioError::Platform { .. })
    ));
    assert_eq!(pool.occupied_slot_count(), 1);
    let queued = pool.shared.starts.pop().unwrap();
    assert_eq!(queued.index, 0);
    assert_eq!(queued.buffer, source);
    assert!(Arc::ptr_eq(&queued.controls, &first.0));

    let second = pool.queue_voice_start(&source).unwrap().unwrap();
    assert!(!Arc::ptr_eq(&second.0, &first.0));
    assert!(pool.queue_voice_start(&source).unwrap().is_none());
    for (samples, rate, channels) in [
      (vec![], 48_000, 1),
      (vec![0.0], 1, 1),
      (vec![0.0; 2], 48_000, 2),
    ] {
      let invalid =
        SoundBuffer::from_interleaved_samples_for_test(samples, rate, channels)
          .unwrap();
      assert!(matches!(
        pool.queue_voice_start(&invalid),
        Err(AudioError::InvalidData { .. })
      ));
    }
    assert_eq!(pool.occupied_slot_count(), 2);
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
      let mut pool = VoiceSlotPool::<1>::new(1, 48_000, 1).unwrap();
      let handle = pool
        .queue_voice_start(&mono_voice(&[0.5]).buffer)
        .unwrap()
        .unwrap();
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
  fn mono_voice(samples: &[f32]) -> Voice {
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
    let mut sound = mono_voice(&[0.0, 1.0]);
    sound.mix_into_frame(&mut [0.0], 0.0, 0.5, true);
    let mut frame = [0.25];
    sound.mix_into_frame(&mut frame, 1.0, 2.0, true);
    assert_eq!(frame, [0.25 + 0.5 / 128.0]);
    assert_eq!(sound.cursor, 0.5);

    sound.mix_into_frame(&mut [0.0], 1.0, 11.0, true);
    assert_eq!(sound.cursor, 1.5);
    sound.mix_into_frame(&mut [0.0], 1.0, 2.0, true);
    assert_eq!(sound.last[0], 0.5);
    sound.mix_into_frame(&mut [0.0], 1.0, 0.5, false);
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
    let mut sound = mono_voice(&[1.0, 1.0, 1.0]);
    for index in 0..128 {
      let mut frame = [0.0];
      sound.mix_into_frame(&mut frame, 1.0, 1.0, true);
      assert_eq!(frame, [f64::from(index) / 128.0]);
    }

    sound.apply_transport_state(PlaybackState::Paused);
    for index in 0..37 {
      let mut frame = [0.0];
      sound.mix_into_frame(&mut frame, 1.0, 1.0, true);
      assert_eq!(frame, [1.0 - f64::from(index) / 128.0]);
    }
    assert_eq!(sound.cursor, 2.0);

    sound.apply_transport_state(PlaybackState::Playing);
    let mut frame = [0.0];
    sound.mix_into_frame(&mut frame, 1.0, 1.0, true);
    assert_eq!(frame, [91.0 / 128.0]);
    assert_eq!(sound.cursor, 0.0);

    sound.apply_transport_state(PlaybackState::Stopped);
    sound.apply_transport_state(PlaybackState::Playing);
    let level = f64::from(sound.gain.current);
    for index in 0..128 {
      let mut frame = [0.0];
      sound.mix_into_frame(&mut frame, 1.0, 1.0, true);
      assert_eq!(frame, [level * (1.0 - f64::from(index) / 128.0)]);
    }
    assert!(sound.gain.is_silent());

    let mut silent = mono_voice(&[0.0]);
    silent.apply_transport_state(PlaybackState::Stopped);
    assert!(silent.gain.is_silent());
    return;
  }
}
