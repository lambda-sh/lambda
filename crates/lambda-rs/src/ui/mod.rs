//! Logical geometry for user interfaces.
//!
//! Enable `ui-core` to work in logical pixels. The origin is at the
//! top left. Increasing x moves right and increasing y moves down.
//! A zero extent represents empty space. An unbounded measurement
//! constraint is distinct from both zero and infinity.

mod error;
mod geometry;

pub use error::UiError;
pub use geometry::{
  Constraints,
  Extent,
  Insets,
  Point,
  Rect,
};
