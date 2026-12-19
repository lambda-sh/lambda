//! Contract tests for named digital controls.
use super::*;

const SPACE: InputBinding = InputBinding::Key(VirtualKey::Space);
const LEFT_BUTTON: InputBinding = InputBinding::MouseButton(Button::Left);

/// Registration owns its definition and preserves the first binding order.
#[test]
fn input_action_registration_keeps_distinct_bindings_and_exact_names() {
  let mut map = InputMap::new();
  map
    .add_action("select", &[SPACE, LEFT_BUTTON, SPACE])
    .unwrap()
    .add_action("Select", &[SPACE])
    .unwrap();
  assert_eq!(map.action("select").unwrap().bindings, [SPACE, LEFT_BUTTON]);
  assert_eq!(map.action("Select").unwrap().bindings, [SPACE]);
  assert!(map.action("SELECT").is_none());
}

/// Errors follow validation order and leave the map ready for a retry.
#[test]
fn input_action_registration_is_atomic() {
  let mut map = InputMap::new();
  let kind = InputKind::Action;
  for blank in ["", "  \t"] {
    assert_eq!(
      map.add_action(blank, &[]).unwrap_err(),
      InputMapError::BlankName {
        name: blank.into(),
        kind
      }
    );
  }
  assert_eq!(
    map.add_action("jump", &[]).unwrap_err(),
    InputMapError::EmptyBindings {
      name: "jump".into(),
      kind
    }
  );
  map.add_action("jump", &[SPACE]).unwrap();
  assert_eq!(
    map.add_action("jump", &[]).unwrap_err(),
    InputMapError::DuplicateName {
      name: "jump".into(),
      kind
    }
  );
  assert_eq!(map.action("jump").unwrap().bindings, [SPACE]);
}

/// Actions and axes have separate namespaces and permit one-sided input.
#[test]
fn input_axis_registration_accepts_independent_names_and_one_side() {
  let mut map = InputMap::new();
  map
    .add_action("move", &[SPACE])
    .unwrap()
    .add_axis("move", &[SPACE, SPACE], &[])
    .unwrap()
    .add_axis("Move", &[], &[LEFT_BUTTON, LEFT_BUTTON])
    .unwrap();
  assert_eq!(map.axis("move").unwrap().positive, [SPACE]);
  assert_eq!(map.axis("Move").unwrap().negative, [LEFT_BUTTON]);
  assert!(map.action("move").is_some());
  assert!(map.axis("unknown").is_none());
}

/// Conflicts report the first negative match and leave the name available.
#[test]
fn input_axis_registration_rejects_invalid_definitions_in_order() {
  let mut map = InputMap::new();
  let kind = InputKind::Axis;
  let name = String::from("move");
  assert_eq!(
    map.add_axis(" ", &[], &[]).unwrap_err(),
    InputMapError::BlankName {
      name: " ".into(),
      kind
    }
  );
  assert_eq!(
    map.add_axis(&name, &[], &[]).unwrap_err(),
    InputMapError::EmptyBindings {
      name: name.clone(),
      kind
    }
  );
  assert_eq!(
    map
      .add_axis(&name, &[SPACE, LEFT_BUTTON], &[LEFT_BUTTON, SPACE])
      .unwrap_err(),
    InputMapError::ConflictingBinding {
      name: name.clone(),
      kind,
      binding: LEFT_BUTTON
    }
  );
  map.add_axis(&name, &[SPACE], &[LEFT_BUTTON]).unwrap();
  assert_eq!(
    map.add_axis(&name, &[], &[]).unwrap_err(),
    InputMapError::DuplicateName { name, kind }
  );
  assert_eq!(map.axis("move").unwrap().negative, [LEFT_BUTTON]);
}
