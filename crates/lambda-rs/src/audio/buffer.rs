#![allow(clippy::needless_return)]

use std::{
  path::Path,
  sync::Arc,
};

use crate::audio::AudioError;

/// Per-load options controlling the maximum decoded sample payload.
///
/// The default is 128 MiB per buffer. Codec scratch memory and encoded
/// input storage are outside this decoded payload limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SoundBufferLoadOptions {
  /// Maximum decoded interleaved sample bytes accepted by a load.
  maximum_decoded_bytes: usize,
}

impl Default for SoundBufferLoadOptions {
  /// Create options with the default decoded payload budget.
  ///
  /// # Returns
  /// Options limited to 128 MiB per sound buffer.
  fn default() -> Self {
    return Self {
      maximum_decoded_bytes:
        lambda_platform::audio::symphonia::DEFAULT_MAX_DECODED_BYTES,
    };
  }
}

impl SoundBufferLoadOptions {
  /// Set the maximum decoded sample payload for a load.
  ///
  /// # Arguments
  /// - `maximum_bytes`: Maximum interleaved `f32` sample bytes. A zero limit
  ///   rejects any nonempty decoded audio.
  ///
  /// # Returns
  /// The options with the updated budget.
  pub fn with_max_decoded_bytes(mut self, maximum_bytes: usize) -> Self {
    self.maximum_decoded_bytes = maximum_bytes;
    return self;
  }

  /// Return the maximum decoded sample payload in bytes.
  ///
  /// # Returns
  /// The maximum accepted interleaved `f32` sample bytes.
  pub fn max_decoded_bytes(&self) -> usize {
    return self.maximum_decoded_bytes;
  }
}

/// Fully decoded, in-memory audio samples suitable for mixing and playback.
///
/// All loaders verify container completion before returning a buffer. The
/// default maximum decoded payload is 128 MiB; use [`SoundBufferLoadOptions`]
/// to set a different per-load limit.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundBuffer {
  /// Shared interleaved sample storage, without a final payload copy.
  samples: Arc<Vec<f32>>,
  /// Number of frames per second.
  sample_rate: u32,
  /// Number of interleaved channels per frame.
  channels: u16,
}

impl SoundBuffer {
  /// Decode a WAV file from disk into an in-memory sound buffer.
  ///
  /// This method is available when the `audio-sound-buffer-wav` feature is
  /// enabled.
  ///
  /// # Arguments
  /// - `path`: Path to a WAV file on disk.
  ///
  /// # Returns
  /// A fully decoded sound buffer with interleaved `f32` samples.
  ///
  /// # Errors
  /// Returns [`AudioError::Io`] if the file cannot be read. Returns
  /// [`AudioError::UnsupportedFormat`], [`AudioError::InvalidData`], or
  /// [`AudioError::DecodeFailed`] if decoding fails, or
  /// [`AudioError::DecodeLimitExceeded`] if the default budget is exceeded.
  #[cfg(feature = "audio-sound-buffer-wav")]
  pub fn from_wav_file(path: &Path) -> Result<Self, AudioError> {
    return Self::from_wav_file_with_options(
      path,
      SoundBufferLoadOptions::default(),
    );
  }

  /// Decode a WAV file using a caller-selected budget.
  ///
  /// # Arguments
  /// - `path`: Path to the WAV file on disk.
  /// - `options`: Maximum decoded sample payload for this load.
  ///
  /// # Returns
  /// A fully decoded sound buffer.
  ///
  /// # Errors
  /// Returns [`AudioError::Io`] if the file cannot be opened or read.
  /// Returns [`AudioError::UnsupportedFormat`] for unsupported encodings or
  /// containers, [`AudioError::InvalidData`] for malformed or incomplete
  /// input, [`AudioError::DecodeLimitExceeded`] for an exceeded budget, and
  /// [`AudioError::DecodeFailed`] for other decoding or allocation failures.
  #[cfg(feature = "audio-sound-buffer-wav")]
  pub fn from_wav_file_with_options(
    path: &Path,
    options: SoundBufferLoadOptions,
  ) -> Result<Self, AudioError> {
    #[cfg(feature = "profiling-core")]
    crate::profiling::native::setup();
    #[cfg(feature = "profiling-audio")]
    let _measurement = crate::profiling::audio::phase("audio.decode_wav");
    let decoded =
      lambda_platform::audio::symphonia::decode_wav_file_with_limit(
        path,
        options.max_decoded_bytes(),
      )
      .map_err(|error| map_decode_error(error, Some(path)))?;
    return Self::from_decoded(decoded);
  }

  /// Decode WAV container bytes into an in-memory sound buffer.
  ///
  /// This method is available when the `audio-sound-buffer-wav` feature is
  /// enabled.
  ///
  /// # Arguments
  /// - `bytes`: Full WAV container bytes.
  ///
  /// # Returns
  /// A fully decoded sound buffer with interleaved `f32` samples.
  ///
  /// # Errors
  /// Returns [`AudioError::UnsupportedFormat`], [`AudioError::InvalidData`], or
  /// [`AudioError::DecodeFailed`] if decoding fails, or
  /// [`AudioError::DecodeLimitExceeded`] if the default budget is exceeded.
  #[cfg(feature = "audio-sound-buffer-wav")]
  pub fn from_wav_bytes(bytes: &[u8]) -> Result<Self, AudioError> {
    return Self::from_wav_bytes_with_options(
      bytes,
      SoundBufferLoadOptions::default(),
    );
  }

  /// Decode WAV bytes using a caller-selected budget.
  ///
  /// # Arguments
  /// - `bytes`: Complete WAV container bytes.
  /// - `options`: Maximum decoded sample payload for this load.
  ///
  /// # Returns
  /// A fully decoded sound buffer.
  ///
  /// # Errors
  /// Returns [`AudioError::UnsupportedFormat`] for unsupported encodings or
  /// containers, [`AudioError::InvalidData`] for malformed or incomplete
  /// input, [`AudioError::DecodeLimitExceeded`] for an exceeded budget, and
  /// [`AudioError::DecodeFailed`] for other decoding or allocation failures.
  #[cfg(feature = "audio-sound-buffer-wav")]
  pub fn from_wav_bytes_with_options(
    bytes: &[u8],
    options: SoundBufferLoadOptions,
  ) -> Result<Self, AudioError> {
    #[cfg(feature = "profiling-core")]
    crate::profiling::native::setup();
    #[cfg(feature = "profiling-audio")]
    let _measurement = crate::profiling::audio::phase("audio.decode_wav");
    let decoded =
      lambda_platform::audio::symphonia::decode_wav_bytes_with_limit(
        bytes,
        options.max_decoded_bytes(),
      )
      .map_err(|error| map_decode_error(error, None))?;
    return Self::from_decoded(decoded);
  }

  /// Decode an OGG Vorbis file from disk into an in-memory sound buffer.
  ///
  /// This method is available when the `audio-sound-buffer-vorbis` feature is
  /// enabled.
  ///
  /// # Arguments
  /// - `path`: Path to an OGG Vorbis file on disk.
  ///
  /// # Returns
  /// A fully decoded sound buffer with interleaved `f32` samples.
  ///
  /// # Errors
  /// Returns [`AudioError::Io`] if the file cannot be read. Returns
  /// [`AudioError::UnsupportedFormat`], [`AudioError::InvalidData`], or
  /// [`AudioError::DecodeFailed`] if decoding fails, or
  /// [`AudioError::DecodeLimitExceeded`] if the default budget is exceeded.
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  pub fn from_ogg_file(path: &Path) -> Result<Self, AudioError> {
    return Self::from_ogg_file_with_options(
      path,
      SoundBufferLoadOptions::default(),
    );
  }

  /// Decode an Ogg Vorbis file using a caller-selected budget.
  ///
  /// # Arguments
  /// - `path`: Path to the Ogg Vorbis file on disk.
  /// - `options`: Maximum decoded sample payload for this load.
  ///
  /// # Returns
  /// A fully decoded sound buffer.
  ///
  /// # Errors
  /// Returns [`AudioError::Io`] if the file cannot be opened or read.
  /// Returns [`AudioError::UnsupportedFormat`] for unsupported encodings or
  /// containers, [`AudioError::InvalidData`] for malformed or incomplete
  /// input, [`AudioError::DecodeLimitExceeded`] for an exceeded budget, and
  /// [`AudioError::DecodeFailed`] for other decoding or allocation failures.
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  pub fn from_ogg_file_with_options(
    path: &Path,
    options: SoundBufferLoadOptions,
  ) -> Result<Self, AudioError> {
    #[cfg(feature = "profiling-core")]
    crate::profiling::native::setup();
    #[cfg(feature = "profiling-audio")]
    let _measurement = crate::profiling::audio::phase("audio.decode_ogg");
    let decoded =
      lambda_platform::audio::symphonia::decode_ogg_vorbis_file_with_limit(
        path,
        options.max_decoded_bytes(),
      )
      .map_err(|error| map_decode_error(error, Some(path)))?;
    return Self::from_decoded(decoded);
  }

  /// Decode OGG Vorbis container bytes into an in-memory sound buffer.
  ///
  /// This method is available when the `audio-sound-buffer-vorbis` feature is
  /// enabled.
  ///
  /// # Arguments
  /// - `bytes`: Full OGG container bytes.
  ///
  /// # Returns
  /// A fully decoded sound buffer with interleaved `f32` samples.
  ///
  /// # Errors
  /// Returns [`AudioError::UnsupportedFormat`], [`AudioError::InvalidData`], or
  /// [`AudioError::DecodeFailed`] if decoding fails, or
  /// [`AudioError::DecodeLimitExceeded`] if the default budget is exceeded.
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  pub fn from_ogg_bytes(bytes: &[u8]) -> Result<Self, AudioError> {
    return Self::from_ogg_bytes_with_options(
      bytes,
      SoundBufferLoadOptions::default(),
    );
  }

  /// Decode Ogg Vorbis bytes using a caller-selected budget.
  ///
  /// # Arguments
  /// - `bytes`: Complete Ogg Vorbis container bytes.
  /// - `options`: Maximum decoded sample payload for this load.
  ///
  /// # Returns
  /// A fully decoded sound buffer.
  ///
  /// # Errors
  /// Returns [`AudioError::UnsupportedFormat`] for unsupported encodings or
  /// containers, [`AudioError::InvalidData`] for malformed or incomplete
  /// input, [`AudioError::DecodeLimitExceeded`] for an exceeded budget, and
  /// [`AudioError::DecodeFailed`] for other decoding or allocation failures.
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  pub fn from_ogg_bytes_with_options(
    bytes: &[u8],
    options: SoundBufferLoadOptions,
  ) -> Result<Self, AudioError> {
    #[cfg(feature = "profiling-core")]
    crate::profiling::native::setup();
    #[cfg(feature = "profiling-audio")]
    let _measurement = crate::profiling::audio::phase("audio.decode_ogg");
    let decoded =
      lambda_platform::audio::symphonia::decode_ogg_vorbis_bytes_with_limit(
        bytes,
        options.max_decoded_bytes(),
      )
      .map_err(|error| map_decode_error(error, None))?;
    return Self::from_decoded(decoded);
  }

  /// Convert platform decoded audio into the public sound buffer
  /// representation.
  ///
  /// # Arguments
  /// - `decoded`: Decoded audio samples and associated metadata produced by the
  ///   platform layer.
  ///
  /// # Returns
  /// A sound buffer containing the provided samples and validated metadata.
  ///
  /// # Errors
  /// Returns [`AudioError::InvalidData`] if the decoded metadata or interleaved
  /// sample layout is invalid.
  fn from_decoded(
    decoded: lambda_platform::audio::symphonia::DecodedAudio,
  ) -> Result<Self, AudioError> {
    if decoded.sample_rate == 0 {
      return Err(AudioError::InvalidData {
        details: "decoded sample rate was 0".to_string(),
      });
    }

    if decoded.channels == 0 {
      return Err(AudioError::InvalidData {
        details: "decoded channel count was 0".to_string(),
      });
    }

    if decoded.samples.is_empty()
      || !decoded
        .samples
        .len()
        .is_multiple_of(decoded.channels as usize)
    {
      return Err(AudioError::InvalidData {
        details: "decoded samples must contain complete interleaved frames"
          .to_string(),
      });
    }

    return Ok(Self {
      samples: decoded.samples.into(),
      sample_rate: decoded.sample_rate,
      channels: decoded.channels,
    });
  }

  /// Construct a `SoundBuffer` from interleaved samples for unit tests.
  ///
  /// # Arguments
  /// - `samples`: Interleaved samples, `frames * channels` in length.
  /// - `sample_rate`: Sample rate in Hz.
  /// - `channels`: Interleaved channel count.
  ///
  /// # Returns
  /// A validated `SoundBuffer` constructed from the provided samples.
  ///
  /// # Errors
  /// Returns [`AudioError::InvalidData`] when the metadata is invalid or when
  /// the sample vector length is not a multiple of `channels`.
  #[cfg(all(test, feature = "audio-playback"))]
  pub(crate) fn from_interleaved_samples_for_test(
    samples: Vec<f32>,
    sample_rate: u32,
    channels: u16,
  ) -> Result<Self, AudioError> {
    if sample_rate == 0 {
      return Err(AudioError::InvalidData {
        details: "test sound buffer sample rate was 0".to_string(),
      });
    }

    if channels == 0 {
      return Err(AudioError::InvalidData {
        details: "test sound buffer channel count was 0".to_string(),
      });
    }

    if !samples.len().is_multiple_of(channels as usize) {
      return Err(AudioError::InvalidData {
        details: format!(
          "test sound buffer sample length was not divisible by channels (samples={}, channels={})",
          samples.len(),
          channels
        ),
      });
    }

    return Ok(Self {
      samples: samples.into(),
      sample_rate,
      channels,
    });
  }

  /// Return the sample rate in Hz.
  ///
  /// # Returns
  /// The sample rate in Hz.
  pub fn sample_rate(&self) -> u32 {
    return self.sample_rate;
  }

  /// Return the interleaved channel count.
  ///
  /// # Returns
  /// The channel count.
  pub fn channels(&self) -> u16 {
    return self.channels;
  }

  /// Return interleaved `f32` samples in nominal range `[-1.0, 1.0]`.
  ///
  /// # Returns
  /// A slice of interleaved samples.
  pub fn samples(&self) -> &[f32] {
    return self.samples.as_slice();
  }

  /// Return the number of frames in this buffer.
  ///
  /// # Returns
  /// The number of frames in the buffer.
  pub fn frames(&self) -> usize {
    if self.channels == 0 {
      return 0;
    }

    return self.samples.len() / self.channels as usize;
  }

  /// Return the duration of the buffer in seconds.
  ///
  /// # Returns
  /// The duration in seconds.
  pub fn duration_seconds(&self) -> f32 {
    if self.channels == 0 || self.sample_rate == 0 {
      return 0.0;
    }

    let channels = self.channels as usize;
    let frames = self.samples.len() / channels;
    return frames as f32 / self.sample_rate as f32;
  }
}

/// Map platform decode errors into backend-agnostic public errors.
///
/// # Arguments
/// - `error`: The platform decode error.
/// - `path`: The input file path, or `None` for byte loading.
///
/// # Returns
/// The equivalent public audio error.
fn map_decode_error(
  error: lambda_platform::audio::symphonia::AudioDecodeError,
  path: Option<&Path>,
) -> AudioError {
  match error {
    lambda_platform::audio::symphonia::AudioDecodeError::UnsupportedFormat {
      details,
    } => {
      return AudioError::UnsupportedFormat { details };
    }
    lambda_platform::audio::symphonia::AudioDecodeError::InvalidData {
      details,
    } => {
      return AudioError::InvalidData { details };
    }
    lambda_platform::audio::symphonia::AudioDecodeError::DecodeFailed {
      details,
    } => {
      return AudioError::DecodeFailed { details };
    }
    lambda_platform::audio::symphonia::AudioDecodeError::Io { details } => {
      return AudioError::Io { path: path.map(Path::to_path_buf), details };
    }
    lambda_platform::audio::symphonia::AudioDecodeError::DecodeLimitExceeded { maximum_bytes, attempted_bytes } => {
      return AudioError::DecodeLimitExceeded { maximum_bytes, attempted_bytes };
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Duration computation MUST match frames / sample_rate.
  #[test]
  fn duration_seconds_computes_expected_value() {
    let buffer = SoundBuffer {
      samples: vec![0.0; 48000].into(),
      sample_rate: 48000,
      channels: 1,
    };

    assert_eq!(buffer.duration_seconds(), 1.0);
    return;
  }

  /// Frames MUST return 0 when channel metadata is invalid.
  #[test]
  fn frames_returns_zero_when_channels_is_zero() {
    let buffer = SoundBuffer {
      samples: vec![0.0, 0.0].into(),
      sample_rate: 48_000,
      channels: 0,
    };

    assert_eq!(buffer.frames(), 0);
    assert_eq!(buffer.duration_seconds(), 0.0);
    return;
  }

  /// Decoded audio conversion MUST reject invalid metadata.
  #[test]
  fn from_decoded_rejects_invalid_metadata() {
    let result = SoundBuffer::from_decoded(
      lambda_platform::audio::symphonia::DecodedAudio {
        samples: vec![0.0],
        sample_rate: 0,
        channels: 1,
      },
    );
    assert!(matches!(result, Err(AudioError::InvalidData { .. })));

    let result = SoundBuffer::from_decoded(
      lambda_platform::audio::symphonia::DecodedAudio {
        samples: vec![0.0],
        sample_rate: 44_100,
        channels: 0,
      },
    );
    assert!(matches!(result, Err(AudioError::InvalidData { .. })));
    return;
  }

  /// Decode error mapping MUST preserve stable variants.
  #[test]
  fn map_decode_error_preserves_variants() {
    let unsupported = map_decode_error(
      lambda_platform::audio::symphonia::AudioDecodeError::UnsupportedFormat {
        details: "wav".to_string(),
      },
      None,
    );
    assert!(matches!(unsupported, AudioError::UnsupportedFormat { .. }));

    let invalid = map_decode_error(
      lambda_platform::audio::symphonia::AudioDecodeError::InvalidData {
        details: "bad".to_string(),
      },
      None,
    );
    assert!(matches!(invalid, AudioError::InvalidData { .. }));

    let failed = map_decode_error(
      lambda_platform::audio::symphonia::AudioDecodeError::DecodeFailed {
        details: "boom".to_string(),
      },
      None,
    );
    assert!(matches!(failed, AudioError::DecodeFailed { .. }));
    return;
  }

  /// WAV decode from bytes MUST succeed for the bundled fixture.
  #[cfg(feature = "audio-sound-buffer-wav")]
  #[test]
  fn from_wav_bytes_decodes_fixture() {
    let bytes = include_bytes!(concat!(
      env!("CARGO_MANIFEST_DIR"),
      "/../lambda-rs-platform/assets/audio/tone_s16_mono_44100.wav"
    ));

    let buffer = SoundBuffer::from_wav_bytes(bytes).expect("decode failed");
    assert_eq!(buffer.sample_rate(), 44100);
    assert_eq!(buffer.channels(), 1);
    assert!(buffer.duration_seconds() > 0.0);
    return;
  }

  /// WAV decode from file MUST succeed for the bundled fixture.
  #[cfg(feature = "audio-sound-buffer-wav")]
  #[test]
  fn from_wav_file_decodes_fixture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
      .join("../lambda-rs-platform/assets/audio/tone_s16_mono_44100.wav");

    let buffer = SoundBuffer::from_wav_file(&path).expect("decode failed");
    assert_eq!(buffer.sample_rate(), 44100);
    assert_eq!(buffer.channels(), 1);
    assert!(buffer.duration_seconds() > 0.0);
    return;
  }

  /// OGG Vorbis decode from bytes MUST succeed for the bundled fixture.
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  #[test]
  fn from_ogg_bytes_decodes_fixture() {
    let bytes = include_bytes!(concat!(
      env!("CARGO_MANIFEST_DIR"),
      "/../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
    ));

    let buffer = SoundBuffer::from_ogg_bytes(bytes).expect("decode failed");
    assert_eq!(buffer.sample_rate(), 48000);
    assert_eq!(buffer.channels(), 2);
    assert!(buffer.duration_seconds() > 0.0);
    return;
  }

  /// OGG Vorbis decode from file MUST succeed for the bundled fixture.
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  #[test]
  fn from_ogg_file_decodes_fixture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
      .join("../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg");

    let buffer = SoundBuffer::from_ogg_file(&path).expect("decode failed");
    assert_eq!(buffer.sample_rate(), 48000);
    assert_eq!(buffer.channels(), 2);
    assert!(buffer.duration_seconds() > 0.0);
    return;
  }
}
