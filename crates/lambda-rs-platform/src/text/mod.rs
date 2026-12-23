//! Font and text processing for Lambda's headless layout engine.

pub mod analysis;
#[cfg(feature = "text-rasterization")]
pub mod bitmap;
pub mod font;
pub mod shape;
