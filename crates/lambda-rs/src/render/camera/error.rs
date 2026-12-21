//! Configuration and point conversion failures for the 2D camera.

use std::fmt;

/// An invalid camera configuration or unrepresentable point.
///
/// Update errors preserve the last valid view. Correct the reported
/// input before retrying the operation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Camera2DError {
  /// An empty viewport has no projection.
  EmptyViewport {
    /// Requested width in pixels.
    width: u32,
    /// Requested height in pixels.
    height: u32,
  },
  /// At least one center coordinate is nonfinite.
  InvalidPosition {
    /// Requested center in world units.
    position: [f32; 2],
  },
  /// The angle is nonfinite.
  InvalidRotation {
    /// Requested counterclockwise turns.
    turns: f32,
  },
  /// The scale is nonfinite or nonpositive.
  InvalidZoom {
    /// Requested pixels per world unit.
    zoom: f32,
  },
  /// Valid individual settings yield an unusable shader transform.
  UnrepresentableTransform {
    /// Requested center in world units.
    position: [f32; 2],
    /// Requested counterclockwise turns.
    turns: f32,
    /// Requested pixels per world unit.
    zoom: f32,
    /// Requested viewport width in pixels.
    width: u32,
    /// Requested viewport height in pixels.
    height: u32,
  },
  /// A point supplied for projection has a nonfinite coordinate.
  InvalidWorldPoint {
    /// Input point in world units.
    world: [f32; 2],
  },
  /// A point supplied for picking has a nonfinite coordinate.
  InvalidScreenPoint {
    /// Input point in physical target pixels.
    screen: [f64; 2],
  },
  /// A finite screen point maps outside the range of world coordinates.
  WorldPointOutOfRange {
    /// Input point in physical target pixels.
    screen: [f64; 2],
  },
}

impl fmt::Display for Camera2DError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::EmptyViewport { width, height } => write!(
        formatter,
        "viewport {width} by {height} requires two positive dimensions"
      ),
      Self::InvalidPosition { position } => write!(
        formatter,
        "camera center {position:?} requires finite coordinates"
      ),
      Self::InvalidRotation { turns } => {
        write!(formatter, "camera rotation {turns} turns must be finite")
      }
      Self::InvalidZoom { zoom } => {
        write!(formatter, "camera zoom {zoom} must be finite and positive")
      }
      Self::UnrepresentableTransform {
        position,
        turns,
        zoom,
        width,
        height,
      } => write!(
        formatter,
        "camera at {position:?}, {turns} turns, zoom {zoom} on {width} by \
         {height} requires finite f32 matrices and normal projection scales"
      ),
      Self::InvalidWorldPoint { world } => write!(
        formatter,
        "world point {world:?} requires finite coordinates"
      ),
      Self::InvalidScreenPoint { screen } => write!(
        formatter,
        "screen point {screen:?} requires finite coordinates"
      ),
      Self::WorldPointOutOfRange { screen } => write!(
        formatter,
        "screen point {screen:?} exceeds the finite f32 world range"
      ),
    };
  }
}

impl std::error::Error for Camera2DError {}
