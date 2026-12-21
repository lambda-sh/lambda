//! Render demo crate for `lambda-rs`.
//!
//! This crate hosts runnable demo binaries under `src/bin/`. It defines a
//! feature surface that maps directly onto high-level `lambda-rs` render
//! validation features.

#[path = "../../shared/camera.rs"]
pub mod camera;
pub mod perspective;
pub mod rectangles;

#[path = "../../frame_limit.rs"]
mod frame_limit;
pub use frame_limit::run_demo;
