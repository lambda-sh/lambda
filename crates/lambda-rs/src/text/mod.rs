//! Load and retain fonts for text layout without creating a window or GPU.
//!
//! Use [`Font::from_file`] or [`Font::from_bytes`] for each standalone
//! face. Build a [`FontFamily`] from its regular face and any styled faces.
//!
//! With `text-layout`, a chat panel can measure a message before choosing
//! a position. The builder shapes the entire paragraph. The sender's name
//! uses the Latin fallback and keeps its original UTF-8 byte range.
//!
//! Here `fonts` is the path to the application's font directory.
//!
//! ```
//! use lambda::text::{
//!   FaceStyle, Font, FontFamily, TextError, TextLayoutBuilder, TextSpan,
//! };
//!
//! # if !cfg!(lambda_text_fixtures) { return Ok(()); }
//! # let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
//! #   .join("../../demos/render/assets/fonts/fixtures");
//! let arabic = FontFamily::new(&Font::from_file(&fonts.join("arabic.ttf"))?);
//! let regular = Font::from_file(&fonts.join("latin-variable.ttf"))?;
//! let bold = Font::from_file(&fonts.join("latin-bold.ttf"))?;
//! let latin = FontFamily::new(&regular).with_face(FaceStyle::Bold, &bold);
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
