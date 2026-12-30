#![allow(clippy::needless_return)]

//! `symphonia` dependency wrapper.
//!
//! Provides bounded and verified WAV and Ogg Vorbis decoding for `lambda-rs`.
//! It is intentionally internal and MAY change between releases.

#[cfg(feature = "audio-decode-vorbis")]
mod ogg_validation;
#[cfg(feature = "audio-decode-wav")]
mod wav_validation;

use std::{
  fmt,
  fs::File,
  io::{
    self,
    Cursor,
  },
  path::Path,
};

use symphonia::core::{
  audio::{
    AudioBufferRef,
    SampleBuffer,
  },
  codecs::{
    Decoder,
    DecoderOptions,
  },
  errors::Error,
  formats::{
    FormatOptions,
    FormatReader,
  },
  io::{
    MediaSource,
    MediaSourceStream,
  },
};
#[cfg(feature = "audio-decode-wav")]
use symphonia::default::formats::WavReader;
#[cfg(feature = "audio-decode-vorbis")]
use symphonia::{
  core::codecs::CODEC_TYPE_VORBIS,
  default::formats::OggReader,
};

/// Default maximum decoded sample payload in bytes (128 MiB).
pub const DEFAULT_MAX_DECODED_BYTES: usize = 128 * 1024 * 1024;

/// Fully decoded, interleaved `f32` samples with associated metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedAudio {
  /// Interleaved audio samples in nominal range `[-1.0, 1.0]`.
  pub samples: Vec<f32>,
  /// Sample rate in Hz.
  pub sample_rate: u32,
  /// Interleaved channel count (currently `1` or `2`).
  pub channels: u16,
}

/// Vendor-free errors produced by audio decoding helpers.
#[derive(Clone, Debug)]
pub enum AudioDecodeError {
  /// The provided bytes were not a recognized container or codec.
  UnsupportedFormat {
    /// Description of the unsupported container or codec property.
    details: String,
  },
  /// The provided bytes were recognized but invalid or corrupted.
  InvalidData {
    /// Description of the invalid or incomplete data.
    details: String,
  },
  /// A platform or backend error prevented decoding.
  DecodeFailed {
    /// Context for the backend or allocation failure.
    details: String,
  },
  /// A source read, seek, or open operation failed.
  Io {
    /// Context and message from the failed source operation.
    details: String,
  },
  /// The decoded sample payload exceeds the configured budget.
  DecodeLimitExceeded {
    /// Maximum accepted decoded bytes.
    maximum_bytes: usize,
    /// Attempted payload bytes, saturated at `u64::MAX` on overflow.
    /// For incremental decoding this is a lower bound on the full size.
    attempted_bytes: u64,
  },
}

impl fmt::Display for AudioDecodeError {
  /// Format an actionable audio failure diagnostic.
  ///
  /// # Arguments
  /// - `formatter`: Destination for formatted diagnostic text.
  ///
  /// # Returns
  /// `Ok(())` when the diagnostic is written.
  ///
  /// # Errors
  /// Returns a formatting error when the destination cannot accept the text.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::UnsupportedFormat { details } => {
        return write!(formatter, "unsupported audio format: {details}");
      }
      Self::InvalidData { details } => {
        return write!(formatter, "invalid audio data: {details}");
      }
      Self::DecodeFailed { details } => {
        return write!(formatter, "audio decode failed: {details}");
      }
      Self::Io { details } => {
        return write!(formatter, "audio I/O error: {details}");
      }
      Self::DecodeLimitExceeded {
        maximum_bytes,
        attempted_bytes,
      } => {
        return write!(
          formatter,
          "decoded audio requires at least {attempted_bytes} bytes, \
           exceeding the {maximum_bytes} byte limit"
        );
      }
    }
  }
}

impl std::error::Error for AudioDecodeError {}

/// Map a source error to a vendor-free audio error.
///
/// # Arguments
/// - `source_description`: Human-readable source format.
/// - `error`: Error while reading or seeking the source.
///
/// # Returns
/// Invalid data for premature end of source, or an I/O error otherwise.
fn map_source_error(
  source_description: &str,
  error: io::Error,
) -> AudioDecodeError {
  let details = format!("{source_description}: {error}");
  if error.kind() == io::ErrorKind::UnexpectedEof {
    return AudioDecodeError::InvalidData { details };
  }

  return AudioDecodeError::Io { details };
}

/// Map packet read or decode-time `symphonia` errors into decode errors.
///
/// This keeps the surface area stable for `lambda-rs` and avoids leaking
/// vendor-specific error types.
///
/// # Arguments
/// - `source_description`: A human-readable description used to contextualize
///   error messages (for example, `"WAV"` or `"OGG Vorbis"`).
/// - `error`: The `symphonia` read or decode error.
///
/// # Returns
/// A stable, vendor-free decode error.
fn map_read_or_decode_error(
  source_description: &str,
  error: Error,
) -> AudioDecodeError {
  match error {
    Error::Unsupported(_) => {
      return AudioDecodeError::UnsupportedFormat {
        details: format!("unsupported {source_description} audio codec"),
      };
    }
    Error::DecodeError(_) | Error::ResetRequired => {
      return AudioDecodeError::InvalidData {
        details: format!("{source_description} decode error: {error}"),
      };
    }
    Error::IoError(error) => {
      return map_source_error(source_description, error);
    }
    other => {
      return AudioDecodeError::DecodeFailed {
        details: format!("{source_description} decode failed: {other}"),
      };
    }
  }
}

/// Construct a seekable media source from owned container bytes.
///
/// # Arguments
/// - `bytes`: Complete encoded container bytes to copy.
///
/// # Returns
/// An owned seekable source positioned at its first byte.
///
/// # Errors
/// Returns `DecodeFailed` if the encoded bytes cannot be allocated.
fn source_from_bytes(
  bytes: &[u8],
) -> Result<Box<dyn MediaSource>, AudioDecodeError> {
  let mut owned = Vec::new();
  owned.try_reserve_exact(bytes.len()).map_err(|error| {
    AudioDecodeError::DecodeFailed {
      details: format!("failed to allocate encoded audio source: {error}"),
    }
  })?;
  owned.extend_from_slice(bytes);

  return Ok(Box::new(Cursor::new(owned)));
}

/// Check whether an open file can be used for seekable decoding.
///
/// # Arguments
/// - `metadata`: Result of querying the open file's metadata.
///
/// # Returns
/// `Ok(())` for a regular file.
///
/// # Errors
/// Returns `Io` if the query failed or `UnsupportedFormat` for a non-file.
fn validate_file_metadata(
  metadata: io::Result<std::fs::Metadata>,
) -> Result<(), AudioDecodeError> {
  let metadata = metadata.map_err(|error| AudioDecodeError::Io {
    details: format!("failed to inspect audio file: {error}"),
  })?;
  if !metadata.is_file() {
    return Err(AudioDecodeError::UnsupportedFormat {
      details: "audio source must be a regular file".to_string(),
    });
  }

  return Ok(());
}

/// Open a regular seekable file directly as a media source.
///
/// # Arguments
/// - `path`: Path to the encoded audio file.
///
/// # Returns
/// An open seekable source that reads from disk as needed.
///
/// # Errors
/// Returns `Io` if opening or inspecting the file fails, or
/// `UnsupportedFormat` if the input is not a regular file.
fn source_from_file(
  path: &Path,
) -> Result<Box<dyn MediaSource>, AudioDecodeError> {
  let file = File::open(path).map_err(|error| AudioDecodeError::Io {
    details: error.to_string(),
  })?;
  validate_file_metadata(file.metadata())?;

  return Ok(Box::new(file));
}

/// Reserve capacity for additional decoded samples within the byte budget.
///
/// # Arguments
/// - `samples`: Output vector containing samples decoded so far.
/// - `source_description`: Human-readable format name in allocation errors.
/// - `frames`: Number of additional decoded frames.
/// - `channels`: Interleaved samples per frame.
/// - `maximum_bytes`: Maximum accepted decoded sample payload in bytes.
///
/// # Returns
/// `Ok(())` when the additional samples can be appended within the budget.
///
/// # Errors
/// Returns `DecodeLimitExceeded` for an excessive or overflowing payload and
/// `DecodeFailed` if reservation fails.
fn reserve_additional_frames(
  samples: &mut Vec<f32>,
  source_description: &str,
  frames: u64,
  channels: u16,
  maximum_bytes: usize,
) -> Result<(), AudioDecodeError> {
  let limit_error = |attempted_bytes| AudioDecodeError::DecodeLimitExceeded {
    maximum_bytes,
    attempted_bytes,
  };

  let additional_samples = frames
    .checked_mul(u64::from(channels))
    .ok_or_else(|| limit_error(u64::MAX))?;
  let required_samples = (samples.len() as u64)
    .checked_add(additional_samples)
    .ok_or_else(|| limit_error(u64::MAX))?;
  let required_bytes = required_samples
    .checked_mul(std::mem::size_of::<f32>() as u64)
    .ok_or_else(|| limit_error(u64::MAX))?;

  if required_bytes > maximum_bytes as u64 {
    return Err(limit_error(required_bytes));
  }

  let required_capacity = required_samples as usize;
  if required_capacity <= samples.capacity() {
    return Ok(());
  }

  let maximum_samples = maximum_bytes / std::mem::size_of::<f32>();
  // Shared buffers retain the entire allocation. Grow geometrically while
  // keeping unused capacity within a quarter of the decoded sample count.
  let grown_capacity =
    samples.capacity().saturating_add(samples.capacity() / 4);
  let capacity = required_capacity.max(grown_capacity.min(maximum_samples));

  samples
    .try_reserve_exact(capacity - samples.len())
    .map_err(|error| {
      return AudioDecodeError::DecodeFailed {
        details: format!(
          "failed to allocate {source_description} sample buffer: {error}"
        ),
      };
    })?;

  return Ok(());
}

/// Structural completion evidence established before decoding.
struct DecodeExpectation {
  /// Exact PCM frame count when the container declares one authoritatively.
  frames: Option<u64>,
  /// Exact audio packet count for a validated Vorbis logical stream.
  packets: Option<u64>,
  /// Expected frames per second declared by the validated header.
  sample_rate: u32,
  /// Expected interleaved channels per frame declared by the validated header.
  channels: u16,
}

/// Decode one validated track into bounded interleaved `f32` samples.
///
/// End of input is accepted only after the decoder has produced the declared
/// PCM frames or successfully decoded every validated Vorbis audio packet.
///
/// # Arguments
/// - `format`: Container reader used to fetch packets.
/// - `track_id`: Expected single audio track identifier.
/// - `decoder`: Codec decoder for the validated track.
/// - `source_description`: Human-readable format name used for errors.
/// - `expected`: Verified stream layout and completion evidence.
/// - `samples`: Empty output vector, preallocated for known frame counts.
/// - `maximum_bytes`: Maximum decoded sample payload in bytes.
///
/// # Returns
/// Fully decoded audio and validated metadata.
///
/// # Errors
/// Returns an error for invalid, unsupported or incomplete audio, I/O or
/// decoding failure, allocation failure, or an exceeded decoded byte budget.
fn decode_track_to_interleaved_f32(
  format: &mut dyn FormatReader,
  track_id: u32,
  decoder: &mut dyn Decoder,
  source_description: &str,
  expected: DecodeExpectation,
  mut samples: Vec<f32>,
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  let mut decoded_packets = 0_u64;
  let mut wav_sample_format_validated = false;

  loop {
    let packet = match format.next_packet() {
      Ok(packet) => packet,
      Err(Error::IoError(error))
        if error.kind() == io::ErrorKind::UnexpectedEof =>
      {
        break
      }
      Err(error) => {
        return Err(map_read_or_decode_error(source_description, error))
      }
    };

    if packet.track_id() != track_id {
      return Err(AudioDecodeError::InvalidData {
        details: format!("{source_description} returned an unexpected track"),
      });
    }

    let decoded = decoder
      .decode(&packet)
      .map_err(|error| map_read_or_decode_error(source_description, error))?;
    let channels = decoded.spec().channels.count() as u16;
    let frames = decoded.frames();
    if decoded.spec().rate != expected.sample_rate
      || channels != expected.channels
      || frames as u64 != packet.dur()
    {
      return Err(AudioDecodeError::InvalidData { details: format!("{source_description} packet sample layout or duration differs from the validated stream") });
    }
    decoded_packets = decoded_packets.checked_add(1).ok_or_else(|| {
      AudioDecodeError::InvalidData {
        details: format!("{source_description} decoded packet count overflow"),
      }
    })?;
    if expected
      .packets
      .is_some_and(|count| decoded_packets > count)
    {
      return Err(AudioDecodeError::InvalidData { details: format!("{source_description} decoded more packets than the validated stream contains") });
    }

    if frames == 0 {
      continue;
    }

    if expected.frames.is_some() && !wav_sample_format_validated {
      validate_wav_decoded_sample_format(&decoded)?;
      wav_sample_format_validated = true;
    }

    reserve_additional_frames(
      &mut samples,
      source_description,
      frames as u64,
      channels,
      maximum_bytes,
    )?;

    let mut sample_buffer =
      SampleBuffer::<f32>::new(frames as u64, *decoded.spec());
    sample_buffer.copy_interleaved_ref(decoded);
    samples.extend_from_slice(sample_buffer.samples());
  }

  let frames = samples.len() as u64 / u64::from(expected.channels);
  if samples.is_empty()
    || expected.frames.is_some_and(|count| frames != count)
    || expected
      .packets
      .is_some_and(|count| decoded_packets != count)
  {
    return Err(AudioDecodeError::InvalidData { details: format!("{source_description} incomplete decode: decoded {frames} frames and {decoded_packets} packets; expected frames {:?}, packets {:?}", expected.frames, expected.packets) });
  }

  return Ok(DecodedAudio {
    samples,
    sample_rate: expected.sample_rate,
    channels: expected.channels,
  });
}

/// Validate the sample format returned by `symphonia` for WAV decoding.
///
/// The engine surface currently supports WAV inputs that decode to:
/// - 16-bit signed integer (`S16`)
/// - 24-bit signed integer (`S24`)
/// - 32-bit float (`F32`)
///
/// # Arguments
/// - `decoded`: The decoded packet audio buffer view.
///
/// # Returns
/// `Ok(())` when the decoded sample format is supported.
///
/// # Errors
/// Returns [`AudioDecodeError::UnsupportedFormat`] if the decoded sample format
/// is not supported by the current engine surface.
fn validate_wav_decoded_sample_format(
  decoded: &AudioBufferRef<'_>,
) -> Result<(), AudioDecodeError> {
  match decoded {
    AudioBufferRef::S16(_)
    | AudioBufferRef::S24(_)
    | AudioBufferRef::F32(_) => {
      return Ok(());
    }
    other => {
      return Err(AudioDecodeError::UnsupportedFormat {
        details: format!(
          "unsupported WAV decoded sample format: {}",
          wav_decoded_sample_format_name(other)
        ),
      });
    }
  }
}

/// Return a stable string name for WAV decoded sample formats.
///
/// # Arguments
/// - `decoded`: The decoded packet audio buffer view.
///
/// # Returns
/// A stable name for diagnostics and error messages.
fn wav_decoded_sample_format_name(
  decoded: &AudioBufferRef<'_>,
) -> &'static str {
  match decoded {
    AudioBufferRef::U8(_) => "U8",
    AudioBufferRef::U16(_) => "U16",
    AudioBufferRef::U24(_) => "U24",
    AudioBufferRef::U32(_) => "U32",
    AudioBufferRef::S8(_) => "S8",
    AudioBufferRef::S16(_) => "S16",
    AudioBufferRef::S24(_) => "S24",
    AudioBufferRef::S32(_) => "S32",
    AudioBufferRef::F32(_) => "F32",
    AudioBufferRef::F64(_) => "F64",
  }
}

/// Decode WAV bytes into interleaved `f32` samples.
///
/// # Arguments
/// - `bytes`: Complete WAV container bytes.
///
/// # Returns
/// Fully decoded audio with interleaved `f32` samples and associated metadata.
///
/// # Errors
/// Returns [`AudioDecodeError::UnsupportedFormat`] if the bytes are not a WAV
/// file or use an unsupported encoding. Returns
/// [`AudioDecodeError::InvalidData`] if the bytes are a WAV container but are
/// invalid or corrupted. Returns
/// [`AudioDecodeError::DecodeFailed`] for other backend failures and
/// [`AudioDecodeError::DecodeLimitExceeded`] when the default budget is exceeded.
#[cfg(feature = "audio-decode-wav")]
pub fn decode_wav_bytes(
  bytes: &[u8],
) -> Result<DecodedAudio, AudioDecodeError> {
  return decode_wav_bytes_with_limit(bytes, DEFAULT_MAX_DECODED_BYTES);
}

/// Decode WAV bytes within a decoded sample budget.
///
/// # Arguments
/// - `bytes`: Complete WAV container bytes.
/// - `maximum_bytes`: Maximum decoded interleaved sample payload in bytes.
///
/// # Returns
/// The fully decoded samples and metadata.
///
/// # Errors
/// Returns an error for unsupported, malformed or undecodable input, or
/// when the decoded sample payload exceeds the configured budget.
#[cfg(feature = "audio-decode-wav")]
pub fn decode_wav_bytes_with_limit(
  bytes: &[u8],
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  return decode_wav_source(source_from_bytes(bytes)?, maximum_bytes);
}

/// Decode a WAV file directly within a decoded sample budget.
///
/// # Arguments
/// - `path`: Path to a complete encoded WAV file.
/// - `maximum_bytes`: Maximum decoded interleaved sample bytes.
///
/// # Returns
/// Fully decoded audio from the file.
///
/// # Errors
/// Returns an error for I/O failure, unsupported or malformed input,
/// decoding failure, or an exceeded budget.
#[cfg(feature = "audio-decode-wav")]
pub fn decode_wav_file_with_limit(
  path: &Path,
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  return decode_wav_source(source_from_file(path)?, maximum_bytes);
}

/// Decode a seekable WAV container.
///
/// # Arguments
/// - `source`: Owned, seekable encoded source.
/// - `maximum_bytes`: Maximum decoded interleaved sample bytes.
///
/// # Returns
/// Fully decoded audio from the selected track.
///
/// # Errors
/// Returns an error for I/O failure, unsupported or malformed input,
/// decoding failure, or an exceeded budget.
#[cfg(feature = "audio-decode-wav")]
fn decode_wav_source(
  mut source: Box<dyn MediaSource>,
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  let completion = wav_validation::validate_wav(&mut *source)?;

  // Reject oversized audio before the reader allocates ancillary metadata.
  let mut samples = Vec::new();
  reserve_additional_frames(
    &mut samples,
    "WAV",
    completion.frames,
    completion.channels,
    maximum_bytes,
  )?;

  let stream = MediaSourceStream::new(source, Default::default());
  let mut format = WavReader::try_new(stream, &FormatOptions::default())
    .map_err(|error| map_read_or_decode_error("WAV", error))?;
  let (track_id, codec_params) = match format.default_track() {
    Some(track) => (track.id, track.codec_params.clone()),
    None => {
      return Err(AudioDecodeError::InvalidData {
        details: "no default audio track found".to_string(),
      });
    }
  };

  let mut decoder = symphonia::default::get_codecs()
    .make(&codec_params, &DecoderOptions::default())
    .map_err(|error| map_read_or_decode_error("WAV", error))?;

  return decode_track_to_interleaved_f32(
    &mut format,
    track_id,
    &mut *decoder,
    "WAV",
    DecodeExpectation {
      frames: Some(completion.frames),
      packets: None,
      sample_rate: completion.sample_rate,
      channels: completion.channels,
    },
    samples,
    maximum_bytes,
  );
}

/// Decode OGG Vorbis bytes into interleaved `f32` samples.
///
/// # Arguments
/// - `bytes`: Complete OGG container bytes.
///
/// # Returns
/// Fully decoded audio with interleaved `f32` samples and associated metadata.
///
/// # Errors
/// Returns [`AudioDecodeError::UnsupportedFormat`] if the bytes are not an OGG
/// container, or if the OGG stream is not Vorbis. Returns
/// [`AudioDecodeError::InvalidData`] if the container is invalid or corrupted.
/// Returns [`AudioDecodeError::DecodeFailed`] for other backend failures.
#[cfg(feature = "audio-decode-vorbis")]
pub fn decode_ogg_vorbis_bytes(
  bytes: &[u8],
) -> Result<DecodedAudio, AudioDecodeError> {
  return decode_ogg_vorbis_bytes_with_limit(bytes, DEFAULT_MAX_DECODED_BYTES);
}

/// Decode Ogg Vorbis bytes within a decoded sample budget.
///
/// # Arguments
/// - `bytes`: Complete Ogg Vorbis container bytes.
/// - `maximum_bytes`: Maximum decoded interleaved sample payload in bytes.
///
/// # Returns
/// The fully decoded samples and metadata.
///
/// # Errors
/// Returns an error for unsupported, malformed or undecodable input, or
/// when the decoded sample payload exceeds the configured budget.
#[cfg(feature = "audio-decode-vorbis")]
pub fn decode_ogg_vorbis_bytes_with_limit(
  bytes: &[u8],
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  return decode_ogg_vorbis_source(source_from_bytes(bytes)?, maximum_bytes);
}

/// Decode a Ogg Vorbis file directly within a decoded sample budget.
///
/// # Arguments
/// - `path`: Path to a complete encoded Ogg Vorbis file.
/// - `maximum_bytes`: Maximum decoded interleaved sample bytes.
///
/// # Returns
/// Fully decoded audio from the file.
///
/// # Errors
/// Returns an error for I/O failure, unsupported or malformed input,
/// decoding failure, or an exceeded budget.
#[cfg(feature = "audio-decode-vorbis")]
pub fn decode_ogg_vorbis_file_with_limit(
  path: &Path,
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  return decode_ogg_vorbis_source(source_from_file(path)?, maximum_bytes);
}

/// Decode a seekable Ogg Vorbis container.
///
/// # Arguments
/// - `source`: Owned, seekable encoded source.
/// - `maximum_bytes`: Maximum decoded interleaved sample bytes.
///
/// # Returns
/// Fully decoded audio from the selected track.
///
/// # Errors
/// Returns an error for I/O failure, unsupported or malformed input,
/// decoding failure, or an exceeded budget.
#[cfg(feature = "audio-decode-vorbis")]
fn decode_ogg_vorbis_source(
  mut source: Box<dyn MediaSource>,
  maximum_bytes: usize,
) -> Result<DecodedAudio, AudioDecodeError> {
  let completion = ogg_validation::validate_ogg(&mut *source)?;
  let stream = MediaSourceStream::new(source, Default::default());
  let mut format = OggReader::try_new(stream, &FormatOptions::default())
    .map_err(|error| map_read_or_decode_error("OGG Vorbis", error))?;
  let (track_id, codec_params) = match format.default_track() {
    Some(track) => (track.id, track.codec_params.clone()),
    None => {
      return Err(AudioDecodeError::InvalidData {
        details: "no default audio track found".to_string(),
      });
    }
  };

  if track_id != completion.serial {
    return Err(AudioDecodeError::InvalidData {
      details: "Ogg Vorbis selected a different logical stream".to_string(),
    });
  }

  if codec_params.codec != CODEC_TYPE_VORBIS {
    return Err(AudioDecodeError::UnsupportedFormat {
      details: "OGG stream is not Vorbis".to_string(),
    });
  }

  let mut decoder = symphonia::default::get_codecs()
    .make(&codec_params, &DecoderOptions::default())
    .map_err(|error| map_read_or_decode_error("OGG Vorbis", error))?;

  return decode_track_to_interleaved_f32(
    &mut format,
    track_id,
    &mut *decoder,
    "OGG Vorbis",
    DecodeExpectation {
      frames: None,
      packets: Some(completion.audio_packets),
      sample_rate: completion.sample_rate,
      channels: completion.channels,
    },
    Vec::new(),
    maximum_bytes,
  );
}

#[cfg(test)]
mod tests {
  use symphonia::core::audio::{
    AsAudioBufferRef,
    AudioBuffer,
    Channels,
    SignalSpec,
  };

  use super::*;

  /// Decode-time error mapping MUST produce stable vendor-free variants.
  #[test]
  fn decode_error_mapping_produces_vendor_free_errors() {
    let unsupported =
      map_read_or_decode_error("OGG Vorbis", Error::Unsupported("codec"));
    assert!(matches!(
      unsupported,
      AudioDecodeError::UnsupportedFormat { .. }
    ));

    let decode_error =
      map_read_or_decode_error("OGG Vorbis", Error::DecodeError("bad"));
    assert!(matches!(decode_error, AudioDecodeError::InvalidData { .. }));

    let io_error = map_read_or_decode_error(
      "OGG Vorbis",
      Error::IoError(io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
    );
    assert!(matches!(io_error, AudioDecodeError::InvalidData { .. }));

    let other = map_read_or_decode_error("OGG Vorbis", Error::LimitError("x"));
    assert!(matches!(other, AudioDecodeError::DecodeFailed { .. }));
    return;
  }

  /// A non-EOF source error must remain distinguishable from invalid audio.
  #[test]
  fn source_io_failure_retains_error_kind() {
    let error = map_read_or_decode_error(
      "WAV",
      Error::IoError(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "read denied",
      )),
    );
    assert!(
      matches!(error, AudioDecodeError::Io { details } if details.contains("read denied"))
    );
    return;
  }

  /// Metadata lookup failures must not be mistaken for unsupported files.
  #[test]
  fn file_metadata_errors_preserve_io_context() {
    let failure =
      io::Error::new(io::ErrorKind::PermissionDenied, "metadata denied");
    assert!(matches!(
      validate_file_metadata(Err(failure)),
      Err(AudioDecodeError::Io { details }) if details.contains("metadata denied")
    ));
    assert!(matches!(
      validate_file_metadata(std::fs::metadata(env!("CARGO_MANIFEST_DIR"))),
      Err(AudioDecodeError::UnsupportedFormat { .. })
    ));
    return;
  }

  /// Seekable WAV source that simulates a read error in a selected byte range.
  #[cfg(feature = "audio-decode-wav")]
  struct InterruptedWavSource {
    /// Complete source backing the simulated file.
    cursor: Cursor<Vec<u8>>,
    /// Byte range where reads fail but seeks can skip the data.
    failure_range: std::ops::Range<u64>,
  }

  #[cfg(feature = "audio-decode-wav")]
  impl io::Read for InterruptedWavSource {
    /// Read source bytes up to the injected failure offset.
    ///
    /// # Arguments
    /// - `buffer`: Destination for bytes read.
    ///
    /// # Returns
    /// Number of bytes read before the injected failure.
    ///
    /// # Errors
    /// Returns an I/O error when reading reaches the failure offset.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
      let position = self.cursor.position();
      if self.failure_range.contains(&position) {
        return Err(io::Error::other("injected audio read failure"));
      }
      if position >= self.failure_range.end {
        return self.cursor.read(buffer);
      }

      let available = buffer
        .len()
        .min((self.failure_range.start - position) as usize);
      return self.cursor.read(&mut buffer[..available]);
    }
  }

  #[cfg(feature = "audio-decode-wav")]
  impl io::Seek for InterruptedWavSource {
    /// Seek to the requested position of the backing input.
    ///
    /// # Arguments
    /// - `position`: Requested source position.
    ///
    /// # Returns
    /// New absolute byte offset.
    ///
    /// # Errors
    /// Returns an I/O error for an invalid seek position.
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
      return self.cursor.seek(position);
    }
  }

  #[cfg(feature = "audio-decode-wav")]
  impl MediaSource for InterruptedWavSource {
    /// Indicate that the simulated file is seekable.
    ///
    /// # Returns
    /// Always `true`.
    fn is_seekable(&self) -> bool {
      return true;
    }

    /// Report the complete backing source length.
    ///
    /// # Returns
    /// Total encoded bytes, even when a later read would fail.
    fn byte_len(&self) -> Option<u64> {
      return Some(self.cursor.get_ref().len() as u64);
    }
  }

  /// A real source failure after WAV preflight must return a typed I/O error.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_source_read_failure_during_decode_is_io_error() {
    let source = InterruptedWavSource {
      cursor: Cursor::new(TONE_S16_MONO_44100_WAV.to_vec()),
      failure_range: 4096..u64::MAX,
    };
    let result = decode_wav_source(Box::new(source), DEFAULT_MAX_DECODED_BYTES);
    assert!(
      matches!(result, Err(AudioDecodeError::Io { details }) if details.contains("injected audio read failure"))
    );
    return;
  }

  /// Preflight must reject oversized WAVs before reading an INFO value.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_limit_precedes_metadata_reads() {
    let mut bytes = TONE_S16_MONO_44100_WAV[..36].to_vec();
    bytes.extend_from_slice(b"LIST\x10\0\0\0INFOINAM\x04\0\0\0");
    let start = bytes.len() as u64;
    bytes.extend_from_slice(b"abc\0");
    bytes.extend_from_slice(&TONE_S16_MONO_44100_WAV[36..]);
    let riff_size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());

    let source = || InterruptedWavSource {
      cursor: Cursor::new(bytes.clone()),
      failure_range: start..start + 4,
    };
    assert!(matches!(
      decode_wav_source(Box::new(source()), 1),
      Err(AudioDecodeError::DecodeLimitExceeded {
        maximum_bytes: 1,
        attempted_bytes: 17_640,
      })
    ));
    assert!(matches!(
      decode_wav_source(Box::new(source()), DEFAULT_MAX_DECODED_BYTES),
      Err(AudioDecodeError::Io { .. })
    ));
    return;
  }

  /// Overflowing metadata must fail before reserving output memory.
  #[test]
  fn reserve_samples_rejects_overflow() {
    let mut samples = Vec::new();
    let result =
      reserve_additional_frames(&mut samples, "WAV", u64::MAX, 2, usize::MAX);
    assert!(matches!(
      result,
      Err(AudioDecodeError::DecodeLimitExceeded {
        attempted_bytes: u64::MAX,
        ..
      })
    ));
    assert_eq!(samples.capacity(), 0);
    return;
  }

  /// Reservations must accept exact bounds and reject the next sample.
  #[test]
  fn reserve_samples_enforces_budget_incrementally() {
    let mut samples = Vec::new();
    reserve_additional_frames(&mut samples, "WAV", 4, 2, 32)
      .expect("exact limit");
    samples.extend_from_slice(&[0.0; 8]);

    let result = reserve_additional_frames(&mut samples, "WAV", 1, 1, 32);
    assert!(matches!(
      result,
      Err(AudioDecodeError::DecodeLimitExceeded {
        maximum_bytes: 32,
        attempted_bytes: 36
      })
    ));
    assert_eq!(samples.len(), 8);
    return;
  }

  /// WAV decoded sample format names MUST be stable.
  #[test]
  fn wav_decoded_sample_format_name_is_stable() {
    let spec = SignalSpec::new(44_100, Channels::FRONT_LEFT);
    let buffer_u8 = AudioBuffer::<u8>::new(1, spec);
    let buffer = buffer_u8.as_audio_buffer_ref();
    assert_eq!(wav_decoded_sample_format_name(&buffer), "U8");

    let buffer_i16 = AudioBuffer::<i16>::new(1, spec);
    let buffer = buffer_i16.as_audio_buffer_ref();
    assert_eq!(wav_decoded_sample_format_name(&buffer), "S16");

    let buffer_f32 = AudioBuffer::<f32>::new(1, spec);
    let buffer = buffer_f32.as_audio_buffer_ref();
    assert_eq!(wav_decoded_sample_format_name(&buffer), "F32");
    return;
  }

  /// WAV decoded sample format validation MUST reject unsupported formats.
  #[test]
  fn wav_decoded_sample_format_validation_rejects_unsupported_formats() {
    let spec = SignalSpec::new(44_100, Channels::FRONT_LEFT);
    let unsupported_u8 = AudioBuffer::<u8>::new(1, spec);
    let unsupported = unsupported_u8.as_audio_buffer_ref();
    let result = validate_wav_decoded_sample_format(&unsupported);
    assert!(matches!(
      result,
      Err(AudioDecodeError::UnsupportedFormat { .. })
    ));

    let supported_i16 = AudioBuffer::<i16>::new(1, spec);
    let supported = supported_i16.as_audio_buffer_ref();
    validate_wav_decoded_sample_format(&supported)
      .expect("format should be supported");
    return;
  }

  /// Fixture: 44100 Hz, mono, 16-bit integer PCM.
  #[cfg(feature = "audio-decode-wav")]
  const TONE_S16_MONO_44100_WAV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/audio/tone_s16_mono_44100.wav"
  ));

  /// Fixture: 44100 Hz, stereo, 16-bit integer PCM.
  #[cfg(feature = "audio-decode-wav")]
  const TONE_S16_STEREO_44100_WAV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/audio/tone_s16_stereo_44100.wav"
  ));

  /// Fixture: 44100 Hz, mono, 24-bit integer PCM.
  #[cfg(feature = "audio-decode-wav")]
  const TONE_S24_MONO_44100_WAV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/audio/tone_s24_mono_44100.wav"
  ));

  /// Fixture: 44100 Hz, stereo, 32-bit float PCM.
  #[cfg(feature = "audio-decode-wav")]
  const TONE_F32_STEREO_44100_WAV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/audio/tone_f32_stereo_44100.wav"
  ));

  /// Fixture: 48000 Hz, stereo, OGG Vorbis.
  #[cfg(feature = "audio-decode-vorbis")]
  const SLASH_VORBIS_STEREO_48000_OGG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/audio/slash_vorbis_stereo_48000.ogg"
  ));

  /// Decoding invalid WAV bytes MUST return a structured error.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_decode_rejects_invalid_bytes() {
    let result = decode_wav_bytes(&[0u8, 1u8, 2u8, 3u8]);
    assert!(matches!(
      result,
      Err(AudioDecodeError::UnsupportedFormat { .. })
        | Err(AudioDecodeError::InvalidData { .. })
        | Err(AudioDecodeError::DecodeFailed { .. })
    ));
    return;
  }

  /// WAV decode MUST preserve sample rate and channel metadata from the input.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_decode_s16_mono_fixture_decodes() {
    let decoded =
      decode_wav_bytes(TONE_S16_MONO_44100_WAV).expect("decode failed");
    assert_eq!(decoded.sample_rate, 44100);
    assert_eq!(decoded.channels, 1);
    assert_eq!(decoded.samples.len(), 4410);
    return;
  }

  /// WAV decode MUST support stereo 16-bit integer PCM.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_decode_s16_stereo_fixture_decodes() {
    let decoded =
      decode_wav_bytes(TONE_S16_STEREO_44100_WAV).expect("decode failed");
    assert_eq!(decoded.sample_rate, 44100);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.samples.len(), 4410 * 2);
    return;
  }

  /// WAV decode MUST support mono 24-bit integer PCM.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_decode_s24_mono_fixture_decodes() {
    let decoded =
      decode_wav_bytes(TONE_S24_MONO_44100_WAV).expect("decode failed");
    assert_eq!(decoded.sample_rate, 44100);
    assert_eq!(decoded.channels, 1);
    assert_eq!(decoded.samples.len(), 4410);
    return;
  }

  /// WAV decode MUST support stereo 32-bit float PCM.
  #[cfg(feature = "audio-decode-wav")]
  #[test]
  fn wav_decode_f32_stereo_fixture_decodes() {
    let decoded =
      decode_wav_bytes(TONE_F32_STEREO_44100_WAV).expect("decode failed");
    assert_eq!(decoded.sample_rate, 44100);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.samples.len(), 4410 * 2);
    return;
  }

  /// Decoding invalid OGG bytes MUST return a structured error.
  #[cfg(feature = "audio-decode-vorbis")]
  #[test]
  fn ogg_vorbis_decode_rejects_invalid_bytes() {
    let result = decode_ogg_vorbis_bytes(&[0u8, 1u8, 2u8, 3u8]);
    assert!(matches!(
      result,
      Err(AudioDecodeError::UnsupportedFormat { .. })
        | Err(AudioDecodeError::InvalidData { .. })
        | Err(AudioDecodeError::DecodeFailed { .. })
    ));
    return;
  }

  /// Incremental decoding must keep spare storage within 25% of the payload.
  #[cfg(feature = "audio-decode-vorbis")]
  #[test]
  fn vorbis_limits_retained_sample_capacity() {
    let decoded = decode_ogg_vorbis_bytes(SLASH_VORBIS_STEREO_48000_OGG)
      .expect("decode failed");
    let samples = &decoded.samples;
    assert_eq!(samples.len(), 53_824 * 2);
    assert!(samples.capacity() - samples.len() <= samples.len() / 4);
    return;
  }

  /// A packet that exceeds the budget only establishes a minimum size.
  #[cfg(feature = "audio-decode-vorbis")]
  #[test]
  fn vorbis_limit_diagnostic_reports_a_lower_bound() {
    let error =
      decode_ogg_vorbis_bytes_with_limit(SLASH_VORBIS_STEREO_48000_OGG, 1)
        .unwrap_err();
    assert!(error.to_string().contains("at least 4608 bytes"));
    return;
  }

  /// OGG Vorbis decode MUST preserve sample rate and channel metadata.
  #[cfg(feature = "audio-decode-vorbis")]
  #[test]
  fn ogg_vorbis_decode_fixture_decodes() {
    let decoded = decode_ogg_vorbis_bytes(SLASH_VORBIS_STEREO_48000_OGG)
      .expect("decode failed");
    assert_eq!(decoded.sample_rate, 48000);
    assert_eq!(decoded.channels, 2);
    assert!(!decoded.samples.is_empty());
    return;
  }
}
