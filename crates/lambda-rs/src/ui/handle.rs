//! Non-owning identities for live widgets.

use std::{
  fmt,
  marker::PhantomData,
};

use super::Widget;

/// A widget's identity, independent of its position and concrete type.
///
/// IDs compare by owner, slot and generation. Copying an ID never extends
/// the life of a widget or keeps its context alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WidgetId {
  /// Unique identity of the owning context's slot table.
  pub(super) owner: u64,
  /// Index in that table, valid only while the generation matches.
  pub(super) slot: usize,
  /// Incarnation of the slot at the time of allocation.
  pub(super) generation: u64,
}

/// A copyable, non-owning reference to a widget of type `T`.
///
/// Keep the typed handle for [`UiContext::update`](super::UiContext::update)
/// and pass [`Self::id`] to operations that accept any widget type.
/// Copying or cloning a handle gives you another handle to the same
/// widget, even when `T` implements neither [`Copy`] nor [`Clone`].
/// Formatting the handle only reads its ID.
pub struct WidgetHandle<T: Widget> {
  /// Identity checked before every access.
  identity: WidgetId,
  /// Associates the handle with `T` without storing a widget or a function.
  /// Using `T` as both input and output makes the handle invariant in `T`.
  /// Even if one widget type is a subtype of another, their handles cannot
  /// be substituted for each other.
  widget_type: PhantomData<fn(T) -> T>,
}

impl<T: Widget> WidgetHandle<T> {
  /// Associates a slot with the concrete type stored in it.
  ///
  /// # Arguments
  /// - `identity` - ID allocated for a widget of type `T`.
  ///
  /// # Returns
  /// The typed handle for this allocation.
  pub(super) fn new(identity: WidgetId) -> Self {
    return Self {
      identity,
      widget_type: PhantomData,
    };
  }

  /// Erases the widget type without performing a lookup.
  ///
  /// # Returns
  /// The same identity, which may already be stale if the widget was removed.
  pub fn id(self) -> WidgetId {
    return self.identity;
  }
}

/// A manual implementation avoids the `T: Copy` bound added by derive.
impl<T: Widget> Copy for WidgetHandle<T> {}

/// A manual implementation lets callers clone a handle even when its
/// widget does not implement [`Clone`].
#[expect(
  clippy::non_canonical_clone_impl,
  reason = "Lambda requires explicit returns. Clippy expects a bare `*self`."
)]
impl<T: Widget> Clone for WidgetHandle<T> {
  /// Copies the handle without cloning its widget.
  ///
  /// # Returns
  /// Another handle to the same allocation.
  fn clone(&self) -> Self {
    return *self;
  }
}

impl<T: Widget> fmt::Debug for WidgetHandle<T> {
  /// Prints the identity without accessing the widget.
  ///
  /// # Arguments
  /// - `formatter` - Destination for the debug representation.
  ///
  /// # Returns
  /// Success after writing the identity.
  ///
  /// # Errors
  /// Propagates a failure from the formatter.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return formatter
      .debug_tuple("WidgetHandle")
      .field(&self.identity)
      .finish();
  }
}
