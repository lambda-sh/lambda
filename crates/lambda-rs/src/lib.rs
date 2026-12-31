#![allow(clippy::needless_return)]
//! Lambda is a simple, fast, and safe engine for desktop applications and rendering in Rust.
//!
//! High‑level modules
//! - `render`: windowed rendering built on top of platform abstractions with
//!   explicit command encoding and ergonomic builders.
//! - `runtimes`: application runtime helpers that create windows and drive the
//!   event/render loop.
//! - `math`: minimal vector/matrix utilities used by examples and helpers.
//!
//! See runnable demos under `demos/` and the minimal rustdoc reference example
//! under `crates/lambda-rs/examples/` for typical usage patterns. Integration
//! tests live under `crates/lambda-rs/tests/`.

#[cfg(all(test, lambda_text_fixtures, feature = "text-layout"))]
#[macro_use]
#[path = "../tests/support/fonts.rs"]
mod font_fixtures;

#[cfg(test)]
mod allocation_audit;

pub mod component;
pub mod events;

#[cfg(feature = "input-mapping")]
pub mod input;

pub mod math;
pub mod pod;
pub mod profiling;
pub mod render;
pub mod runtime;
pub mod runtimes;
#[cfg(feature = "text-layout")]
pub mod text;
pub mod time;
#[cfg(feature = "ui-core")]
pub mod ui;
pub mod util;

#[cfg(any(
  feature = "audio-output-device",
  feature = "audio-sound-buffer",
  feature = "audio-sound-buffer-wav",
  feature = "audio-sound-buffer-vorbis"
))]
pub mod audio;

#[cfg(feature = "physics-2d")]
pub mod physics;

/// The logging module provides a simple logging interface for Lambda
/// applications.
pub use logging;
