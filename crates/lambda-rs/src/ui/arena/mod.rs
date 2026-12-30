//! Stores the widgets owned by one [`UiContext`](super::UiContext).
//!
//! The context keeps a widget's position in the interface separate from
//! its identity. A [`WidgetHandle`] names a slot in this arena, so growing
//! the slot table or changing a widget's position leaves its handle valid.
//! Each occupied slot owns a widget in a stable cell on an adaptive
//! [page](pages). A slider and a label can share a page if they fit the
//! same size class. Their slots retain the concrete type information
//! needed for edits and destruction.
//!
//! Removing a widget drops it and advances the slot's generation before
//! reuse. If a new slider takes the old slider's slot, an edit through
//! the old handle fails even though both widgets have the same type.
//! The owner check also rejects handles from other contexts.

use std::{
  any::Any,
  ptr::{
    self,
    NonNull,
  },
};

use self::pages::Pages;
use super::{
  container::edit_widget,
  next_identity,
  Invalidation,
  UiError,
  Widget,
  WidgetHandle,
  WidgetId,
};

mod pages;

/// A live widget and the work required after its most recent changes.
struct Entry {
  /// Sole owner of the initialized value, with its original vtable.
  widget: NonNull<dyn Widget>,
  /// Reservation returned with the pointer, including for zero-sized types.
  page: usize,
  /// Work pending since insertion or the last layout pass.
  invalidation: Option<Invalidation>,
}

impl Drop for Entry {
  /// Runs the concrete destructor while its backing allocation is live.
  fn drop(&mut self) {
    // SAFETY: Insertion initializes one value per entry. Both Arena and
    // RemovedWidget drop entries before reclaiming their backing storage.
    unsafe { ptr::drop_in_place(self.widget.as_ptr()) };
  }
}

/// Keeps a removed cell reserved until its widget finishes dropping.
///
/// Fields drop in declaration order, including during unwinding. This
/// lets the context clear its root before running application drop code.
pub(super) struct RemovedWidget<'arena> {
  /// Drops the widget while its page still belongs to the arena.
  _entry: Entry,
  /// Returns the vacated cell even if the destructor panics.
  _release: ReleaseCell<'arena>,
}

/// Exclusive right to return one cell to its original owner.
struct ReleaseCell<'arena> {
  /// The page store borrowed from the arena that issued this reservation.
  pages: &'arena mut Pages,
  /// Index of the page containing this cell.
  page: usize,
  /// Start of the cell, used only to locate the hole within its page.
  pointer: NonNull<u8>,
}

impl Drop for ReleaseCell<'_> {
  /// Reclaims the cell after its entry has dropped.
  fn drop(&mut self) {
    // SAFETY: Removal takes the sole entry from its slot. RemovedWidget
    // drops _entry before _release, even if the widget's destructor panics.
    // The exclusive borrow keeps the page live until we return the cell.
    unsafe { self.pages.release(self.page, self.pointer) };
  }
}

/// Stable slot number with a new generation for every occupant.
struct Slot {
  /// Current generation. An exhausted vacant slot is permanently retired.
  generation: u64,
  /// None between allocations or after retirement.
  entry: Option<Entry>,
}

/// Drains a set of distinct live slots, even if a destructor unwinds.
struct Cleanup<'arena, Identities: Iterator<Item = WidgetId>> {
  /// Exclusive access to the slots and their backing pages.
  arena: &'arena mut Arena,
  /// Unvisited identities belonging to this removal or failed build.
  remaining: Identities,
}

impl<Identities: Iterator<Item = WidgetId>> Cleanup<'_, Identities> {
  /// Releases the remaining widgets, advancing before each destructor.
  ///
  /// # Panics
  /// Propagates a panic from a widget destructor.
  fn drain(&mut self) {
    for identity in self.remaining.by_ref() {
      drop(self.arena.remove(identity));
    }
  }
}

impl<Identities: Iterator<Item = WidgetId>> Drop for Cleanup<'_, Identities> {
  /// Completes cleanup if the first pass was interrupted.
  ///
  /// # Panics
  /// A second panicking destructor during unwinding aborts the process.
  fn drop(&mut self) {
    self.drain();
  }
}

/// Slot table for the widgets in one [`UiContext`](super::UiContext).
pub(super) struct Arena {
  /// Unique across contexts, including those that have been dropped.
  owner: u64,
  /// Must drop before `pages` so every live entry can run its destructor.
  slots: Vec<Slot>,
  /// Vacant indices whose generations advanced successfully.
  available: Vec<usize>,
  /// Stable widget allocations. Keep this field after `slots`.
  pages: Pages,
}

impl Arena {
  /// Counts the widgets still occupying storage after a construction attempt.
  ///
  /// # Returns
  /// All occupied slots, including any leaked provisional entries.
  #[cfg(test)]
  pub(super) fn live_count(&self) -> usize {
    return self
      .slots
      .iter()
      .filter(|slot| slot.entry.is_some())
      .count();
  }

  /// Creates an empty table with a fresh identity.
  ///
  /// # Returns
  /// Storage with no allocated slots.
  ///
  /// # Errors
  /// Returns [`UiError::IdentityExhausted`] if no unique owner remains.
  pub(super) fn new() -> Result<Self, UiError> {
    return Ok(Self {
      owner: next_identity()?,
      slots: Vec::new(),
      available: Vec::new(),
      pages: Pages::default(),
    });
  }

  /// Allocates a widget independently of its position in the tree.
  ///
  /// # Arguments
  /// - `widget` - Concrete control whose ownership transfers to this table.
  ///
  /// # Returns
  /// A typed handle to the newly occupied slot.
  ///
  /// # Panics
  /// Fails if the arena's internal lists identify an invalid slot or page.
  pub(super) fn insert<T: Widget>(&mut self, widget: T) -> WidgetHandle<T> {
    let index = self.available.pop().unwrap_or_else(|| {
      self.slots.push(Slot {
        generation: 1,
        entry: None,
      });

      return self.slots.len() - 1;
    });

    let slot = &mut self.slots[index];
    let (page, pointer) = self.pages.reserve::<T>();

    // SAFETY: The reservation is exclusive, aligned and large enough
    // for T. Zero-sized widgets require only an aligned non-null pointer.
    unsafe { pointer.write(widget) };

    slot.entry = Some(Entry {
      widget: pointer,
      page,
      invalidation: Some(Invalidation::Layout),
    });

    return WidgetHandle::new(WidgetId {
      owner: self.owner,
      slot: index,
      generation: slot.generation,
    });
  }

  /// Borrows the live slot matching a widget's owner, index and generation.
  ///
  /// # Arguments
  /// - `identity` - Non-owning widget ID supplied by the caller.
  /// - `operation` - Name to include in a failed lookup.
  ///
  /// # Returns
  /// Exclusive access to the occupied slot for this borrow.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] for foreign, missing or stale IDs.
  fn resolve_live_slot_mut(
    &mut self,
    identity: WidgetId,
    operation: &'static str,
  ) -> Result<&mut Slot, UiError> {
    if identity.owner != self.owner {
      return Err(UiError::InvalidHandle {
        operation,
        identity,
        reason: "the widget belongs to a different context",
      });
    }

    return self
      .slots
      .get_mut(identity.slot)
      .filter(|slot| {
        slot.generation == identity.generation && slot.entry.is_some()
      })
      .ok_or(UiError::InvalidHandle {
        operation,
        identity,
        reason: "this widget is no longer live",
      });
  }

  /// Borrows a widget for read-only tree traversal.
  ///
  /// # Arguments
  /// - `identity` - Non-owning ID from a published node.
  ///
  /// # Returns
  /// The widget for this borrow, or `None` for a foreign or expired ID.
  pub(super) fn widget(&self, identity: WidgetId) -> Option<&dyn Widget> {
    let slot = self.slots.get(identity.slot)?;
    if identity.owner != self.owner || identity.generation != slot.generation {
      return None;
    }

    let entry = slot.entry.as_ref()?;
    // SAFETY: The entry owns this initialized cell. The shared arena
    // borrow prevents removal, cell reuse or a concurrent mutable edit.
    return Some(unsafe { entry.widget.as_ref() });
  }

  /// Marks a surviving branch for layout after a structural edit.
  ///
  /// # Arguments
  /// - `identity` - Widget or dependent ancestor in the published tree.
  pub(super) fn invalidate_layout(&mut self, identity: WidgetId) {
    if let Ok(slot) = self.resolve_live_slot_mut(identity, "invalidate") {
      if let Some(entry) = &mut slot.entry {
        entry.invalidation = Some(Invalidation::Layout);
      }
    }
  }

  /// Reads and clears pending work to simulate a completed layout pass.
  ///
  /// # Arguments
  /// - `identity` - Widget whose work the test inspects.
  ///
  /// # Returns
  /// Its pending work, or `None` for an invalid or clean slot.
  #[cfg(test)]
  pub(super) fn take_invalidation(
    &mut self,
    identity: WidgetId,
  ) -> Option<Invalidation> {
    let slot = self.resolve_live_slot_mut(identity, "inspect").ok()?;
    return slot.entry.as_mut()?.invalidation.take();
  }

  /// Edits the widget named by a typed handle and records the work it needs.
  ///
  /// # Arguments
  /// - `handle` - Handle issued for this type and allocation.
  /// - `edit` - One-time edit and its invalidation request.
  ///
  /// # Returns
  /// The edit's own request after merging it into pending work.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] before calling `edit` on a mismatch.
  /// Rejects invalid container settings or replacement child descriptions.
  ///
  /// # Panics
  /// Propagates application callback or destructor panics.
  pub(super) fn update_widget<T: Widget>(
    &mut self,
    handle: WidgetHandle<T>,
    edit: impl FnOnce(&mut T) -> Invalidation,
  ) -> Result<Invalidation, UiError> {
    let identity = handle.id();
    let slot = self.resolve_live_slot_mut(identity, "update")?;

    let error = UiError::InvalidHandle {
      operation: "update",
      identity,
      reason: "the widget type does not match the handle",
    };
    let entry = slot.entry.as_mut().ok_or(error)?;

    // SAFETY: The live entry owns the initialized cell. Its exclusive
    // borrow prevents another edit or removal until the callback returns.
    // Downcast through Any to check the concrete type before lending &mut T.
    let erased: &mut dyn Any = unsafe { entry.widget.as_mut() };
    let widget = erased.downcast_mut::<T>().ok_or(error)?;

    let change = edit_widget(widget, identity, edit)?;
    change.merge_into(&mut entry.invalidation);

    return Ok(change);
  }

  /// Releases a complete set of detached widgets.
  ///
  /// # Arguments
  /// - `identities` - Distinct slots owned by this arena, already unlinked.
  ///
  /// # Panics
  /// Propagates a destructor panic after releasing the other widgets.
  pub(super) fn release_all(
    &mut self,
    identities: impl Iterator<Item = WidgetId>,
  ) {
    Cleanup {
      arena: self,
      remaining: identities,
    }
    .drain();
  }

  /// Retires a slot and transfers its widget to a removal guard.
  ///
  /// The caller unlinks widgets before invoking their destructors.
  ///
  /// # Arguments
  /// - `identity` - Live widget to release.
  ///
  /// # Returns
  /// A guard that destroys the widget and then returns its cell on drop.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] without removing a different widget.
  ///
  /// # Panics
  /// Fails if a validated live slot has no entry.
  pub(super) fn remove(
    &mut self,
    identity: WidgetId,
  ) -> Result<RemovedWidget<'_>, UiError> {
    let slot = self.resolve_live_slot_mut(identity, "remove")?;
    let entry = slot.entry.take().expect("validated live slot");

    if let Some(generation) = slot.generation.checked_add(1) {
      slot.generation = generation;
      self.available.push(identity.slot);
    }

    let release = ReleaseCell {
      pages: &mut self.pages,
      page: entry.page,
      pointer: entry.widget.cast(),
    };

    return Ok(RemovedWidget {
      _entry: entry,
      _release: release,
    });
  }
}

#[cfg(test)]
mod tests;
