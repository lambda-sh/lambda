//! Load and retain fonts for text layout without creating a window or GPU.
//!
//! Choose a [bundled] face or supply your own with [`Font::from_file`] or
//! [`Font::from_bytes`]. Each layout takes an explicit [`FontFamily`].
//!
//! With `text-layout`, a chat panel can measure a message before choosing
//! a position. The builder shapes the entire paragraph. The sender's name
//! uses the Latin fallback and keeps its original UTF-8 byte range.
//!
//! ```
//! use lambda::text::{
//!   FaceStyle, Font, FontFamily, TextError, TextLayoutBuilder, TextSpan,
//! };
//!
//! let arabic = FontFamily::new(&Font::from_bytes(
//!   include_bytes!(concat!(
//!     env!("CARGO_MANIFEST_DIR"), "/assets/fonts/arabic.ttf"
//!   )),
//! )?);
//! let latin = FontFamily::new(&Font::from_bytes(
//!   include_bytes!(concat!(
//!     env!("CARGO_MANIFEST_DIR"), "/assets/fonts/latin-variable.ttf"
//!   )),
//! )?).with_face(FaceStyle::Bold, &Font::from_bytes(
//!   include_bytes!(concat!(
//!     env!("CARGO_MANIFEST_DIR"), "/assets/fonts/latin-bold.ttf"
//!   )),
//! )?);
//! let message = TextLayoutBuilder::new(&arabic, 18.0)
//!   .with_fallback(&latin)
//!   .with_language("ar")
//!   .with_width(260.0)
//!   .build_spans(&[
//!     TextSpan::new("سجّل "),
//!     TextSpan::new("Alex").with_style(FaceStyle::Bold),
//!     TextSpan::new(" 42 نقطة"),
//!   ])?;
//!
//! assert!(message.missing_ranges().is_empty());
//! let start = "سجّل ".len();
//! let hovered = message.recolored(start..start + 4, [1.0, 1.0, 0.0, 1.0])?;
//! assert_eq!(hovered.size(), message.size());
//! # Ok::<(), TextError>(())
//! ```

pub mod bundled;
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
