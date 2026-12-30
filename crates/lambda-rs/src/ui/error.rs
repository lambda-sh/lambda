//! Failures reported by the user interface.

use std::fmt;

use super::WidgetId;

/// A rejected UI operation with the input that caused the failure.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum UiError {
  /// Allocating another identity would reuse a previously issued one.
  IdentityExhausted,
  /// A widget lookup failed before a caller's edit could run.
  InvalidHandle {
    /// Context operation that requested the lookup.
    operation: &'static str,
    /// Handle identity supplied by the caller.
    identity: WidgetId,
    /// Whether the owner, live allocation or widget type was wrong.
    reason: &'static str,
  },
  /// The requested operation would violate a tree invariant.
  InvalidTree {
    /// Rejected tree operation.
    operation: &'static str,
    /// Widget involved in the invalid attachment or removal.
    identity: WidgetId,
    /// Zero-based child position, if the operation specifies one.
    index: Option<usize>,
    /// Rule the caller must satisfy before retrying.
    reason: &'static str,
  },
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
  /// A layout setting is nonfinite or outside its permitted range.
  InvalidLayout {
    /// Operation that checked the setting.
    operation: &'static str,
    /// Parent for an attachment, edited widget for an update, or `None`
    /// when validation precedes allocation.
    identity: Option<WidgetId>,
    /// Zero-based sibling position for an attachment, otherwise `None`.
    index: Option<usize>,
    /// Name of the offending setting.
    field: &'static str,
    /// Rejected distance, fraction or weight.
    value: f32,
  },
}

impl UiError {
  /// Reports an invalid setting before a widget identity is available.
  ///
  /// # Arguments
  /// - `field` - Name of the rejected setting.
  /// - `value` - Rejected distance, fraction or weight.
  ///
  /// # Returns
  /// An unassociated [`UiError::InvalidLayout`] for standalone validation.
  pub fn invalid_layout(field: &'static str, value: f32) -> Self {
    return Self::InvalidLayout {
      operation: "validate",
      identity: None,
      index: None,
      field,
      value,
    };
  }

  /// Adds the location known to the caller of a layout validator.
  ///
  /// # Arguments
  /// - `operation` - Construction or edit operation.
  /// - `identity` - Edited widget or parent, absent before allocation.
  /// - `index` - Zero-based child position, absent outside attachment.
  ///
  /// # Returns
  /// The annotated layout failure or the original non-layout error.
  pub(super) fn at_layout_operation(
    self,
    operation: &'static str,
    identity: Option<WidgetId>,
    index: Option<usize>,
  ) -> Self {
    if let Self::InvalidLayout { field, value, .. } = self {
      return Self::InvalidLayout {
        operation,
        identity,
        index,
        field,
        value,
      };
    }
    return self;
  }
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
      Self::InvalidHandle {
        operation,
        identity,
        reason,
      } => {
        write!(formatter, "cannot {operation} {identity:?}: {reason}")
      }
      Self::InvalidTree {
        operation,
        identity,
        index,
        reason,
      } => {
        write!(formatter, "cannot {operation} {identity:?}")?;
        if let Some(index) = index {
          write!(formatter, " at child index {index}")?;
        }
        write!(formatter, ": {reason}")
      }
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
      Self::InvalidLayout {
        operation,
        identity,
        index,
        field,
        value,
      } => {
        write!(formatter, "cannot {operation}")?;
        if let Some(identity) = identity {
          write!(formatter, " {identity:?}")?;
        }
        if let Some(index) = index {
          write!(formatter, " at child index {index}")?;
        }
        match *field {
          "percentage" => {
            write!(formatter, ": percentage ({value}) must be between 0 and 1")
          }
          "grow weight" => write!(
            formatter,
            ": grow weight ({value}) must be finite and positive"
          ),
          _ => write!(
            formatter,
            ": {field} ({value} px) must be finite and nonnegative"
          ),
        }
      }
    };
  }
}

impl std::error::Error for UiError {}
