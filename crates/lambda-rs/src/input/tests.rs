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
