//! Construction through public handles and owned descriptions.

use super::*;

/// The application keeps typed handles to both the root and Volume while
/// the context owns the heading, nested row and slider.
///
/// # Panics
/// Fails if a valid mount or typed edit is rejected or loses state.
#[test]
fn settings_menu_returns_typed_handles() {
  let mut interface = UiContext::builder().build().unwrap();
  let (menu, volume): (WidgetHandle<Column>, WidgetHandle<Slider>) = interface
    .mount_with(|builder| {
      let volume = builder.create(Slider::default())?;
      let menu = Column::new()
        .with_padding(24.0)
        .with_spacing(12.0)
        .with_child(Heading::default())
        .with_child(Row::new().with_child(volume.id()));
      return Ok((menu, volume));
    })
    .unwrap();

  interface
    .update(volume, |control| {
      control.value = 0.75;
      return Invalidation::Paint;
    })
    .unwrap();

  let occupied = interface.mount_with::<Row, ()>(|_| panic!("second build"));
  assert!(matches!(occupied, Err(UiError::InvalidTree { .. })));

  interface
    .update(volume, |control| {
      assert_eq!(control.value, 0.75);
      return Invalidation::Paint;
    })
    .unwrap();

  interface.remove(menu.id()).unwrap();
  assert!(matches!(
    interface.update(volume, |_| panic!("removed slider")),
    Err(UiError::InvalidHandle { .. })
  ));
}

/// A foreign child invalidates every new handle without affecting its
/// owner. A retry must reject escaped IDs even if their slots are reused.
///
/// # Panics
/// Fails if an invalid reference attaches or either owner loses a live root.
#[test]
fn failed_references_expire_only_the_provisional_widgets() {
  let mut first = UiContext::builder().build().unwrap();
  let mut second = UiContext::builder().build().unwrap();
  let (foreign, ()) =
    first.mount_with(|_| Ok((Heading::default(), ()))).unwrap();

  let mut escaped = None;
  let failed = second.mount_with(|builder| {
    let volume = builder.create(Slider::default())?;
    escaped = Some(volume);
    return Ok((
      Row::new().with_child(volume.id()).with_child(foreign.id()),
      (),
    ));
  });
  assert!(
    matches!(failed, Err(UiError::InvalidHandle { identity, .. })
    if identity == foreign.id())
  );

  let stale = escaped.unwrap();
  let retry =
    second.mount_with(|_| Ok((Row::new().with_child(stale.id()), ())));
  assert!(matches!(retry, Err(UiError::InvalidHandle { .. })));

  let (current, ()) =
    second.mount_with(|_| Ok((Slider::default(), ()))).unwrap();
  assert!(matches!(
    second.update(stale, |_| panic!("stale edit")),
    Err(UiError::InvalidHandle { .. })
  ));

  second.remove(current.id()).unwrap();
  first.remove(foreign.id()).unwrap();
}

/// An edit to a mounted container cannot replace its children or install
/// invalid settings. Bounds and the slider survive rejection and unwinding.
///
/// # Panics
/// Fails if a rejected edit changes the container or a live child.
#[test]
fn typed_updates_cannot_bypass_construction() {
  let mut interface = UiContext::builder().build().unwrap();
  let (menu, volume) = interface
    .mount_with(|builder| {
      let volume = builder.create(Slider::default())?;
      return Ok((Column::new().with_child(volume.id()), volume));
    })
    .unwrap();

  let bounds = Rect::new(2.0, 4.0, 100.0, 80.0).unwrap();
  interface
    .update(menu, |column| {
      column.set_bounds(bounds);
      return Invalidation::Layout;
    })
    .unwrap();

  let invalid = interface.update(menu, |column| {
    *column = Column::new().with_spacing(-2.0);
    return Invalidation::Layout;
  });
  assert!(matches!(invalid, Err(UiError::InvalidLayout { .. })));

  let duplicate = interface.update(menu, |column| {
    *column = Column::new().with_child(volume.id());
    return Invalidation::Layout;
  });
  assert!(matches!(duplicate, Err(UiError::InvalidTree { .. })));

  let interrupted =
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      interface.update(menu, |column| {
        *column = Column::new().with_spacing(-1.0).with_child(Row::new());
        panic!("interrupted container update");
      })
    }));
  assert!(interrupted.is_err());

  interface
    .update(menu, |column| {
      assert_eq!(column.bounds(), bounds);
      return Invalidation::Paint;
    })
    .unwrap();
  interface.remove(volume.id()).unwrap();
}
