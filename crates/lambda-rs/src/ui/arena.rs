//! Context-owned widget storage with checked slot reuse.

use std::any::Any;

use super::{
  next_identity,
  Invalidation,
  UiError,
  Widget,
  WidgetHandle,
  WidgetId,
};

/// A live widget and the work required after its most recent changes.
struct Entry {
  /// Sole owner of the concrete control.
  widget: Box<dyn Widget>,
  /// Work pending since insertion or the last layout pass.
  invalidation: Option<Invalidation>,
}

/// Stable slot number with a new generation for every occupant.
struct Slot {
  /// Current generation. An exhausted vacant slot is permanently retired.
  generation: u64,
  /// None between allocations or after retirement.
  entry: Option<Entry>,
}

/// Private ownership table. Moving a widget in the hierarchy keeps its slot.
pub(super) struct Arena {
  /// Unique across contexts, including those that have been dropped.
  owner: u64,
  /// Addressable slots in allocation order, including retired slots.
  slots: Vec<Slot>,
  /// Vacant indices whose generations advanced successfully.
  available: Vec<usize>,
}

impl Arena {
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
    });
  }

  /// Allocates a widget independently of its position in the tree.
  ///
  /// # Arguments
  /// - `widget` - Concrete control whose ownership transfers to this table.
  ///
  /// # Returns
  /// A typed handle to the newly occupied slot.
  pub(super) fn insert<T: Widget>(&mut self, widget: T) -> WidgetHandle<T> {
    let index = self.available.pop().unwrap_or_else(|| {
      self.slots.push(Slot {
        generation: 1,
        entry: None,
      });
      return self.slots.len() - 1;
    });
    let slot = &mut self.slots[index];
    slot.entry = Some(Entry {
      widget: Box::new(widget),
      invalidation: Some(Invalidation::Layout),
    });
    return WidgetHandle::new(WidgetId {
      owner: self.owner,
      slot: index,
      generation: slot.generation,
    });
  }

  /// Resolves the complete identity before allowing a mutation.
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
  fn resolve(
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

  /// Invokes a typed edit only after identity and type checks succeed.
  ///
  /// # Arguments
  /// - `handle` - Handle issued for this type and allocation.
  /// - `edit` - One-time edit and its invalidation request.
  ///
  /// # Returns
  /// Success after the edit and any pending invalidation are combined.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] before calling `edit` on a mismatch.
  pub(super) fn update<T: Widget>(
    &mut self,
    handle: WidgetHandle<T>,
    edit: impl FnOnce(&mut T) -> Invalidation,
  ) -> Result<(), UiError> {
    let identity = handle.id();
    let slot = self.resolve(identity, "update")?;
    let error = UiError::InvalidHandle {
      operation: "update",
      identity,
      reason: "the widget type does not match the handle",
    };
    let entry = slot.entry.as_mut().ok_or(error)?;
    let widget: &mut dyn Any = entry.widget.as_mut();
    let change = edit(widget.downcast_mut::<T>().ok_or(error)?);
    change.merge_into(&mut entry.invalidation);
    return Ok(());
  }

  /// Releases one widget and makes its previous handles stale.
  ///
  /// # Arguments
  /// - `identity` - Live widget to release.
  ///
  /// # Returns
  /// Success once the slot is reusable or permanently retired.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] without removing a different widget.
  pub(super) fn remove(&mut self, identity: WidgetId) -> Result<(), UiError> {
    let slot = self.resolve(identity, "remove")?;
    slot.entry = None;
    if let Some(generation) = slot.generation.checked_add(1) {
      slot.generation = generation;
      self.available.push(identity.slot);
    }
    return Ok(());
  }
}

#[cfg(test)]
mod tests;
