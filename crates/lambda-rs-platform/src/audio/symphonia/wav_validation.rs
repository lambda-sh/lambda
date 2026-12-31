//! Structural validation of the supported RIFF/WAVE encodings.

use std::io::SeekFrom;

use symphonia::core::io::MediaSource;

use super::{
  map_source_error,
  AudioDecodeError,
};

/// Authoritative WAV metadata taken from the validated `fmt ` and `data` chunks.
pub(super) struct WavCompletion {
  /// Exact number of complete PCM frames declared by the data chunk.
  pub(super) frames: u64,
  /// Frame rate in Hz.
  pub(super) sample_rate: u32,
  /// Channels per interleaved frame.
  pub(super) channels: u16,
}

/// Supported sample layout described by the format chunk.
struct WavFormat {
  /// Bytes per interleaved encoded PCM frame.
  frame_bytes: u16,
  /// Frame rate in Hz.
  sample_rate: u32,
  /// Number of interleaved channels per frame.
  channels: u16,
}

/// PCM subformat identifier in an extensible WAVE header.
const PCM_GUID: [u8; 16] =
  [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
/// IEEE floating-point subformat identifier in an extensible WAVE header.
const FLOAT_GUID: [u8; 16] =
  [3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
/// Ambisonic PCM extensible subformat accepted by the backend.
const AMBISONIC_PCM_GUID: [u8; 16] =
  [1, 0, 0, 0, 33, 7, 211, 17, 134, 68, 200, 193, 202, 0, 0, 0];
/// Ambisonic float extensible subformat accepted by the backend.
const AMBISONIC_FLOAT_GUID: [u8; 16] =
  [3, 0, 0, 0, 33, 7, 211, 17, 134, 68, 200, 193, 202, 0, 0, 0];

/// Describe a malformed WAV container.
///
/// # Arguments
/// - `details`: Specific failed structural check.
///
/// # Returns
/// An invalid-data error with WAV context.
fn invalid(details: &str) -> AudioDecodeError {
  return AudioDecodeError::InvalidData {
    details: format!("WAV: {details}"),
  };
}

/// Describe an unsupported audio encoding or container.
///
/// # Arguments
/// - `details`: Specific unsupported WAV property.
///
/// # Returns
/// An unsupported-format error with WAV context.
fn unsupported(details: &str) -> AudioDecodeError {
  return AudioDecodeError::UnsupportedFormat {
    details: format!("WAV: {details}"),
  };
}

/// Validate the bounded format header before constructing the backend decoder.
///
/// # Arguments
/// - `source`: Seekable input positioned at the format chunk payload.
/// - `length`: Declared format chunk payload size in bytes.
///
/// # Returns
/// Validated metadata describing a supported PCM or IEEE float layout.
///
/// # Errors
/// Returns an I/O error, invalid data for malformed metadata, or unsupported
/// format for an audio representation outside the supported encodings.
fn read_format(
  source: &mut dyn MediaSource,
  length: u64,
) -> Result<WavFormat, AudioDecodeError> {
  if length < 16 {
    return Err(invalid("format chunk is shorter than 16 bytes"));
  }

  let mut header = [0; 40];
  let header_bytes = length.min(header.len() as u64) as usize;
  source
    .read_exact(&mut header[..header_bytes])
    .map_err(|error| map_source_error("WAV format", error))?;

  let encoding = u16::from_le_bytes([header[0], header[1]]);
  let channels = u16::from_le_bytes([header[2], header[3]]);
  let sample_rate =
    u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
  let byte_rate =
    u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
  let frame_bytes = u16::from_le_bytes([header[12], header[13]]);
  let coded_bits = u16::from_le_bytes([header[14], header[15]]);

  if channels == 0 || sample_rate == 0 {
    return Err(invalid("channel count and sample rate must be positive"));
  }
  if channels > 2 {
    return Err(unsupported("only mono and stereo are supported"));
  }

  let floating_point = match encoding {
    1 | 3 => {
      if !matches!(length, 16 | 18 | 40) {
        return Err(invalid("invalid PCM or float format chunk size"));
      }
      encoding == 3
    }
    0xfffe => {
      if length != 40 || u16::from_le_bytes([header[16], header[17]]) != 22 {
        return Err(invalid("invalid extensible format header"));
      }
      let valid_bits = u16::from_le_bytes([header[18], header[19]]);
      if valid_bits == 0 || valid_bits > coded_bits {
        return Err(invalid("invalid extensible sample width"));
      }
      let channel_mask =
        u32::from_le_bytes([header[20], header[21], header[22], header[23]]);
      if channel_mask != 0 && channel_mask.count_ones() != u32::from(channels) {
        return Err(invalid(
          "extensible channel mask does not match channel count",
        ));
      }

      let guid = &header[24..40];
      if guid == PCM_GUID || guid == AMBISONIC_PCM_GUID {
        false
      } else if guid == FLOAT_GUID || guid == AMBISONIC_FLOAT_GUID {
        if valid_bits != coded_bits {
          return Err(invalid("float sample width must equal its coded width"));
        }
        true
      } else {
        return Err(unsupported("unsupported extensible subformat"));
      }
    }
    _ => return Err(unsupported("unsupported encoded sample format")),
  };

  if (floating_point && coded_bits != 32)
    || (!floating_point && !matches!(coded_bits, 16 | 24))
  {
    return Err(unsupported(
      "only 16-bit PCM, 24-bit PCM and 32-bit float are supported",
    ));
  }

  let expected_frame_bytes = channels * (coded_bits / 8);
  if frame_bytes != expected_frame_bytes
    || u64::from(byte_rate) != u64::from(sample_rate) * u64::from(frame_bytes)
  {
    return Err(invalid("inconsistent frame alignment or encoded byte rate"));
  }

  return Ok(WavFormat {
    frame_bytes,
    sample_rate,
    channels,
  });
}

/// Validate a bounded INFO list's RIFF sub-chunk extents.
///
/// # Arguments
/// - `source`: Source positioned at the list payload.
/// - `payload_position`: Absolute beginning of the list payload in bytes.
/// - `length`: Declared payload length of the list in bytes.
///
/// # Returns
/// `Ok(())` when the list structure fits its declared extent.
///
/// # Errors
/// Returns invalid data for incomplete or overflowing list chunks and an
/// I/O error when the source cannot be read or sought.
fn validate_list(
  source: &mut dyn MediaSource,
  payload_position: u64,
  length: u64,
) -> Result<(), AudioDecodeError> {
  if length < 4 {
    return Err(invalid("LIST chunk is missing its type identifier"));
  }

  let mut kind = [0; 4];
  source
    .read_exact(&mut kind)
    .map_err(|error| map_source_error("WAV LIST", error))?;
  if &kind != b"INFO" {
    return Ok(());
  }

  let mut position = payload_position + 4;
  let end = payload_position + length;
  while position < end {
    if end - position < 8 {
      return Err(invalid("incomplete INFO sub-chunk header"));
    }
    let mut header = [0; 8];
    source
      .read_exact(&mut header)
      .map_err(|error| map_source_error("WAV INFO", error))?;
    let size = u64::from(u32::from_le_bytes([
      header[4], header[5], header[6], header[7],
    ]));
    position += 8 + size + (size % 2);
    if position > end {
      return Err(invalid("INFO sub-chunk exceeds the LIST extent"));
    }
    source
      .seek(SeekFrom::Start(position))
      .map_err(|error| map_source_error("WAV INFO", error))?;
  }

  return Ok(());
}

/// Verify RIFF chunk boundaries and derive the authoritative audio frame count.
///
/// A preflight only reads chunk headers and supported metadata. Audio data is
/// skipped after checking its physical extent and frame alignment.
///
/// # Arguments
/// - `source`: Unchanged seekable source containing the complete WAV file.
///
/// # Returns
/// The expected sample layout and frame count, with the source rewound.
///
/// # Errors
/// Returns invalid data for a malformed or incomplete RIFF container,
/// unsupported format for an unsupported WAV encoding, or an I/O error for a
/// source failure.
pub(super) fn validate_wav(
  source: &mut dyn MediaSource,
) -> Result<WavCompletion, AudioDecodeError> {
  let file_bytes = source
    .seek(SeekFrom::End(0))
    .map_err(|error| map_source_error("WAV", error))?;
  source
    .seek(SeekFrom::Start(0))
    .map_err(|error| map_source_error("WAV", error))?;

  let mut header = [0; 12];
  source
    .read_exact(&mut header)
    .map_err(|error| map_source_error("WAV", error))?;
  if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
    return Err(unsupported("expected RIFF/WAVE container"));
  }

  let riff_length =
    u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
  if riff_length == u32::MAX || u64::from(riff_length) + 8 != file_bytes {
    return Err(invalid("RIFF size does not match the complete source"));
  }

  let mut format = None;
  let mut completion = None;
  let mut position = 12;
  while position < file_bytes {
    if file_bytes - position < 8 {
      return Err(invalid("incomplete chunk header"));
    }
    let mut chunk_header = [0; 8];
    source
      .read_exact(&mut chunk_header)
      .map_err(|error| map_source_error("WAV chunk", error))?;
    let length = u64::from(u32::from_le_bytes([
      chunk_header[4],
      chunk_header[5],
      chunk_header[6],
      chunk_header[7],
    ]));
    let payload_position = position + 8;
    let next_position = payload_position + length + (length % 2);
    if length == u64::from(u32::MAX) || next_position > file_bytes {
      return Err(invalid("chunk payload or padding exceeds the RIFF extent"));
    }

    match &chunk_header[..4] {
      b"fmt " => {
        if format.is_some() {
          return Err(invalid("duplicate format chunk"));
        }
        format = Some(read_format(source, length)?);
      }
      b"data" => {
        if completion.is_some() {
          return Err(invalid("duplicate audio data chunk"));
        }
        let Some(format) = &format else {
          return Err(invalid("audio data precedes the format chunk"));
        };
        let frame_bytes = u64::from(format.frame_bytes);
        if length == 0 || !length.is_multiple_of(frame_bytes) {
          return Err(invalid(
            "audio data must contain complete nonempty frames",
          ));
        }
        completion = Some(WavCompletion {
          frames: length / frame_bytes,
          sample_rate: format.sample_rate,
          channels: format.channels,
        });
      }
      b"fact" if length < 4 => return Err(invalid("incomplete fact chunk")),
      b"LIST" => validate_list(source, payload_position, length)?,
      _ => (),
    }

    position = next_position;
    source
      .seek(SeekFrom::Start(position))
      .map_err(|error| map_source_error("WAV", error))?;
  }
  source
    .seek(SeekFrom::Start(0))
    .map_err(|error| map_source_error("WAV", error))?;

  return completion.ok_or_else(|| invalid("missing audio data chunk"));
}
