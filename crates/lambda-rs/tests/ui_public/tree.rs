//! Application-facing changes to a live settings menu.

use super::*;

/// The selector takes Volume's place. Moving Volume out of the old column
/// keeps the original typed handle and value live after that column drops.
///
/// # Panics
/// Fails if an edit changes the wrong widget or expires a surviving handle.
#[test]
fn volume_survives_moving_and_removing_its_previous_parent() {
  let mut interface = UiContext::builder().build().unwrap();
  let (menu, (audio, volume)) = interface
    .mount_with(|builder| {
      let volume = builder.create(Slider::default())?;
      let audio = builder.create(
        Column::new()
          .with_child(Heading::default())
          .with_child(volume.id()),
      )?;
      return Ok((Row::new().with_child(audio.id()), (audio, volume)));
    })
    .unwrap();

  let selector = interface
    .insert_before(volume.id(), Heading::default())
    .unwrap();
  interface
    .update(volume, |control| {
      control.value = 0.75;
      return Invalidation::Paint;
    })
    .unwrap();

  let devices = interface.add_child(menu.id(), Column::new()).unwrap();
  interface.move_child(volume.id(), devices.id(), 0).unwrap();
  interface.remove(audio.id()).unwrap();

  assert!(matches!(
    interface.update(selector, |_| panic!("removed selector")),
    Err(UiError::InvalidHandle { .. })
  ));
  interface
    .update(volume, |control| {
      assert_eq!(control.value, 0.75);
      control.value = 0.5;
      return Invalidation::Paint;
    })
    .unwrap();

  interface.set_visible(devices.id(), false).unwrap();
  interface.set_enabled(devices.id(), false).unwrap();
  interface.set_visible(devices.id(), true).unwrap();
  interface.set_enabled(devices.id(), true).unwrap();

  interface.remove(menu.id()).unwrap();
  assert!(interface.remove(volume.id()).is_err());
  interface.mount_with(|_| Ok((Column::new(), ()))).unwrap();
}

/// Root placement, foreign references and cycles must fail without
/// detaching siblings or changing either context.
///
/// # Panics
/// Fails if an invalid operation succeeds or a valid retry fails.
#[test]
fn invalid_edits_leave_both_owners_usable() {
  let mut interface = UiContext::builder().build().unwrap();
  let mut other = UiContext::builder().build().unwrap();
  let (root, ()) = interface.mount_with(|_| Ok((Row::new(), ()))).unwrap();
  let (foreign, ()) = other.mount_with(|_| Ok((Row::new(), ()))).unwrap();
  let column = interface.add_child(root.id(), Column::new()).unwrap();
  let row = interface
    .add_child(column.id(), Row::new().with_child(Heading::default()))
    .unwrap();

  for result in [
    interface
      .insert_before(root.id(), Slider::default())
      .map(|_| ()),
    interface.move_child(root.id(), column.id(), 0),
    interface.move_child(column.id(), row.id(), 0),
    interface.move_child(column.id(), root.id(), 1),
    interface.move_child(row.id(), row.id(), 0),
  ] {
    assert!(matches!(result, Err(UiError::InvalidTree { .. })));
  }

  for result in [
    interface.set_visible(foreign.id(), false),
    interface.set_enabled(foreign.id(), false),
    interface.move_child(row.id(), foreign.id(), 0),
    interface.add_child(foreign.id(), Column::new()).map(|_| ()),
    interface
      .insert_before(foreign.id(), Heading::default())
      .map(|_| ()),
    interface
      .add_child(root.id(), Column::new().with_child(row.id()))
      .map(|_| ()),
  ] {
    assert!(matches!(result, Err(UiError::InvalidHandle { .. })));
  }

  interface.move_child(row.id(), root.id(), 1).unwrap();
  interface.remove(column.id()).unwrap();
  interface.remove(row.id()).unwrap();
  other.remove(foreign.id()).unwrap();
}
