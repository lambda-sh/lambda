use std::sync::Arc;

use super::{
  CommandQueue,
  PlaybackCommand,
  PlaybackCommandQueue,
  PlaybackController,
  PlaybackSharedState,
  PlaybackState,
  DEFAULT_GAIN_RAMP_FRAMES,
  DEFAULT_OUTPUT_CHANNELS,
  DEFAULT_OUTPUT_SAMPLE_RATE,
  MAX_PLAYBACK_CHANNELS,
};
use crate::audio::{
  AudioError,
  AudioOutputDevice,
  AudioOutputDeviceBuilder,
  SoundBuffer,
};

/// Observe the existing enqueue result, including best-effort operations
/// whose public APIs intentionally ignore a full queue. Never retry.
///
/// # Arguments
/// - `queue` - Playback queue receiving the request.
/// - `command` - Command transferred to the queue on success.
///
/// # Returns
/// Success once the command has been enqueued.
///
/// # Errors
/// Returns the rejected command when the queue cannot accept it.
#[inline]
fn enqueue(
  queue: &PlaybackCommandQueue,
  command: PlaybackCommand,
) -> Result<(), PlaybackCommand> {
  #[cfg(feature = "profiling-audio")]
  let play = matches!(command, PlaybackCommand::Play { .. });
  let result = queue.push(command);
  #[cfg(feature = "profiling-audio")]
  crate::profiling::audio::command(play, result.is_ok());
  return result;
}

/// Destination for commands from a sound instance.
enum PlaybackTarget {
  /// The context shares a command queue and state across successive sounds.
  AudioContext(Arc<PlaybackCommandQueue>, Arc<PlaybackSharedState>),
  /// The mixer gives each voice its own controls.
  #[cfg(feature = "audio-mixer")]
  AudioMixer(super::mixer::VoiceHandle),
}

/// Controls one playback. Inactive handles ignore commands and report stopped.
///
/// An audio context keeps only its latest handle active. Mixer handles
/// expire on stop or completion. Dropping one lets a playing one-shot
/// finish and ends a looping or paused sound.
pub struct SoundInstance {
  /// Context generation, or zero for an independently owned mixer voice.
  instance_id: u64,
  /// Dispatch destination fixed at admission.
  target: PlaybackTarget,
}

impl SoundInstance {
  /// Bind an independent playback to its own controls.
  ///
  /// # Arguments
  /// - `handle` - Unique control owner for an admitted mixer voice.
  ///
  /// # Returns
  /// A handle that expires permanently after stop or completion.
  #[cfg(feature = "audio-mixer")]
  pub(super) fn from_mixer_handle(handle: super::mixer::VoiceHandle) -> Self {
    return Self {
      instance_id: 0,
      target: PlaybackTarget::AudioMixer(handle),
    };
  }

  /// Resolve the shared state this handle can still control.
  ///
  /// The latest context handle can restart a stopped sound. A stopped
  /// mixer handle has expired, even if its slot is still fading.
  ///
  /// # Returns
  /// The live controls or `None` for a replaced or expired handle.
  fn resolve_active_state(&self) -> Option<&PlaybackSharedState> {
    return match &self.target {
      PlaybackTarget::AudioContext(_, state) => {
        (state.active_instance_id() == self.instance_id).then_some(state)
      }
      #[cfg(feature = "audio-mixer")]
      PlaybackTarget::AudioMixer(handle) => {
        let state = &handle.0.playback;
        (state.state() != PlaybackState::Stopped).then_some(state)
      }
    };
  }

  /// Set volume where 1.0 is normal, 0.0 is silent, >1.0 amplifies.
  ///
  /// Calls on inactive instances are no-ops.
  ///
  /// # Arguments
  /// - `volume`: The requested volume scalar.
  pub fn set_volume(&mut self, volume: f32) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.set_volume");
    if let Some(state) = self.resolve_active_state() {
      state.set_instance_volume(volume);
    }
    return;
  }

  /// Return the current volume for this instance.
  ///
  /// Inactive instances report a default volume of `1.0`.
  ///
  /// # Returns
  /// The current volume scalar.
  pub fn volume(&self) -> f32 {
    return self
      .resolve_active_state()
      .map_or(1.0, PlaybackSharedState::instance_volume);
  }

  /// Set pitch where 1.0 is normal, 0.5 is half speed, 2.0 is double.
  ///
  /// Calls on inactive instances are no-ops.
  ///
  /// # Arguments
  /// - `pitch`: The requested playback rate multiplier.
  pub fn set_pitch(&mut self, pitch: f32) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.set_pitch");
    if let Some(state) = self.resolve_active_state() {
      state.set_instance_pitch(pitch);
    }
    return;
  }

  /// Return the current pitch/playback speed for this instance.
  ///
  /// Inactive instances report a default pitch of `1.0`.
  ///
  /// # Returns
  /// The current pitch multiplier.
  pub fn pitch(&self) -> f32 {
    return self
      .resolve_active_state()
      .map_or(1.0, PlaybackSharedState::instance_pitch);
  }

  /// Resume a paused sound or restart the current stopped context sound.
  pub fn play(&mut self) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.play");
    if self.resolve_active_state().is_none() {
      return;
    }

    match &self.target {
      PlaybackTarget::AudioContext(queue, _) => {
        let _ = enqueue(
          queue,
          PlaybackCommand::Play {
            instance_id: self.instance_id,
          },
        );
      }
      #[cfg(feature = "audio-mixer")]
      PlaybackTarget::AudioMixer(handle) => {
        handle.0.playback.request_playing(true)
      }
    }
    return;
  }

  /// Pause playback, preserving playback position.
  pub fn pause(&mut self) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.pause");
    if self.resolve_active_state().is_none() {
      return;
    }

    match &self.target {
      PlaybackTarget::AudioContext(queue, _) => {
        let _ = enqueue(
          queue,
          PlaybackCommand::Pause {
            instance_id: self.instance_id,
          },
        );
      }
      #[cfg(feature = "audio-mixer")]
      PlaybackTarget::AudioMixer(handle) => {
        handle.0.playback.request_playing(false)
      }
    }
    return;
  }

  /// Stop playback, resetting a context sound or expiring a mixer handle.
  pub fn stop(&mut self) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.stop");
    if self.resolve_active_state().is_none() {
      return;
    }

    match &self.target {
      PlaybackTarget::AudioContext(queue, _) => {
        let _ = enqueue(
          queue,
          PlaybackCommand::Stop {
            instance_id: self.instance_id,
          },
        );
      }
      #[cfg(feature = "audio-mixer")]
      PlaybackTarget::AudioMixer(handle) => {
        handle.0.playback.set_state(PlaybackState::Stopped)
      }
    }
    return;
  }

  /// Enable or disable looping playback.
  ///
  /// # Arguments
  /// - `looping`: Whether the sound should loop on completion.
  pub fn set_looping(&mut self, looping: bool) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.set_looping");
    if self.resolve_active_state().is_none() {
      return;
    }

    match &self.target {
      PlaybackTarget::AudioContext(queue, _) => {
        let _ = enqueue(
          queue,
          PlaybackCommand::SetLooping {
            instance_id: self.instance_id,
            looping,
          },
        );
      }
      #[cfg(feature = "audio-mixer")]
      PlaybackTarget::AudioMixer(handle) => handle
        .0
        .looping
        .store(looping, std::sync::atomic::Ordering::Release),
    }
    return;
  }

  /// Query the current state of this instance.
  ///
  /// # Returns
  /// The current transport state.
  pub fn state(&self) -> PlaybackState {
    return self
      .resolve_active_state()
      .map_or(PlaybackState::Stopped, PlaybackSharedState::state);
  }

  /// Convenience query for `state() == PlaybackState::Playing`.
  ///
  /// # Returns
  /// `true` if the instance state is `Playing`.
  pub fn is_playing(&self) -> bool {
    return self.state() == PlaybackState::Playing;
  }

  /// Convenience query for `state() == PlaybackState::Paused`.
  ///
  /// # Returns
  /// `true` if the instance state is `Paused`.
  pub fn is_paused(&self) -> bool {
    return self.state() == PlaybackState::Paused;
  }

  /// Convenience query for `state() == PlaybackState::Stopped`.
  ///
  /// # Returns
  /// `true` if the instance state is `Stopped`.
  pub fn is_stopped(&self) -> bool {
    return self.state() == PlaybackState::Stopped;
  }
}

/// A playback context owning an output device and one active playback slot.
pub struct AudioContext {
  _output_device: Option<AudioOutputDevice>,
  command_queue: Arc<PlaybackCommandQueue>,
  shared_state: Arc<PlaybackSharedState>,
  next_instance_id: u64,
  output_sample_rate: u32,
  output_channels: u16,
}

/// Builder for creating an `AudioContext`.
#[derive(Debug, Clone)]
pub struct AudioContextBuilder {
  sample_rate: Option<u32>,
  channels: Option<u16>,
  label: Option<String>,
}

impl AudioContextBuilder {
  /// Create a builder with engine defaults.
  ///
  /// # Returns
  /// A builder with no explicit configuration requests.
  pub fn new() -> Self {
    return Self {
      sample_rate: None,
      channels: None,
      label: None,
    };
  }

  /// Request an output sample rate.
  ///
  /// # Arguments
  /// - `rate`: Requested output sample rate in frames per second.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_sample_rate(mut self, rate: u32) -> Self {
    self.sample_rate = Some(rate);
    return self;
  }

  /// Request an output channel count.
  ///
  /// # Arguments
  /// - `channels`: Requested interleaved output channel count.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_channels(mut self, channels: u16) -> Self {
    self.channels = Some(channels);
    return self;
  }

  /// Attach a label for diagnostics.
  ///
  /// # Arguments
  /// - `label`: A human-readable label used for diagnostics.
  ///
  /// # Returns
  /// The updated builder.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Open a single stream for independent, overlapping sounds.
  ///
  /// # Arguments
  /// - `max_voices` - Number of simultaneous sounds, from 1 through 256.
  ///
  /// # Returns
  /// An empty mixer at unity gain, defaulting to 48 kHz stereo.
  ///
  /// # Errors
  /// Rejects an invalid capacity, rate or channel count before setup.
  /// Propagates device selection, format and stream errors.
  #[cfg(feature = "audio-mixer")]
  pub fn build_mixer(
    self,
    max_voices: usize,
  ) -> Result<super::AudioMixer, AudioError> {
    let rate = self.sample_rate.unwrap_or(DEFAULT_OUTPUT_SAMPLE_RATE);
    let channels = self.channels.unwrap_or(DEFAULT_OUTPUT_CHANNELS);
    let mut builder = AudioOutputDeviceBuilder::new()
      .with_sample_rate(rate)
      .with_channels(channels);
    if let Some(label) = self.label {
      builder = builder.with_label(&label);
    }

    return super::AudioMixer::open_with_device(
      max_voices,
      rate,
      channels,
      |mut renderer| {
        return builder.build_with_output_callback(move |writer, info| {
          renderer.render(writer, info);
        });
      },
    );
  }

  /// Build an `AudioContext` using the requested configuration.
  ///
  /// # Returns
  /// An initialized audio context handle.
  ///
  /// # Errors
  /// Returns an error if the output device cannot be initialized or if the
  /// requested configuration is invalid or unsupported.
  pub fn build(self) -> Result<AudioContext, AudioError> {
    let sample_rate = self.sample_rate.unwrap_or(DEFAULT_OUTPUT_SAMPLE_RATE);
    let channels = self.channels.unwrap_or(DEFAULT_OUTPUT_CHANNELS);

    if channels as usize > MAX_PLAYBACK_CHANNELS {
      return Err(AudioError::InvalidChannels {
        requested: channels,
      });
    }

    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    let command_queue_for_callback = command_queue.clone();
    let shared_state_for_callback = shared_state.clone();

    let mut controller = PlaybackController::new_with_ramp_frames(
      channels as usize,
      DEFAULT_GAIN_RAMP_FRAMES,
      command_queue_for_callback,
      shared_state_for_callback,
    );

    let mut output_builder = AudioOutputDeviceBuilder::new()
      .with_sample_rate(sample_rate)
      .with_channels(channels);

    if let Some(label) = self.label {
      output_builder = output_builder.with_label(&label);
    }

    let output_device = output_builder.build_with_output_callback(
      move |writer, callback_info| {
        if callback_info.sample_rate != sample_rate
          || callback_info.channels != channels
        {
          writer.clear();
          return;
        }

        controller.render(writer);
        return;
      },
    )?;

    return Ok(AudioContext {
      _output_device: Some(output_device),
      command_queue,
      shared_state,
      next_instance_id: 1,
      output_sample_rate: sample_rate,
      output_channels: channels,
    });
  }
}

impl Default for AudioContextBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl AudioContext {
  /// Set the global/master volume applied to all playback in this context.
  ///
  /// # Arguments
  /// - `volume`: Master volume where `1.0` is normal, `0.0` is silent, and
  ///   values > `1.0` amplify.
  ///
  /// # Returns
  /// `()` after updating the master volume.
  pub fn set_master_volume(&mut self, volume: f32) {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement =
      crate::profiling::audio::operation("audio.set_master_volume");
    self.shared_state.set_master_volume(volume);
    return;
  }

  /// Return the current global/master volume for this context.
  ///
  /// # Returns
  /// The current master volume.
  pub fn master_volume(&self) -> f32 {
    return self.shared_state.master_volume();
  }

  /// Play a decoded `SoundBuffer` through this context.
  ///
  /// # Arguments
  /// - `buffer`: The decoded sound buffer to schedule for playback.
  ///
  /// # Returns
  /// A lightweight `SoundInstance` handle for controlling playback.
  ///
  /// # Errors
  /// Returns [`AudioError::InvalidData`] when the sound buffer does not match
  /// the output configuration, or when the buffer contains no samples. Returns
  /// [`AudioError::Platform`] when the internal callback command queue is full.
  pub fn play_sound(
    &mut self,
    buffer: &SoundBuffer,
  ) -> Result<SoundInstance, AudioError> {
    #[cfg(feature = "profiling-audio-detail")]
    let _measurement = crate::profiling::audio::operation("audio.play_sound");
    if buffer.sample_rate() != self.output_sample_rate {
      return Err(AudioError::InvalidData {
        details: format!(
          "sound buffer sample rate did not match output (buffer_sample_rate={}, output_sample_rate={})",
          buffer.sample_rate(),
          self.output_sample_rate
        ),
      });
    }

    if buffer.channels() != self.output_channels {
      return Err(AudioError::InvalidData {
        details: format!(
          "sound buffer channel count did not match output (buffer_channels={}, output_channels={})",
          buffer.channels(),
          self.output_channels
        ),
      });
    }

    if buffer.samples().is_empty() {
      return Err(AudioError::InvalidData {
        details: "sound buffer contained no samples".to_string(),
      });
    }

    let instance_id = self.next_instance_id;
    self.next_instance_id = self.next_instance_id.wrapping_add(1);
    if self.next_instance_id == 0 {
      self.next_instance_id = 1;
    }

    let previous_instance_id = self.shared_state.active_instance_id();
    let previous_state = self.shared_state.state();
    self.shared_state.set_active_instance_id(instance_id);
    self.shared_state.set_state(PlaybackState::Stopped);
    self.shared_state.set_instance_volume(1.0);
    self.shared_state.set_instance_pitch(1.0);

    let shared_buffer = Arc::new(buffer.clone());

    let _result = enqueue(&self.command_queue, PlaybackCommand::StopCurrent);

    if enqueue(
      &self.command_queue,
      PlaybackCommand::SetBuffer {
        instance_id,
        buffer: shared_buffer,
      },
    )
    .is_err()
    {
      self
        .shared_state
        .set_active_instance_id(previous_instance_id);
      self.shared_state.set_state(previous_state);
      return Err(AudioError::Platform {
        details: "audio playback command queue was full (SetBuffer)"
          .to_string(),
      });
    }

    if enqueue(&self.command_queue, PlaybackCommand::Play { instance_id })
      .is_err()
    {
      self
        .shared_state
        .set_active_instance_id(previous_instance_id);
      self.shared_state.set_state(previous_state);
      return Err(AudioError::Platform {
        details: "audio playback command queue was full (Play)".to_string(),
      });
    }

    self.shared_state.set_state(PlaybackState::Playing);

    return Ok(SoundInstance {
      instance_id,
      target: PlaybackTarget::AudioContext(
        self.command_queue.clone(),
        self.shared_state.clone(),
      ),
    });
  }
}

#[cfg(test)]
#[path = "measurements.rs"]
mod measurements;

#[cfg(test)]
mod tests {
  use super::*;

  fn create_test_context(sample_rate: u32, channels: u16) -> AudioContext {
    return AudioContext {
      _output_device: None,
      command_queue: Arc::new(CommandQueue::new()),
      shared_state: Arc::new(PlaybackSharedState::new()),
      next_instance_id: 1,
      output_sample_rate: sample_rate,
      output_channels: channels,
    };
  }

  #[test]
  /// `AudioContext` master volume MUST default to `1.0`.
  fn audio_context_master_volume_defaults_to_one() {
    let context = create_test_context(48_000, 2);
    assert_eq!(context.master_volume(), 1.0);
    return;
  }

  #[test]
  /// Negative master volume values MUST clamp to silence (`0.0`).
  fn audio_context_master_volume_clamps_negative_to_zero() {
    let mut context = create_test_context(48_000, 2);
    context.set_master_volume(-1.0);
    assert_eq!(context.master_volume(), 0.0);
    return;
  }

  #[test]
  /// Non-finite master volume values MUST be normalized to `1.0`.
  fn audio_context_master_volume_treats_nan_as_one() {
    let mut context = create_test_context(48_000, 2);
    context.set_master_volume(f32::NAN);
    assert_eq!(context.master_volume(), 1.0);
    return;
  }

  fn create_test_sound_buffer(
    sample_rate: u32,
    channels: u16,
    frames: usize,
  ) -> SoundBuffer {
    let sample_count = frames * channels as usize;
    let samples = vec![0.0; sample_count];
    return SoundBuffer::from_interleaved_samples_for_test(
      samples,
      sample_rate,
      channels,
    )
    .expect("test sound buffer must be valid");
  }

  fn fill_command_queue(queue: &PlaybackCommandQueue) {
    while queue.push(PlaybackCommand::StopCurrent).is_ok() {}
    return;
  }

  /// `SoundInstance` methods MUST be no-ops when the instance is inactive.
  #[test]
  fn sound_instance_is_no_op_when_inactive() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(1);
    shared_state.set_state(PlaybackState::Playing);

    let mut instance = SoundInstance {
      instance_id: 1,
      target: PlaybackTarget::AudioContext(
        command_queue.clone(),
        shared_state.clone(),
      ),
    };

    assert_eq!(instance.state(), PlaybackState::Playing);
    assert!(instance.is_playing());
    assert!(!instance.is_paused());
    assert!(!instance.is_stopped());

    shared_state.set_active_instance_id(2);
    shared_state.set_state(PlaybackState::Paused);

    assert_eq!(instance.state(), PlaybackState::Stopped);
    assert!(!instance.is_playing());
    assert!(!instance.is_paused());
    assert!(instance.is_stopped());

    instance.play();
    instance.pause();
    instance.stop();
    instance.set_looping(true);
    instance.set_volume(0.25);
    instance.set_pitch(0.5);

    assert!(command_queue.pop().is_none());
    return;
  }

  /// `SoundInstance` MUST enqueue commands when it is the active instance.
  #[test]
  fn sound_instance_enqueues_commands_when_active() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(7);
    shared_state.set_state(PlaybackState::Stopped);

    let mut instance = SoundInstance {
      instance_id: 7,
      target: PlaybackTarget::AudioContext(
        command_queue.clone(),
        shared_state.clone(),
      ),
    };

    instance.play();
    instance.pause();
    instance.set_looping(true);
    instance.stop();

    assert!(matches!(
      command_queue.pop(),
      Some(PlaybackCommand::Play { instance_id: 7 })
    ));
    assert!(matches!(
      command_queue.pop(),
      Some(PlaybackCommand::Pause { instance_id: 7 })
    ));
    assert!(matches!(
      command_queue.pop(),
      Some(PlaybackCommand::SetLooping {
        instance_id: 7,
        looping: true
      })
    ));
    assert!(matches!(
      command_queue.pop(),
      Some(PlaybackCommand::Stop { instance_id: 7 })
    ));
    assert!(command_queue.pop().is_none());
    return;
  }

  /// `SoundInstance` state queries MUST reflect the shared state when active.
  #[test]
  fn sound_instance_state_follows_shared_state_when_active() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(1);

    let instance = SoundInstance {
      instance_id: 1,
      target: PlaybackTarget::AudioContext(command_queue, shared_state.clone()),
    };

    shared_state.set_state(PlaybackState::Stopped);
    assert_eq!(instance.state(), PlaybackState::Stopped);
    assert!(instance.is_stopped());
    assert!(!instance.is_playing());
    assert!(!instance.is_paused());

    shared_state.set_state(PlaybackState::Playing);
    assert_eq!(instance.state(), PlaybackState::Playing);
    assert!(instance.is_playing());
    assert!(!instance.is_paused());
    assert!(!instance.is_stopped());

    shared_state.set_state(PlaybackState::Paused);
    assert_eq!(instance.state(), PlaybackState::Paused);
    assert!(!instance.is_playing());
    assert!(instance.is_paused());
    assert!(!instance.is_stopped());
    return;
  }

  /// `SoundInstance::volume` MUST default to `1.0` and normalize invalid values
  /// while active.
  #[test]
  fn sound_instance_volume_defaults_and_clamps_when_active() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(7);

    let mut instance = SoundInstance {
      instance_id: 7,
      target: PlaybackTarget::AudioContext(command_queue, shared_state),
    };

    assert_eq!(instance.volume(), 1.0);

    instance.set_volume(2.0);
    assert_eq!(instance.volume(), 2.0);

    instance.set_volume(-1.0);
    assert_eq!(instance.volume(), 0.0);

    instance.set_volume(f32::NAN);
    assert_eq!(instance.volume(), 1.0);
    return;
  }

  /// `SoundInstance::set_volume` MUST be a no-op when inactive and
  /// `SoundInstance::volume` MUST report `1.0`.
  #[test]
  fn sound_instance_volume_is_noop_and_defaults_when_inactive() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(2);

    let mut inactive_instance = SoundInstance {
      instance_id: 1,
      target: PlaybackTarget::AudioContext(
        command_queue.clone(),
        shared_state.clone(),
      ),
    };

    let active_instance = SoundInstance {
      instance_id: 2,
      target: PlaybackTarget::AudioContext(command_queue, shared_state),
    };

    inactive_instance.set_volume(0.0);
    assert_eq!(inactive_instance.volume(), 1.0);
    assert_eq!(active_instance.volume(), 1.0);
    return;
  }

  /// `SoundInstance::pitch` MUST default to `1.0` and normalize invalid values
  /// while active.
  #[test]
  fn sound_instance_pitch_defaults_and_clamps_when_active() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(7);

    let mut instance = SoundInstance {
      instance_id: 7,
      target: PlaybackTarget::AudioContext(command_queue, shared_state),
    };

    assert_eq!(instance.pitch(), 1.0);

    instance.set_pitch(2.0);
    assert_eq!(instance.pitch(), 2.0);

    instance.set_pitch(0.0);
    assert!(instance.pitch() > 0.0);

    instance.set_pitch(f32::NAN);
    assert_eq!(instance.pitch(), 1.0);
    return;
  }

  /// `SoundInstance::set_pitch` MUST be a no-op when inactive and
  /// `SoundInstance::pitch` MUST report `1.0`.
  #[test]
  fn sound_instance_pitch_is_noop_and_defaults_when_inactive() {
    let command_queue: Arc<PlaybackCommandQueue> =
      Arc::new(CommandQueue::new());
    let shared_state = Arc::new(PlaybackSharedState::new());

    shared_state.set_active_instance_id(2);

    let mut inactive_instance = SoundInstance {
      instance_id: 1,
      target: PlaybackTarget::AudioContext(
        command_queue.clone(),
        shared_state.clone(),
      ),
    };

    let active_instance = SoundInstance {
      instance_id: 2,
      target: PlaybackTarget::AudioContext(command_queue, shared_state),
    };

    inactive_instance.set_pitch(0.5);
    assert_eq!(inactive_instance.pitch(), 1.0);
    assert_eq!(active_instance.pitch(), 1.0);
    return;
  }

  /// The builder MUST reject unsupported channel counts before device init.
  #[test]
  fn audio_context_builder_rejects_too_many_channels() {
    let result = AudioContextBuilder::new()
      .with_channels((MAX_PLAYBACK_CHANNELS + 1) as u16)
      .build();

    assert!(matches!(
      result,
      Err(AudioError::InvalidChannels { requested })
        if requested == (MAX_PLAYBACK_CHANNELS + 1) as u16
    ));
    return;
  }

  /// Builder configuration MUST store requested fields.
  #[test]
  fn audio_context_builder_stores_configuration() {
    let builder = AudioContextBuilder::new()
      .with_sample_rate(48_000)
      .with_channels(2)
      .with_label("test-context");

    assert_eq!(builder.sample_rate, Some(48_000));
    assert_eq!(builder.channels, Some(2));
    assert_eq!(builder.label.as_deref(), Some("test-context"));
    return;
  }

  /// The builder MUST reject invalid sample rates before device selection.
  #[test]
  fn audio_context_builder_rejects_invalid_sample_rate() {
    let result = AudioContextBuilder::new().with_sample_rate(0).build();
    assert!(matches!(
      result,
      Err(AudioError::InvalidSampleRate { requested: 0 })
    ));
    return;
  }

  /// The builder MUST reject invalid channel counts before device selection.
  #[test]
  fn audio_context_builder_rejects_invalid_channels() {
    let result = AudioContextBuilder::new().with_channels(0).build();
    assert!(matches!(
      result,
      Err(AudioError::InvalidChannels { requested: 0 })
    ));
    return;
  }

  /// `play_sound` MUST reject sound buffers with mismatched sample rates.
  #[test]
  fn play_sound_rejects_sample_rate_mismatch() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(44_100, 2, 4);

    let result = context.play_sound(&buffer);
    assert!(matches!(result, Err(AudioError::InvalidData { .. })));

    assert!(context.command_queue.pop().is_none());
    assert_eq!(context.shared_state.active_instance_id(), 0);
    assert_eq!(context.shared_state.state(), PlaybackState::Stopped);
    return;
  }

  /// `play_sound` MUST reject sound buffers with mismatched channel counts.
  #[test]
  fn play_sound_rejects_channel_mismatch() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 1, 4);

    let result = context.play_sound(&buffer);
    assert!(matches!(result, Err(AudioError::InvalidData { .. })));

    assert!(context.command_queue.pop().is_none());
    assert_eq!(context.shared_state.active_instance_id(), 0);
    assert_eq!(context.shared_state.state(), PlaybackState::Stopped);
    return;
  }

  /// `play_sound` MUST reject empty sound buffers.
  #[test]
  fn play_sound_rejects_empty_samples() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 2, 0 /* frames */);

    let result = context.play_sound(&buffer);
    assert!(matches!(result, Err(AudioError::InvalidData { .. })));

    assert!(context.command_queue.pop().is_none());
    assert_eq!(context.shared_state.active_instance_id(), 0);
    assert_eq!(context.shared_state.state(), PlaybackState::Stopped);
    return;
  }

  /// `play_sound` MUST schedule stop, buffer, then play commands.
  #[test]
  fn play_sound_enqueues_commands_and_updates_state() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 2, 4);

    let instance = context.play_sound(&buffer).expect("must play sound");
    assert_eq!(instance.instance_id, 1);
    assert_eq!(context.shared_state.active_instance_id(), 1);
    assert_eq!(context.shared_state.state(), PlaybackState::Playing);
    assert_eq!(instance.state(), PlaybackState::Playing);

    assert!(matches!(
      context.command_queue.pop(),
      Some(PlaybackCommand::StopCurrent)
    ));
    match context.command_queue.pop() {
      Some(PlaybackCommand::SetBuffer {
        instance_id,
        buffer: scheduled_buffer,
      }) => {
        assert_eq!(instance_id, 1);
        assert_eq!(scheduled_buffer.as_ref(), &buffer);
      }
      other => {
        panic!("expected SetBuffer command, got {other:?}");
      }
    }
    assert!(matches!(
      context.command_queue.pop(),
      Some(PlaybackCommand::Play { instance_id: 1 })
    ));
    assert!(context.command_queue.pop().is_none());
    return;
  }

  /// `play_sound` MUST reset per-instance volume to `1.0` for the new instance.
  #[test]
  fn play_sound_resets_instance_volume() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 2, 4);

    context.shared_state.set_active_instance_id(1);
    context.shared_state.set_instance_volume(0.25);

    let instance = context.play_sound(&buffer).expect("must play sound");
    assert_eq!(instance.volume(), 1.0);
    return;
  }

  /// `play_sound` MUST reset per-instance pitch to `1.0` for the new instance.
  #[test]
  fn play_sound_resets_instance_pitch() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 2, 4);

    context.shared_state.set_active_instance_id(1);
    context.shared_state.set_instance_pitch(0.5);

    let instance = context.play_sound(&buffer).expect("must play sound");
    assert_eq!(instance.pitch(), 1.0);
    return;
  }

  /// `play_sound` MUST restore previous state when the queue is full.
  #[test]
  fn play_sound_restores_state_when_queue_full_for_set_buffer() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 2, 4);

    context.shared_state.set_active_instance_id(9);
    context.shared_state.set_state(PlaybackState::Paused);

    fill_command_queue(&context.command_queue);

    let result = context.play_sound(&buffer);
    assert!(matches!(result, Err(AudioError::Platform { .. })));

    assert_eq!(context.shared_state.active_instance_id(), 9);
    assert_eq!(context.shared_state.state(), PlaybackState::Paused);
    return;
  }

  /// `play_sound` MUST restore previous state when play cannot be enqueued.
  #[test]
  fn play_sound_restores_state_when_queue_full_for_play() {
    let mut context = create_test_context(48_000, 2);
    let buffer = create_test_sound_buffer(48_000, 2, 4);

    context.shared_state.set_active_instance_id(3);
    context.shared_state.set_state(PlaybackState::Paused);

    fill_command_queue(&context.command_queue);
    let _first_popped = context.command_queue.pop();
    let _second_popped = context.command_queue.pop();

    let result = context.play_sound(&buffer);
    assert!(matches!(result, Err(AudioError::Platform { .. })));

    assert_eq!(context.shared_state.active_instance_id(), 3);
    assert_eq!(context.shared_state.state(), PlaybackState::Paused);
    return;
  }

  /// Instance ids MUST wrap without using id `0`.
  #[test]
  fn play_sound_instance_id_wraps_to_one() {
    let mut context = create_test_context(48_000, 2);
    context.next_instance_id = u64::MAX;

    let buffer = create_test_sound_buffer(48_000, 2, 4);

    let instance = context.play_sound(&buffer).expect("must play sound");
    assert_eq!(instance.instance_id, u64::MAX);
    assert_eq!(context.next_instance_id, 1);
    return;
  }
}
