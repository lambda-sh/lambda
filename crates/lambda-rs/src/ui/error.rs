//! Failures reported by the user interface.

use std::fmt;

/// A rejected UI operation with the input that caused the failure.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum UiError {
  /// Allocating another identity would reuse a previously issued one.
  IdentityExhausted,
  /// The current widget's draw group could not be recorded.
  InvalidDraw {
    /// One-based callback number in the recorder, including failed attempts.
    group: u64,
    /// The violated recording rule.
    reason: &'static str,
  },
  /// A coordinate, dimension or computed edge cannot form valid geometry.
  InvalidGeometry {
    /// Coordinate, extent or edge being checked.
    field: &'static str,
    /// Offending value in logical pixels, before narrowing if applicable.
    value: f64,
  },
  /// A layout setting is negative or nonfinite.
  InvalidLayout {
    /// Name of the offending setting.
    field: &'static str,
    /// Rejected distance in logical pixels.
    value: f32,
  },
}

impl fmt::Display for UiError {
  /// Describes the invalid input and how to correct it.
  ///
  /// # Arguments
  /// - `formatter` - Destination for the diagnostic.
  ///
  /// # Returns
  /// Success after writing the diagnostic.
  ///
  /// # Errors
  /// Propagates a write failure from `formatter`.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::IdentityExhausted => {
        formatter.write_str("UI identity space exhausted")
      }
      Self::InvalidDraw { group, reason } => {
        write!(formatter, "cannot record UI draw group {group}: {reason}")
      }
      Self::InvalidGeometry { field, value } => write!(
        formatter,
        "invalid {field} ({value} px), use finite f32 coordinates and \
         nonnegative finite dimensions"
      ),
      Self::InvalidLayout { field, value } => write!(
        formatter,
        "{field} ({value} px) must be finite and nonnegative"
      ),
    };
  }
}

impl std::error::Error for UiError {}
