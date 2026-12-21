#![allow(clippy::needless_return)]
//! Physics demo crate for `lambda-rs`.
//!
//! This crate hosts runnable demo binaries under `src/bin/`. Demos in this
//! crate focus on physics and simulation patterns, and may still render using
//! the main `lambda-rs` rendering APIs.

#[path = "../../shared/camera.rs"]
pub mod camera;

#[path = "../../frame_limit.rs"]
mod frame_limit;
pub use frame_limit::run_demo;
