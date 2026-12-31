//! Integration tests for `lambda-rs`.
//!
//! This file is the primary integration-test entrypoint. Feature-specific
//! integration tests live in dedicated modules under `tests/`.

#![allow(clippy::needless_return)]
// Tests in this repository use explicit `return` statements for consistency
// with the engine's style guidelines.

#[cfg(all(lambda_text_fixtures, feature = "text-layout"))]
#[macro_use]
#[path = "support/fonts.rs"]
mod font_fixtures;

#[cfg(any(
  feature = "audio-sound-buffer-wav",
  feature = "audio-sound-buffer-vorbis"
))]
mod audio_loading;

#[cfg(feature = "audio-mixer")]
mod audio_mixer;

mod camera_2d;
mod window_public;

#[cfg(feature = "input-mapping")]
mod input_public;

#[cfg(feature = "ui-core")]
mod ui_public;

#[cfg(feature = "physics-2d")]
mod physics_2d;

mod profiler_overhead;
mod profiling;

#[cfg(all(lambda_text_fixtures, feature = "text-layout"))]
mod text_public;

#[cfg(all(
  lambda_text_fixtures,
  feature = "text-rendering",
  feature = "text-markup"
))]
mod text_benchmark;

#[cfg(all(
  lambda_text_fixtures,
  feature = "text-rendering",
  feature = "text-markup"
))]
mod text_features;
