//! Logical positions, sizes and measurement limits.

use super::UiError;

/// A position relative to the top left of the UI, in logical pixels.
///
/// Coordinates may be negative when content extends outside the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
  /// Horizontal coordinate, increasing to the right.
  pub x: f32,
  /// Vertical coordinate, increasing downwards.
  pub y: f32,
}

impl Point {
  /// Creates a finite position.
  ///
  /// # Arguments
  /// - `x` - Horizontal coordinate in logical pixels.
  /// - `y` - Vertical coordinate in logical pixels.
  ///
  /// # Returns
  /// The checked position.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidGeometry`] for a nonfinite coordinate.
  pub fn new(x: f32, y: f32) -> Result<Self, UiError> {
    return Self::try_from([f64::from(x), f64::from(y)]);
  }
}

impl TryFrom<[f64; 2]> for Point {
  type Error = UiError;

  /// Narrows a logical position after a host has applied its scale.
  ///
  /// # Arguments
  /// - `coordinates` - Horizontal and vertical coordinates in logical pixels.
  ///
  /// # Returns
  /// The position rounded to the nearest representable `f32` coordinates.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidGeometry`] for nonfinite or out-of-range input.
  fn try_from(coordinates: [f64; 2]) -> Result<Self, Self::Error> {
    let [x, y] = coordinates;
    for (field, value) in [("x", x), ("y", y)] {
      if !value.is_finite() || value.abs() > f64::from(f32::MAX) {
        return Err(UiError::InvalidGeometry { field, value });
      }
    }
    return Ok(Self {
      x: x as f32,
      y: y as f32,
    });
  }
}

/// A measured or allocated size in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Extent {
  /// Finite, nonnegative horizontal distance.
  pub width: f32,
  /// Finite, nonnegative vertical distance.
  pub height: f32,
}

impl Extent {
  /// Checks the dimensions of a size.
  ///
  /// # Arguments
  /// - `width` - Horizontal distance in logical pixels.
  /// - `height` - Vertical distance in logical pixels.
  ///
  /// # Returns
  /// The size, including zero on either axis.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidGeometry`] for a negative or nonfinite size.
  pub fn new(width: f32, height: f32) -> Result<Self, UiError> {
    for (field, value) in [("width", width), ("height", height)] {
      if !value.is_finite() || value < 0.0 {
        return Err(UiError::InvalidGeometry {
          field,
          value: f64::from(value),
        });
      }
    }
    return Ok(Self { width, height });
  }
}

/// A logical rectangle with inclusive left and top edges.
///
/// The right and bottom edges are exclusive so adjacent controls cannot
/// both claim a hit on their shared edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
  /// Finite horizontal position of the left edge in logical pixels.
  pub x: f32,
  /// Finite vertical position of the top edge in logical pixels.
  pub y: f32,
  /// Finite, nonnegative horizontal size in logical pixels.
  pub width: f32,
  /// Finite, nonnegative vertical size in logical pixels.
  pub height: f32,
}

impl Rect {
  /// Creates a rectangle and checks its computed edges.
  ///
  /// # Arguments
  /// - `x` - Left edge in logical pixels.
  /// - `y` - Top edge in logical pixels.
  /// - `width` - Horizontal size in logical pixels.
  /// - `height` - Vertical size in logical pixels.
  ///
  /// # Returns
  /// The rectangle with its original fractional coordinates.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidGeometry`] for negative sizes, nonfinite
  /// values or overflowing right or bottom edges.
  pub fn new(x: f32, y: f32, width: f32, height: f32) -> Result<Self, UiError> {
    Point::new(x, y)?;
    Extent::new(width, height)?;
    for (field, value) in [("right", x + width), ("bottom", y + height)] {
      if !value.is_finite() {
        return Err(UiError::InvalidGeometry {
          field,
          value: f64::from(value),
        });
      }
    }
    return Ok(Self {
      x,
      y,
      width,
      height,
    });
  }

  /// Checks a point against the half-open bounds.
  ///
  /// # Arguments
  /// - `point` - Position in the same logical space as this rectangle.
  ///
  /// # Returns
  /// True for an interior point or an included edge. Empty rectangles,
  /// invalid geometry and points outside the bounds return false.
  pub fn contains(&self, point: Point) -> bool {
    let right = self.x + self.width;
    let bottom = self.y + self.height;

    return right.is_finite()
      && bottom.is_finite()
      && self.x <= point.x
      && point.x < right
      && self.y <= point.y
      && point.y < bottom;
  }
}

/// Checks a padding, margin or measurement limit.
///
/// # Arguments
/// - `field` - Layout setting to name in a diagnostic.
/// - `value` - Requested distance in logical pixels.
///
/// # Returns
/// Success for a finite, nonnegative distance.
///
/// # Errors
/// Returns [`UiError::InvalidLayout`] for an invalid distance.
pub(super) fn validate_distance(
  field: &'static str,
  value: f32,
) -> Result<(), UiError> {
  if !value.is_finite() || value < 0.0 {
    return Err(UiError::InvalidLayout { field, value });
  }
  return Ok(());
}

/// Independent upper bounds on the size requested during measurement.
///
/// Each axis starts at zero. `None` lets the widget report its intrinsic
/// size along that axis. The default leaves both axes unbounded.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Constraints {
  /// Maximum logical width, or `None` for unrestricted width.
  max_width: Option<f32>,
  /// Maximum logical height, or `None` for unrestricted height.
  max_height: Option<f32>,
}

impl Constraints {
  /// Sets each measurement limit independently.
  ///
  /// # Arguments
  /// - `max_width` - Maximum width in logical pixels, or `None` for no limit.
  /// - `max_height` - Maximum height in logical pixels, or `None` for no limit.
  ///
  /// # Returns
  /// The checked limits, preserving an explicit zero.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidLayout`] for a negative or nonfinite limit.
  pub fn new(
    max_width: Option<f32>,
    max_height: Option<f32>,
  ) -> Result<Self, UiError> {
    if let Some(width) = max_width {
      validate_distance("maximum width", width)?;
    }
    if let Some(height) = max_height {
      validate_distance("maximum height", height)?;
    }
    return Ok(Self {
      max_width,
      max_height,
    });
  }

  /// Reads the horizontal limit.
  ///
  /// # Returns
  /// The maximum width in logical pixels, or `None` for unbounded width.
  pub fn max_width(&self) -> Option<f32> {
    return self.max_width;
  }

  /// Reads the vertical limit.
  ///
  /// # Returns
  /// The maximum height in logical pixels, or `None` for unbounded height.
  pub fn max_height(&self) -> Option<f32> {
    return self.max_height;
  }
}

/// Distances for padding or margins, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
  /// Nonnegative distance at the left edge.
  pub left: f32,
  /// Nonnegative distance at the top edge.
  pub top: f32,
  /// Nonnegative distance at the right edge.
  pub right: f32,
  /// Nonnegative distance at the bottom edge.
  pub bottom: f32,
}

impl Insets {
  /// Creates four independent edge distances.
  ///
  /// # Arguments
  /// - `left` - Left distance in logical pixels.
  /// - `top` - Top distance in logical pixels.
  /// - `right` - Right distance in logical pixels.
  /// - `bottom` - Bottom distance in logical pixels.
  ///
  /// # Returns
  /// The validated edge distances.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidLayout`] for a negative or nonfinite inset.
  pub fn new(
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
  ) -> Result<Self, UiError> {
    validate_distance("left inset", left)?;
    validate_distance("top inset", top)?;
    validate_distance("right inset", right)?;
    validate_distance("bottom inset", bottom)?;
    return Ok(Self {
      left,
      top,
      right,
      bottom,
    });
  }

  /// Uses one distance for every edge.
  ///
  /// # Arguments
  /// - `distance` - Shared distance in logical pixels.
  ///
  /// # Returns
  /// Four equal insets.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidLayout`] for a negative or nonfinite distance.
  pub fn uniform(distance: f32) -> Result<Self, UiError> {
    return Self::new(distance, distance, distance, distance);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Shared edges belong to exactly one adjacent control.
  ///
  /// A point on the seam must hit the second rectangle only. Check the
  /// other edges at fractional coordinates so rounding cannot hide a gap
  /// or a double hit.
  ///
  /// # Returns
  /// Success when the two controls partition their shared edge.
  ///
  /// # Errors
  /// Propagates unexpected rejection of the test geometry.
  #[test]
  fn shared_edges_are_half_open() -> Result<(), UiError> {
    let first = Rect::new(-0.5, 0.25, 10.0, 4.0)?;
    let second = Rect::new(9.5, 0.25, 2.0, 4.0)?;
    let edge = Point::new(9.5, 0.25)?;

    assert!(first.contains(Point::new(-0.5, 0.25)?));
    assert!(first.contains(Point::new(9.49, 4.24)?));
    assert!(!first.contains(edge));
    assert!(second.contains(edge));
    assert!(!first.contains(Point::new(0.0, 4.25)?));
    assert!(!first.contains(Point::new(-0.51, 0.25)?));
    assert!(!first.contains(Point::new(0.0, 0.24)?));

    return Ok(());
  }

  /// Empty and malformed rectangles never claim a hit.
  ///
  /// Construct rectangles directly to bypass constructor validation.
  /// Even at the origin, a zero extent or infinite width must miss.
  #[test]
  fn empty_or_invalid_bounds_miss() {
    let point = Point::default();

    for (width, height) in [(0.0, 1.0), (1.0, 0.0), (f32::INFINITY, 1.0)] {
      assert!(!Rect {
        width,
        height,
        ..Rect::default()
      }
      .contains(point));
    }
  }

  /// Limits distinguish a zero allocation from an unconstrained axis.
  ///
  /// A zero width limit must leave height unbounded. Default constraints
  /// leave both axes unbounded, and a uniform inset sets all four sides
  /// to the same distance.
  #[test]
  fn axes_are_independent() {
    let limits = Constraints::new(Some(0.0), None).unwrap();

    assert_eq!(limits.max_width(), Some(0.0));
    assert_eq!(limits.max_height(), None);
    assert_eq!(
      Constraints::default(),
      Constraints::new(None, None).unwrap()
    );
    assert_eq!(Insets::uniform(2.5), Insets::new(2.5, 2.5, 2.5, 2.5));
  }

  /// Invalid lengths identify the failing dimension in every build.
  ///
  /// Check that the error names the offending inset or extent. Negative
  /// and nonfinite sizes must fail across constructors, including when
  /// only one axis has a limit.
  #[test]
  fn invalid_distances_are_rejected() {
    let error = Insets::new(1.0, 1.0, -2.0, 1.0).unwrap_err();
    assert!(error.to_string().contains("right inset"));

    let error = Rect::new(0.0, 0.0, -3.0, 1.0).unwrap_err();
    assert!(error.to_string().contains("width"));

    for value in [-1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
      assert!(matches!(
        Extent::new(1.0, value),
        Err(UiError::InvalidGeometry {
          field: "height",
          ..
        })
      ));
      assert!(Constraints::new(Some(value), None).is_err());
      assert!(Constraints::new(None, Some(value)).is_err());
      assert!(Insets::uniform(value).is_err());
      assert!(Rect::new(0.0, 0.0, value, 1.0).is_err());
    }
  }

  /// Host coordinates and calculated edges must fit in a finite `f32`.
  ///
  /// Reject invalid input on either axis while preserving signed fractions.
  /// Finite origins and sizes can still overflow when added, so check the
  /// computed right and bottom edges as well.
  #[test]
  fn conversion_and_edge_overflow_are_checked() {
    let largest = f32::MAX;

    for value in [f64::MAX, -f64::MAX, f64::NAN, f64::INFINITY] {
      assert!(Point::try_from([value, 0.0]).is_err());
      assert!(Point::try_from([0.0, value]).is_err());
    }

    assert_eq!(
      Point::try_from([-0.25, 1.5]).unwrap(),
      Point { x: -0.25, y: 1.5 }
    );

    assert!(Rect::new(largest, 0.0, largest, 1.0).is_err());
    assert!(Rect::new(0.0, largest, 1.0, largest).is_err());
  }
}
