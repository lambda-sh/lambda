//! Recoverable text errors with source context and no font payloads.

use std::{
  error::Error,
  fmt,
  io,
  ops::Range,
  path::PathBuf,
};

/// Origin of a font that could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontSource {
  /// An application-provided byte slice. The error retains no bytes.
  Bytes,
  /// The owned path passed to the file loader.
  File(PathBuf),
}

/// A failure while loading fonts or preparing text.
#[derive(Debug)]
#[non_exhaustive]
pub enum TextError {
  /// The operating system could not read the requested file.
  FontIo {
    /// Owned copy of the path as supplied by the caller.
    path: PathBuf,
    /// Original failure, including the operating system error code if present.
    cause: io::Error,
  },
  /// The input cannot be used as a single outline font.
  InvalidFont {
    /// Kind of input and the path when loading from disk.
    source: FontSource,
    /// Explanation of the failed validation without raw font data.
    reason: String,
  },
  /// A style or layout setting falls outside its supported range.
  InvalidStyle {
    /// Name of the offending field.
    field: &'static str,
    /// Invalid value formatted independently of the text content.
    value: String,
    /// Zero-based supplying span, or `None` for a builder setting.
    span: Option<usize>,
    /// Requirement violated by the supplied value.
    reason: String,
  },
  /// A tag violates the grammar or nesting limit of the markup parser.
  #[cfg(feature = "text-markup")]
  InvalidMarkup {
    /// Byte of the offending opening bracket in the original markup.
    byte: usize,
    /// Description of the malformed or unmatched tag without source text.
    reason: String,
  },
  /// Layout cannot produce a complete, representable result.
  LayoutFailed {
    /// Affected byte range in the visible text.
    bytes: Range<usize>,
    /// Cause of the failure without the user-provided content.
    reason: String,
  },
  /// A supplied byte offset splits an extended grapheme or a CRLF pair.
  InvalidBoundary {
    /// Offending visible UTF-8 offset.
    byte: usize,
  },
  /// The supplied range is reversed or extends past the visible text.
  InvalidRange {
    /// Invalid half-open range, or an empty range for a single offset.
    bytes: Range<usize>,
    /// Available visible UTF-8 byte length.
    length: usize,
  },
  /// A geometry query or transform has an invalid numeric value.
  InvalidGeometry {
    /// Name of the input or output field.
    field: &'static str,
    /// Failed numeric constraint.
    reason: String,
  },
}

impl fmt::Display for TextError {
  /// Writes the failing operation and its cause.
  ///
  /// # Arguments
  /// - `formatter` - Destination for the human-readable diagnostic.
  ///
  /// # Returns
  /// Success when the diagnostic has been written.
  ///
  /// # Errors
  /// Propagates failures from the formatting destination.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::FontIo { path, cause } => {
        return write!(
          formatter,
          "cannot read font {}: {cause}",
          path.display()
        );
      }
      Self::InvalidFont { source, reason } => match source {
        FontSource::Bytes => {
          return write!(formatter, "invalid font bytes: {reason}");
        }
        FontSource::File(path) => {
          return write!(
            formatter,
            "invalid font {}: {reason}",
            path.display()
          );
        }
      },
      Self::InvalidStyle {
        field,
        value,
        span,
        reason,
      } => {
        if let Some(index) = span {
          write!(formatter, "span {index}: ")?;
        }
        return write!(formatter, "invalid {field} {value}: {reason}");
      }
      #[cfg(feature = "text-markup")]
      Self::InvalidMarkup { byte, reason } => {
        return write!(formatter, "invalid markup at byte {byte}: {reason}");
      }
      Self::LayoutFailed { bytes, reason } => {
        return write!(formatter, "layout failed at bytes {bytes:?}: {reason}");
      }
      Self::InvalidBoundary { byte } => {
        return write!(formatter, "byte {byte} is inside a grapheme");
      }
      Self::InvalidRange { bytes, length } => {
        return write!(
          formatter,
          "expected an ordered range within {length} bytes, got {bytes:?}"
        );
      }
      Self::InvalidGeometry { field, reason } => {
        return write!(formatter, "invalid {field}: {reason}");
      }
    }
  }
}

impl Error for TextError {
  /// Exposes the operating system error for file read failures.
  ///
  /// # Returns
  /// The underlying I/O error, or `None` for a validation failure.
  fn source(&self) -> Option<&(dyn Error + 'static)> {
    match self {
      Self::FontIo { cause, .. } => return Some(cause),
      #[cfg(feature = "text-markup")]
      Self::InvalidMarkup { .. } => return None,
      Self::InvalidFont { .. }
      | Self::InvalidBoundary { .. }
      | Self::InvalidRange { .. }
      | Self::InvalidGeometry { .. }
      | Self::InvalidStyle { .. }
      | Self::LayoutFailed { .. } => return None,
    }
  }
}
