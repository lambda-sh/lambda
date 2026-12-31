#![allow(clippy::needless_return)]
//! Sound buffer loading demo that decodes a WAV or OGG Vorbis file.
//!
//! This demo assumes `lambda-demos-audio` is built with its default features.
//! Pass a file path and optionally a maximum decoded sample size in bytes.
//! The default is 128 MiB. Truncated audio and exceeded limits are errors.

use std::path::{
  Path,
  PathBuf,
};

use lambda::audio::{
  AudioError,
  SoundBuffer,
  SoundBufferLoadOptions,
};

/// Load a sound buffer using the requested decoded byte budget.
fn main() {
  let (path, options) = match parse_arguments() {
    Ok(path) => path,
    Err(message) => {
      eprintln!("{message}");
      std::process::exit(2);
    }
  };

  let buffer = match load_sound_buffer(&path, options) {
    Ok(buffer) => buffer,
    Err(error) => {
      eprintln!("failed to load sound buffer: {error}");
      std::process::exit(1);
    }
  };

  println!("path: {}", path.display());
  println!("sample_rate: {}", buffer.sample_rate());
  println!("channels: {}", buffer.channels());
  println!("duration_seconds: {:.3}", buffer.duration_seconds());
  println!("decoded_bytes: {}", std::mem::size_of_val(buffer.samples()));
  println!("maximum_decoded_bytes: {}", options.max_decoded_bytes());
  return;
}

/// Parse a file path and optional per-load byte budget.
///
/// # Returns
/// The audio input path and decoding options.
///
/// # Errors
/// Returns a usage or validation error for missing or invalid arguments.
fn parse_arguments() -> Result<(PathBuf, SoundBufferLoadOptions), String> {
  let mut args = std::env::args_os();
  let program_name = args
    .next()
    .and_then(|value| value.into_string().ok())
    .unwrap_or_else(|| "sound_buffer".to_string());

  let usage =
    format!("usage: {program_name} <path-to-wav-or-ogg> [max-decoded-bytes]");
  let path = args.next().ok_or_else(|| usage.clone())?;
  let mut options = SoundBufferLoadOptions::default();
  if let Some(value) = args.next() {
    let maximum_bytes = value
      .to_str()
      .and_then(|text| text.parse::<usize>().ok())
      .ok_or_else(|| format!("invalid decoded byte budget; {usage}"))?;
    options = options.with_max_decoded_bytes(maximum_bytes);
  }
  if args.next().is_some() {
    return Err(usage);
  }

  return Ok((PathBuf::from(path), options));
}

/// Select the decoder matching the input file extension.
///
/// # Arguments
/// - `path`: Encoded WAV or Ogg Vorbis file path.
/// - `options`: Per-load decoded sample limit.
///
/// # Returns
/// The fully decoded sound buffer.
///
/// # Errors
/// Returns `UnsupportedFormat` for an unknown extension, or a loading error
/// if the selected decoder cannot complete within the budget.
fn load_sound_buffer(
  path: &Path,
  options: SoundBufferLoadOptions,
) -> Result<SoundBuffer, AudioError> {
  let extension = path
    .extension()
    .and_then(|value| value.to_str())
    .map(|value| value.to_ascii_lowercase())
    .unwrap_or_default();

  match extension.as_str() {
    "wav" => {
      return SoundBuffer::from_wav_file_with_options(path, options);
    }
    "ogg" | "oga" => {
      return SoundBuffer::from_ogg_file_with_options(path, options);
    }
    _ => {
      return Err(AudioError::UnsupportedFormat {
        details: format!("unsupported file extension: {extension:?}"),
      });
    }
  }
}
