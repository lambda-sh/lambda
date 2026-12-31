#![allow(clippy::needless_return)]

use std::fmt;

/// Actionable errors produced by the `lambda-rs` audio facade.
///
/// This error type MUST remain backend-agnostic and MUST NOT expose platform or
/// vendor types.
#[derive(Clone, Debug)]
pub enum AudioError {
  /// The requested sample rate was invalid.
  InvalidSampleRate {
    /// Invalid requested sample rate in Hz.
    requested: u32,
  },
  /// The requested channel count was invalid.
  InvalidChannels {
    /// Invalid requested number of channels.
    requested: u16,
  },
  /// An error occurred while reading audio bytes from disk.
  Io {
    /// File path for a file-backed operation, when available.
    path: Option<std::path::PathBuf>,
    /// Message describing the failed I/O operation.
    details: String,
  },
  /// The input format or codec is unsupported by the configured features.
  UnsupportedFormat {
    /// Description of the unsupported container or codec property.
    details: String,
  },
  /// The input bytes were invalid or corrupted.
  InvalidData {
    /// Description of the malformed or incomplete data.
    details: String,
  },
  /// An unrecoverable decoding failure occurred.
  DecodeFailed {
    /// Context for the decoding or allocation failure.
    details: String,
  },
  /// The decoded sample payload exceeds the configured limit.
  DecodeLimitExceeded {
    /// Maximum accepted decoded bytes per buffer.
    maximum_bytes: usize,
    /// Attempted decoded payload in bytes, saturated at `u64::MAX` on overflow.
    /// For incremental decoding this is a lower bound on the full size.
    attempted_bytes: u64,
  },
  /// No default audio output device is available.
  NoDefaultDevice,
  /// No supported output configuration satisfied the request.
  UnsupportedConfig {
    /// Requested sample rate in Hz, if specified.
    requested_sample_rate: Option<u32>,
    /// Requested channel count, if specified.
    requested_channels: Option<u16>,
  },
  /// The selected output sample format is unsupported by this abstraction.
  UnsupportedSampleFormat {
    /// Description of the unsupported output sample representation.
    details: String,
  },
  /// A platform or backend specific error occurred.
  Platform {
    /// Backend-agnostic description of the platform failure.
    details: String,
  },
}

impl fmt::Display for AudioError {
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
      Self::InvalidSampleRate { requested } => {
        return write!(formatter, "invalid sample rate: {requested}");
      }
      Self::InvalidChannels { requested } => {
        return write!(formatter, "invalid channel count: {requested}");
      }
      Self::Io { path, details } => {
        if let Some(path) = path {
          return write!(
            formatter,
            "I/O error reading {}: {details}",
            path.display()
          );
        }
        return write!(formatter, "I/O error reading audio: {details}");
      }
      Self::UnsupportedFormat { details } => {
        return write!(formatter, "unsupported audio format: {details}");
      }
      Self::InvalidData { details } => {
        return write!(formatter, "invalid audio data: {details}");
      }
      Self::DecodeFailed { details } => {
        return write!(formatter, "audio decode failed: {details}");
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
      Self::NoDefaultDevice => {
        return write!(
          formatter,
          "no default audio output device is available"
        );
      }
      Self::UnsupportedConfig {
        requested_sample_rate,
        requested_channels,
      } => {
        return write!(
          formatter,
          "unsupported audio output configuration (sample_rate={requested_sample_rate:?}, channels={requested_channels:?})"
        );
      }
      Self::UnsupportedSampleFormat { details } => {
        return write!(
          formatter,
          "unsupported audio output sample format: {details}"
        );
      }
      Self::Platform { details } => {
        return write!(formatter, "platform audio error: {details}");
      }
    }
  }
}

impl std::error::Error for AudioError {}

#[cfg(test)]
mod tests {
  use super::*;

  /// Display formatting MUST remain actionable and stable across variants.
  #[test]
  fn display_formats_all_variants() {
    let cases = [
      AudioError::InvalidSampleRate { requested: 0 }.to_string(),
      AudioError::InvalidChannels { requested: 0 }.to_string(),
      AudioError::Io {
        path: None,
        details: "missing".to_string(),
      }
      .to_string(),
      AudioError::Io {
        path: Some(std::path::PathBuf::from("sounds/test.wav")),
        details: "missing".to_string(),
      }
      .to_string(),
      AudioError::UnsupportedFormat {
        details: "wav".to_string(),
      }
      .to_string(),
      AudioError::InvalidData {
        details: "corrupt".to_string(),
      }
      .to_string(),
      AudioError::DecodeFailed {
        details: "boom".to_string(),
      }
      .to_string(),
      AudioError::DecodeLimitExceeded {
        maximum_bytes: 32,
        attempted_bytes: 36,
      }
      .to_string(),
      AudioError::NoDefaultDevice.to_string(),
      AudioError::UnsupportedConfig {
        requested_sample_rate: Some(44_100),
        requested_channels: Some(2),
      }
      .to_string(),
      AudioError::UnsupportedSampleFormat {
        details: "i8".to_string(),
      }
      .to_string(),
      AudioError::Platform {
        details: "backend".to_string(),
      }
      .to_string(),
    ];

    assert!(cases.iter().all(|value| !value.trim().is_empty()));
    return;
  }
}
