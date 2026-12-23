//! Font and text processing for Lambda's headless layout engine.

pub mod analysis;
#[cfg(feature = "text-rasterization")]
pub mod bitmap;
#[cfg(feature = "text-rasterization")]
pub mod distance;
pub mod font;
pub mod shape;
