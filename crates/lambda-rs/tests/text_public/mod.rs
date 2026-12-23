//! Public text API tests without a window or graphics context.

mod font;
mod geometry;
#[cfg(feature = "text-markup")]
mod markup;
mod metrics;
mod shaping;
mod spans;
mod wrapping;
