//! Public text API tests without a window or graphics context.

#[cfg(feature = "text-rendering")]
mod command;
mod font;
mod geometry;
#[cfg(feature = "text-markup")]
mod markup;
mod metrics;
#[cfg(feature = "text-rendering")]
mod placement;
mod shaping;
mod spans;
mod wrapping;
