//! Load and retain fonts for text layout without creating a window or GPU.
//!
//! Use [`Font::from_file`] or [`Font::from_bytes`] for each standalone
//! face. Build a [`FontFamily`] from its regular face and any styled faces.

mod error;
mod font;
mod geometry;
mod layout;
#[cfg(feature = "text-markup")]
mod markup;
pub(crate) mod shaping;
mod span;
mod wrapping;

pub use error::{
  FontSource,
  TextError,
};
pub use font::{
  FaceStyle,
  Font,
  FontFamily,
};
pub use geometry::{
  Affinity,
  TextPosition,
};
pub use layout::{
  TextAlign,
  TextDirection,
  TextLayout,
  TextLayoutBuilder,
  TextLine,
  TextRect,
  TextWrap,
  VerticalAlign,
};
pub use span::TextSpan;
