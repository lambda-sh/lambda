//! Retained outline fonts and style selection.

use std::{
  fmt,
  fs,
  path::Path,
  sync::{
    atomic::{
      AtomicU64,
      Ordering,
    },
    Arc,
  },
};

use lambda_platform::text::font::FontFace;

use super::{
  FontSource,
  TextError,
};

/// Next process-local cache identity. Never recycle a released font's key.
static NEXT_FONT_IDENTITY: AtomicU64 = AtomicU64::new(1);

/// A standalone outline font at its default variation settings.
///
/// Each load has a distinct identity, even when the bytes or path match.
/// Clone the handle to share the parsed tables and cached glyphs.
pub struct Font {
  /// Stable cache identity independent of the path or allocation address.
  pub(crate) identity: u64,
  /// Immutable bytes and parsed tables retained by every clone.
  pub(crate) face: Arc<FontFace>,
}

impl Font {
  /// Loads a TrueType or OpenType outline face from memory.
  ///
  /// # Arguments
  /// - `bytes` - Complete font file. The caller may release it after loading.
  ///
  /// # Returns
  /// An immutable font owning a copy of the supplied bytes.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidFont`] for malformed input, collections,
  /// bitmap-only faces, or exhausted font identities.
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, TextError> {
    return Self::load(bytes.to_vec(), || FontSource::Bytes);
  }

  /// Reads and parses one local outline font.
  ///
  /// Later file replacement or removal does not affect this font or its clones.
  ///
  /// # Arguments
  /// - `path` - Path to a standalone TrueType or OpenType font.
  ///
  /// # Returns
  /// An immutable font retaining the contents of the file at load time.
  ///
  /// # Errors
  /// Returns [`TextError::FontIo`] for read failures and
  /// [`TextError::InvalidFont`] for malformed input, unsupported faces,
  /// or exhausted font identities.
  pub fn from_file(path: &Path) -> Result<Self, TextError> {
    let bytes = fs::read(path).map_err(|cause| TextError::FontIo {
      path: path.to_owned(),
      cause,
    })?;

    return Self::load(bytes, || FontSource::File(path.to_owned()));
  }

  /// Parses owned data before reserving a unique cache identity.
  ///
  /// # Arguments
  /// - `bytes` - Original face data transferred to the parser on success.
  /// - `source` - Creates owned diagnostic context only on failure.
  ///
  /// # Returns
  /// A shared handle to the newly loaded face.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidFont`] if the face cannot be parsed or
  /// assigning an identity would wrap the counter.
  fn load(
    bytes: Vec<u8>,
    source: impl FnOnce() -> FontSource,
  ) -> Result<Self, TextError> {
    let face = match FontFace::from_bytes(bytes) {
      Ok(face) => face,
      Err(reason) => {
        return Err(TextError::InvalidFont {
          source: source(),
          reason,
        });
      }
    };

    // Only uniqueness matters. The Arc publishes the parsed face.
    let identity = NEXT_FONT_IDENTITY
      .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        return current.checked_add(1);
      })
      .map_err(|_| TextError::InvalidFont {
        source: source(),
        reason: "font identity space exhausted".into(),
      })?;

    return Ok(Self {
      identity,
      face: Arc::new(face),
    });
  }
}

impl Clone for Font {
  /// Retains the same parsed face without copying font bytes.
  ///
  /// # Returns
  /// Another handle with the original cache identity.
  fn clone(&self) -> Self {
    return Self {
      identity: self.identity,
      face: Arc::clone(&self.face),
    };
  }
}

impl fmt::Debug for Font {
  /// Prints the load identity without exposing font contents or the file path.
  ///
  /// # Arguments
  /// - `formatter` - Destination for the diagnostic.
  ///
  /// # Returns
  /// Success after writing the identity.
  ///
  /// # Errors
  /// Propagates formatting failures from the destination.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return formatter
      .debug_struct("Font")
      .field("identity", &self.identity)
      .finish_non_exhaustive();
  }
}

/// The requested face within one family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FaceStyle {
  /// The required base face, also used when a style is unavailable.
  #[default]
  Regular,
  /// A heavier upright face.
  Bold,
  /// A slanted face at regular weight.
  Italic,
  /// A slanted face at bold weight.
  BoldItalic,
}

/// A required regular font and optional handles for three style variants.
///
/// Clones share the fonts. Replacing a face leaves earlier families intact.
#[derive(Clone, Debug)]
pub struct FontFamily {
  /// The regular face used for default shaping and line metrics.
  pub(super) regular: Font,
  /// The bold face, if the caller supplied one.
  pub(super) bold: Option<Font>,
  /// The italic face, if the caller supplied one.
  pub(super) italic: Option<Font>,
  /// The bold italic face, if the caller supplied one.
  pub(super) bold_italic: Option<Font>,
}

impl FontFamily {
  /// Selects the requested face before trying the regular fallback.
  ///
  /// # Arguments
  /// - `style` - Style requested by the current span.
  ///
  /// # Returns
  /// Borrowed candidates in preference order without duplicate identities.
  pub(super) fn candidates(
    &self,
    style: FaceStyle,
  ) -> impl Iterator<Item = &Font> {
    let preferred = match style {
      FaceStyle::Regular => None,
      FaceStyle::Bold => self.bold.as_ref(),
      FaceStyle::Italic => self.italic.as_ref(),
      FaceStyle::BoldItalic => self.bold_italic.as_ref(),
    };
    return preferred
      .filter(|font| font.identity != self.regular.identity)
      .into_iter()
      .chain(std::iter::once(&self.regular));
  }

  /// Starts a family with a regular face.
  ///
  /// # Arguments
  /// - `regular` - Base font to retain through shared ownership.
  ///
  /// # Returns
  /// A family with no additional styles assigned.
  pub fn new(regular: &Font) -> Self {
    return Self {
      regular: regular.clone(),
      bold: None,
      italic: None,
      bold_italic: None,
    };
  }

  /// Assigns a face, replacing any previous assignment for that style.
  ///
  /// # Arguments
  /// - `style` - Slot to update, including the regular slot.
  /// - `font` - Font to retain for that style.
  ///
  /// # Returns
  /// The updated family with the other style assignments preserved.
  #[must_use]
  pub fn with_face(mut self, style: FaceStyle, font: &Font) -> Self {
    match style {
      FaceStyle::Regular => self.regular = font.clone(),
      FaceStyle::Bold => self.bold = Some(font.clone()),
      FaceStyle::Italic => self.italic = Some(font.clone()),
      FaceStyle::BoldItalic => self.bold_italic = Some(font.clone()),
    }

    return self;
  }
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
