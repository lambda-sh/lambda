//! Single-pass parsing for the opt-in bracket syntax.

use super::{
  span::WHITE,
  FaceStyle,
  TextError,
  TextLayout,
  TextLayoutBuilder,
  TextSpan,
};

/// Maximum simultaneous opening tags, including repeated styles.
const MAX_DEPTH: usize = 32;

/// Inherited attributes at the current nesting depth.
#[derive(Clone, Copy)]
struct Style {
  /// Whether any enclosing tag requests bold.
  bold: bool,
  /// Whether any enclosing tag requests italic.
  italic: bool,
  /// Logical pixels per em, or the builder's size when absent.
  size: Option<f32>,
  /// Straight linear color inherited from the nearest color tag.
  color: [f32; 4],
}

/// Information needed to restore the style when a tag closes.
struct Opening {
  /// Exact case-sensitive name without attributes.
  name: &'static str,
  /// Original byte of the opening bracket for an unterminated tag.
  byte: usize,
  /// State before entering this tag.
  parent: Style,
}

impl TextLayoutBuilder {
  /// Parses nested style tags and lays out the resulting literal spans.
  ///
  /// Use `[b]`, `[i]`, `[size=20.5]` and `[color=#RRGGBBAA]` with matching
  /// closing tags. Alpha is optional. Escape a literal `[` as `[[`.
  /// For untrusted literal input use [`Self::build`] or [`Self::build_spans`].
  ///
  /// # Arguments
  /// - `source` - Original UTF-8 markup with up to 32 open tags.
  ///
  /// # Returns
  /// An immutable layout indexed by visible bytes after tag removal.
  ///
  /// # Errors
  /// Returns [`TextError::InvalidMarkup`] with the original bracket offset
  /// for invalid tags. Propagates style, boundary and shaping errors from
  /// the typed layout path.
  ///
  /// # Examples
  ///
  /// Here `fonts` is the path to the application's font directory.
  ///
  /// ```
  /// use lambda::text::{
  ///   FaceStyle, Font, FontFamily, TextError, TextLayoutBuilder,
  /// };
  ///
  /// # if !cfg!(lambda_text_fixtures) { return Ok(()); }
  /// # let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
  /// #   .join("../../demos/render/assets/fonts/fixtures");
  /// let regular = Font::from_file(&fonts.join("latin-variable.ttf"))?;
  /// let bold = Font::from_file(&fonts.join("latin-bold.ttf"))?;
  /// let family = FontFamily::new(&regular).with_face(FaceStyle::Bold, &bold);
  /// let builder = TextLayoutBuilder::new(&family, 16.0).with_width(240.0);
  /// let label = builder.build_markup(
  ///   "[b]Alex[/b] earned [color=#FFFF00]42[/color] points",
  /// )?;
  ///
  /// assert_eq!(&label.text()[0..4], "Alex");
  /// assert_eq!(builder.build("[b]Alex[/b]")?.text(), "[b]Alex[/b]");
  /// # Ok::<(), TextError>(())
  /// ```
  pub fn build_markup(&self, source: &str) -> Result<TextLayout, TextError> {
    let mut stack: Vec<Opening> = Vec::new();
    let mut spans = Vec::new();
    let mut style = Style {
      bold: false,
      italic: false,
      size: None,
      color: WHITE,
    };
    let mut literal = String::new();
    let mut cursor = 0;
    while let Some(offset) = source[cursor..].find('[') {
      let byte = cursor + offset;
      literal.push_str(&source[cursor..byte]);
      let rest = &source[byte + 1..];
      if rest.starts_with('[') {
        literal.push('[');
        cursor = byte + 2;
        continue;
      }

      let invalid = |reason: &str| TextError::InvalidMarkup {
        byte,
        reason: reason.into(),
      };
      let end = rest
        .find(']')
        .ok_or_else(|| invalid("missing closing bracket"))?;
      let tag = &rest[..end];
      style.flush(&mut literal, &mut spans);
      if let Some(name) = tag.strip_prefix('/') {
        let opening = stack
          .pop()
          .ok_or_else(|| invalid("unexpected closing tag"))?;
        if opening.name != name {
          return Err(invalid(
            "closing tag does not match the innermost opening tag",
          ));
        }
        style = opening.parent;
      } else {
        if stack.len() == MAX_DEPTH {
          return Err(invalid("more than 32 open tags"));
        }
        let parent = style;
        let name = style.open(tag).map_err(invalid)?;
        stack.push(Opening { name, byte, parent });
      }
      cursor = byte + end + 2;
    }

    if let Some(opening) = stack.first() {
      return Err(TextError::InvalidMarkup {
        byte: opening.byte,
        reason: "missing closing tag".into(),
      });
    }
    literal.push_str(&source[cursor..]);
    style.flush(&mut literal, &mut spans);
    return self.build_spans(&spans);
  }
}

impl Style {
  /// Transfers pending literal content into the span list before a change.
  ///
  /// # Arguments
  /// - `literal` - Visible bytes accumulated since the last tag.
  /// - `spans` - Typed input in original reading order.
  fn flush(&self, literal: &mut String, spans: &mut Vec<TextSpan>) {
    if literal.is_empty() {
      return;
    }
    let face = match (self.bold, self.italic) {
      (false, false) => FaceStyle::Regular,
      (true, false) => FaceStyle::Bold,
      (false, true) => FaceStyle::Italic,
      (true, true) => FaceStyle::BoldItalic,
    };
    let mut span = TextSpan::new("").with_style(face).with_color(self.color);
    span.text = std::mem::take(literal);
    if let Some(size) = self.size {
      span = span.with_size(size);
    }
    spans.push(span);
  }

  /// Applies the single override named by an opening tag.
  ///
  /// # Arguments
  /// - `tag` - Case-sensitive tag contents without the brackets.
  ///
  /// # Returns
  /// The name required when closing this tag.
  ///
  /// # Errors
  /// Describes an unknown tag or invalid attribute value.
  fn open(&mut self, tag: &str) -> Result<&'static str, &'static str> {
    if tag == "b" {
      self.bold = true;
      return Ok("b");
    }
    if tag == "i" {
      self.italic = true;
      return Ok("i");
    }
    if let Some(value) = tag.strip_prefix("size=") {
      let digits = |part: &str| {
        return !part.is_empty()
          && part.bytes().all(|byte| byte.is_ascii_digit());
      };
      if !value.split_once('.').map_or_else(
        || digits(value),
        |(whole, fraction)| {
          return digits(whole) && digits(fraction);
        },
      ) {
        return Err(
          "expected a decimal size with digits on both sides of any point",
        );
      }
      self.size = Some(
        value
          .parse::<f32>()
          .ok()
          .filter(|size| size.is_finite() && *size > 0.0)
          .ok_or("expected a positive finite size")?,
      );
      return Ok("size");
    }
    if let Some(value) = tag.strip_prefix("color=#") {
      self.color = parse_color(value)
        .ok_or("expected six or eight hexadecimal color digits")?;
      return Ok("color");
    }
    return Err("unknown or malformed opening tag");
  }
}

/// Converts sRGB bytes to linear color while keeping alpha linear.
///
/// # Arguments
/// - `value` - Hexadecimal digits following the hash sign.
///
/// # Returns
/// Straight linear components or `None` for invalid digits or length.
fn parse_color(value: &str) -> Option<[f32; 4]> {
  if !matches!(value.len(), 6 | 8)
    || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
  {
    return None;
  }
  let mut color = WHITE;
  for (component, digits) in
    color.iter_mut().zip(value.as_bytes().as_chunks::<2>().0)
  {
    let pair = std::str::from_utf8(digits).ok()?;
    *component = f32::from(u8::from_str_radix(pair, 16).ok()?) / 255.0;
  }
  for channel in &mut color[..3] {
    *channel = if *channel <= 0.04045 {
      *channel / 12.92
    } else {
      ((*channel + 0.055) / 1.055).powf(2.4)
    };
  }
  return Some(color);
}
