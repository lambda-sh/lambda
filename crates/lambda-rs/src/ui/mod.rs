//! Custom widgets and logical geometry for user interfaces.
//!
//! Enable `ui-core` to work in logical pixels. The origin is at the
//! top left. Increasing x moves right and increasing y moves down.
//! A zero extent represents empty space. An unbounded measurement
//! constraint is distinct from both zero and infinity.
//!
//! Implement [`Widget`] to measure, handle events and paint a control.
//! [`UiRecorder`] collects commands from different widget types in order
//! without a window or graphics device.

use std::sync::atomic::{
  AtomicU64,
  Ordering,
};

mod arena;
mod context;
mod draw;
mod error;
mod event;
mod geometry;
mod handle;
mod widget;

pub use context::{
  UiBuilder,
  UiContext,
  UiContextBuilder,
};
pub use draw::{
  UiDrawList,
  UiDrawListBuilder,
  UiRecorder,
  UiRenderContext,
};
pub use error::UiError;
pub use event::{
  EventPhase,
  InputRoute,
  Invalidation,
  Modifiers,
  PropagationContext,
  UiEvent,
  UiInput,
};
pub use geometry::{
  Constraints,
  Extent,
  Insets,
  Point,
  Rect,
};
pub use handle::{
  WidgetHandle,
  WidgetId,
};
pub use widget::Widget;

/// Allocates a process-wide identity that cannot alias a retired owner.
///
/// # Returns
/// A unique number. The counter publishes no other data, so relaxed
/// ordering is sufficient even when owners live on different threads.
///
/// # Errors
/// Returns [`UiError::IdentityExhausted`] instead of wrapping.
fn next_identity() -> Result<u64, UiError> {
  /// Next unused identity, shared even across independent UI threads.
  static NEXT: AtomicU64 = AtomicU64::new(1);

  return NEXT
    .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
      return value.checked_add(1);
    })
    .map_err(|_| UiError::IdentityExhausted);
}
