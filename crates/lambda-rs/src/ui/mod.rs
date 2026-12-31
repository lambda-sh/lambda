//! Custom widgets, logical geometry and drawing commands for user interfaces.
//!
//! Enable the `ui-core` feature to use this module. You can work with
//! widgets and record drawing commands without a window or graphics device.
//!
//! # Working with a widget
//!
//! Implement [`Widget`] to describe how a control measures its content,
//! responds to events and paints itself. The [`UiContext`] example shows
//! how to mount a volume control inside a column, change its value
//! through a [`WidgetHandle`] and remove it. The context owns the widget.
//! You can copy its handle without extending the widget's lifetime.
//!
//! You can also record an unmounted widget with [`UiRecorder::record`].
//! The returned [`UiDrawList`] reports how many commands the widget issued.
//! The recorder keeps the commands and their resources until you
//! [clear it](UiRecorder::clear) or drop it.
//!
//! # Building a tree
//!
//! Nest [`Row`] and [`Column`] descriptions in [`UiContext::mount_with`].
//! Pass owned widgets directly to [`Column::with_child`] or use
//! [`UiBuilder::create`] for controls you need to edit later. Construction
//! checks layout inputs and preserves sibling order without running layout.
//!
//! Use [`UiContext::insert_before`] to place a new control above an
//! existing slider. [`UiContext::move_child`] preserves the slider's
//! handle even when the application removes the original parent.
//!
//! # Coordinates
//!
//! Layout and drawing use logical pixels. The origin is at the top left.
//! Increasing x moves right and increasing y moves down. In [`Constraints`],
//! a limit of `Some(0.0)` leaves no space on that axis. A limit of `None`
//! lets the widget choose its own size.

use std::sync::atomic::{
  AtomicU64,
  Ordering,
};

mod arena;
mod builder;
mod container;
mod context;
mod draw;
mod edits;
mod error;
mod event;
mod geometry;
mod handle;
mod widget;

pub use builder::UiBuilder;
pub use container::{
  Child,
  Column,
  Overflow,
  Row,
  Size,
};
pub use context::{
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

#[cfg(test)]
mod test_widgets;
