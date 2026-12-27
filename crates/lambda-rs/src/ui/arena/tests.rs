//! Owner, allocation and type checks, including private failure paths.

use super::*;
use crate::ui::{
  widget::tests::{
    Heading,
    Slider,
  },
  UiContext,
};

/// Mounts the default volume control, failing on an unexpected error.
///
/// # Arguments
/// - `context` - Fresh context or one whose last root was removed.
///
/// # Returns
/// The typed handle to the new root.
///
/// # Panics
/// Fails if the context rejects a valid mount.
fn mount_volume(context: &mut UiContext) -> WidgetHandle<Slider> {
  let (volume, ()) =
    context.mount_with(|_| Ok((Slider::default(), ()))).unwrap();
  return volume;
}

/// Typed handles copy without imposing Clone or Copy on the widget.
#[test]
fn copied_handles_update_the_same_root() {
  let mut context = UiContext::builder().build().unwrap();
  let volume = mount_volume(&mut context);
  let copy = volume;
  assert!(format!("{copy:?}").contains(&format!("{:?}", volume.id())));
  context
    .update(volume, |control| {
      control.value = 0.75;
      return Invalidation::Paint;
    })
    .unwrap();

  context
    .update(copy, |control| {
      assert_eq!(control.value, 0.75);
      return Invalidation::Layout;
    })
    .unwrap();
  assert_eq!(copy.id(), volume.id());
}

/// Context ownership distinguishes otherwise identical slot allocations.
#[test]
fn foreign_handles_never_reach_the_edit() {
  let mut first = UiContext::builder().build().unwrap();
  let mut second = UiContext::builder().build().unwrap();
  let foreign = mount_volume(&mut first);
  let local = mount_volume(&mut second);
  assert_eq!(foreign.id().slot, local.id().slot);
  assert_eq!(foreign.id().generation, local.id().generation);
  assert_ne!(foreign.id(), local.id());

  let result = second.update(foreign, |_| panic!("foreign edit ran"));
  let message = result.unwrap_err().to_string();
  assert!(message.contains("update"));
  assert!(message.contains("different context"));
  assert!(matches!(result, Err(UiError::InvalidHandle {
    operation: "update", identity, ..
  }) if identity == foreign.id()));
  assert!(matches!(
    second.remove(foreign.id()),
    Err(UiError::InvalidHandle { .. })
  ));
  second.remove(local.id()).unwrap();
  first.remove(foreign.id()).unwrap();
}

/// Neither removal nor a later allocation revives an expired handle.
#[test]
fn reused_slots_reject_both_stale_handle_forms() {
  let mut context = UiContext::builder().build().unwrap();
  let previous = mount_volume(&mut context);
  context.remove(previous.id()).unwrap();
  assert!(context.remove(previous.id()).is_err());

  let current = mount_volume(&mut context);
  assert_eq!(current.id().slot, previous.id().slot);
  assert_ne!(current.id().generation, previous.id().generation);

  let result = context.update(previous, |_| panic!("stale edit ran"));
  assert!(matches!(result, Err(UiError::InvalidHandle { .. })));
  assert!(context.remove(previous.id()).is_err());
  context
    .update(current, |control| {
      assert_eq!(control.value, 0.0);
      return Invalidation::Paint;
    })
    .unwrap();
}

/// A type mismatch created inside the crate cannot bypass the checked cast.
#[test]
fn even_a_matching_identity_requires_the_concrete_type() {
  let mut arena = Arena::new().unwrap();
  let heading = arena.insert(Heading::default());
  let forged = WidgetHandle::<Slider>::new(heading.id());
  let result = arena.update(forged, |_| panic!("mismatched edit ran"));
  assert!(matches!(result, Err(UiError::InvalidHandle { .. })));
  arena.remove(heading.id()).unwrap();
}

/// A slot is retired after its last valid generation, without wrapping.
#[test]
fn last_generation_retires_the_slot() {
  let mut arena = Arena::new().unwrap();
  let first = arena.insert(Slider::default()).id();
  arena.slots[first.slot].generation = u64::MAX - 1;
  arena
    .remove(WidgetId {
      generation: u64::MAX - 1,
      ..first
    })
    .unwrap();
  let last = arena.insert(Slider::default());
  assert_eq!(last.id().slot, first.slot);
  assert_eq!(last.id().generation, u64::MAX);
  arena.remove(last.id()).unwrap();

  let next = arena.insert(Slider::default());
  assert_ne!(next.id().slot, first.slot);
  assert!(arena.remove(first).is_err());
  assert!(arena.remove(last.id()).is_err());
  arena.remove(next.id()).unwrap();
}

/// A failed build publishes no widget. A second mount cannot replace a root.
#[test]
fn mounting_is_atomic_and_checks_occupancy_before_building() {
  let mut context = UiContext::builder().build().unwrap();
  let error = UiError::InvalidLayout {
    field: "width",
    value: -1.0,
  };
  let failed = context.mount_with::<Heading, ()>(|_| Err(error));
  assert_eq!(failed.unwrap_err(), error);

  let (heading, name) = context
    .mount_with(|_| Ok((Heading::default(), "Audio")))
    .unwrap();
  assert_eq!(name, "Audio");
  let occupied = context.mount_with::<Slider, ()>(|_| panic!("root replaced"));
  assert!(matches!(occupied, Err(UiError::InvalidTree { .. })));
  assert!(occupied.unwrap_err().to_string().contains("remove"));
  context.remove(heading.id()).unwrap();
}

/// A paint edit cannot discard outstanding layout work.
#[test]
fn invalidation_accumulates_for_each_live_widget() {
  let mut arena = Arena::new().unwrap();
  let handle = arena.insert(Slider::default());
  let slot = handle.id().slot;
  arena.update(handle, |_| Invalidation::Paint).unwrap();
  let entry = arena.slots[slot].entry.as_mut().unwrap();
  assert_eq!(entry.invalidation.take(), Some(Invalidation::Layout));

  arena.update(handle, |_| Invalidation::Paint).unwrap();
  assert_eq!(
    arena.slots[slot].entry.as_ref().unwrap().invalidation,
    Some(Invalidation::Paint)
  );
  arena.update(handle, |_| Invalidation::Layout).unwrap();
  assert_eq!(
    arena.slots[slot].entry.as_ref().unwrap().invalidation,
    Some(Invalidation::Layout)
  );
}
