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
/// Neither copying nor formatting the handle requires those traits on `T`.
pub struct WidgetHandle<T: Widget> {
  /// Identity checked before every access.
  identity: WidgetId,
  /// Invariance prevents coercing handles between different widget types.
  widget: PhantomData<fn(T) -> T>,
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
      widget: PhantomData,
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

impl<T: Widget> Copy for WidgetHandle<T> {}

#[expect(
  clippy::non_canonical_clone_impl,
  reason = "Keep the explicit return required by the repository for *self."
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
