//! Owner, allocation and type checks, including private failure paths.

use super::*;
use crate::ui::{
  test_widgets::{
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

/// Copying and cloning a handle preserve the identity of the live widget.
///
/// The slider implements neither `Copy` nor `Clone`. Both assignment and
/// an explicit clone must preserve the ID. The copy must report that ID
/// in its debug output and the clone must see edits made through the
/// original handle.
#[test]
fn copied_handles_update_the_same_root() {
  let mut context = UiContext::builder().build().unwrap();
  let volume = mount_volume(&mut context);
  let copy = volume;

  #[expect(
    clippy::clone_on_copy,
    reason = "Exercise the handle's Clone implementation on a non-Clone widget."
  )]
  let cloned = volume.clone();

  assert_eq!(copy.id(), volume.id());
  assert_eq!(cloned.id(), volume.id());
  assert!(format!("{copy:?}").contains(&format!("{:?}", volume.id())));

  context
    .update(volume, |control| {
      control.value = 0.75;
      return Invalidation::Paint;
    })
    .unwrap();

  context
    .update(cloned, |control| {
      assert_eq!(control.value, 0.75);
      return Invalidation::Layout;
    })
    .unwrap();
}

/// Matching slot numbers and generations cannot grant cross-context access.
///
/// Both contexts mount a slider in the same slot. The second context
/// must reject a foreign edit before invoking its closure and identify
/// the operation and offending ID. A foreign removal must also fail,
/// leaving each owner able to remove its own slider.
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

/// Reusing a slot must leave both the old handle and its ID invalid.
///
/// A second removal fails while the slot is vacant. Mounting another
/// slider reuses the slot with a new generation. The stale handle cannot
/// run an edit and its ID cannot remove the replacement, which must
/// still have its initial value.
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

/// A valid ID alone cannot authorize an edit through the wrong widget type.
///
/// Construct a slider handle from a live heading's ID using the private
/// constructor. The type check must reject the edit before the callback
/// runs and leave the heading available for removal.
#[test]
fn even_a_matching_identity_requires_the_concrete_type() {
  let mut arena = Arena::new().unwrap();
  let heading = arena.insert(Heading::default());
  let forged = WidgetHandle::<Slider>::new(heading.id());

  let result = arena.update_widget(forged, |_| panic!("mismatched edit ran"));

  assert!(matches!(result, Err(UiError::InvalidHandle { .. })));
  arena.remove(heading.id()).unwrap();
}

/// A slot can reach its final generation exactly once.
///
/// Start one generation below the limit to exercise both paths. The
/// first removal permits one last reuse. The next removal must retire
/// the slot so a new allocation uses a different index and both earlier
/// IDs remain invalid.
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

/// A mount either installs one root or leaves the previous state intact.
///
/// A failed closure must return its original error and leave room for a
/// successful mount that returns the caller's extra value. Once occupied,
/// the context must reject another mount before running its closure,
/// explain how to replace the root and keep the first handle valid.
///
/// # Panics
/// Fails if an error changes, a second closure runs or the root expires.
#[test]
fn mounting_is_atomic_and_checks_occupancy_before_building() {
  let mut context = UiContext::builder().build().unwrap();
  let error = UiError::invalid_layout("width", -1.0);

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

/// A widget keeps the strongest pending invalidation across edits.
///
/// A fresh slider needs layout even after a paint edit. Taking that
/// request simulates completion of layout. A subsequent paint edit must
/// then request only paint, and a later size change must upgrade it to
/// layout again.
#[test]
fn invalidation_accumulates_for_each_live_widget() {
  let mut arena = Arena::new().unwrap();
  let handle = arena.insert(Slider::default());
  let slot = handle.id().slot;

  arena
    .update_widget(handle, |_| Invalidation::Paint)
    .unwrap();
  let entry = arena.slots[slot].entry.as_mut().unwrap();
  assert_eq!(entry.invalidation.take(), Some(Invalidation::Layout));

  arena
    .update_widget(handle, |_| Invalidation::Paint)
    .unwrap();
  assert_eq!(
    arena.slots[slot].entry.as_ref().unwrap().invalidation,
    Some(Invalidation::Paint)
  );

  arena
    .update_widget(handle, |_| Invalidation::Layout)
    .unwrap();
  assert_eq!(
    arena.slots[slot].entry.as_ref().unwrap().invalidation,
    Some(Invalidation::Layout)
  );
}
