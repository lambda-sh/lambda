//! Ready-to-embed TrueType faces for applications and examples.
//!
//! Choose a face explicitly and retain the resulting [`Font`](super::Font).
//! Loading the same bytes again creates a new font identity and glyph cache
//! entries. No system fonts or initialization of a graphics device are needed.
//!
//! ```
//! use lambda::text::{bundled, Font, FontFamily, TextError, TextLayoutBuilder};
//!
//! let font = Font::from_bytes(bundled::OPEN_MONO)?;
//! let family = FontFamily::new(&font);
//! let score = TextLayoutBuilder::new(&family, 16.0).build("Score 42")?;
//! assert!(score.missing_ranges().is_empty());
//! # Ok::<(), TextError>(())
//! ```
//!
//! The corresponding notices and licenses ship in `assets/fonts/bundled`.
//! Include the relevant notices with applications that distribute these faces.

/// OpenMono Regular by Anomaly, a monospaced face for code and terminals.
pub const OPEN_MONO: &[u8] =
  include_bytes!("../../assets/fonts/bundled/OpenMono-Regular.ttf");

/// Gohufont by Hugo Chargois, traced from the 14-pixel design by Guilherme Maeda.
pub const GOHUFONT: &[u8] =
  include_bytes!("../../assets/fonts/bundled/gohufont-14.ttf");

/// Geist Pixel at the default element shape of the variable font.
pub const GEIST_PIXEL: &[u8] =
  include_bytes!("../../assets/fonts/bundled/GeistPixel.ttf");

/// Datatype Regular at the default width and weight of the variable font.
pub const DATATYPE: &[u8] =
  include_bytes!("../../assets/fonts/bundled/Datatype.ttf");
