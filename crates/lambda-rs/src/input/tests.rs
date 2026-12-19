//! Unit tests for input registration and state transitions.
//!
//! These focused cases run inside the library crate and cover individual
//! validation rules, held values, frame transitions, digital axes, and
//! required event categories. The external `input_public` integration tests
//! exercise complete input sequences using only the exported API.

use std::time::Instant;

use super::*;
use crate::events::{
  Events,
  Key,
  Mouse,
};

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

/// Constructs an event for a simulated physical binding transition.
///
/// # Arguments
/// - `binding`: Key or button to press or release.
/// - `pressed`: True for a press, false for a release.
///
/// # Returns
/// A keyboard or mouse event with deterministic fixture data and the
/// current timestamp.
fn transition(binding: InputBinding, pressed: bool) -> Events {
  let issued_at = Instant::now();

  return match binding {
    InputBinding::Key(key) => {
      let virtual_key = Some(key);
      let event = if pressed {
        Key::Pressed {
          scan_code: 0,
          virtual_key,
        }
      } else {
        Key::Released {
          scan_code: 0,
          virtual_key,
        }
      };

      Events::Keyboard { event, issued_at }
    }

    InputBinding::MouseButton(button) => {
      let event = if pressed {
        Mouse::Pressed {
          x: 1.0,
          y: 2.0,
          button,
          device_id: 0,
        }
      } else {
        Mouse::Released {
          x: 1.0,
          y: 2.0,
          button,
          device_id: 0,
        }
      };

      Events::Mouse { event, issued_at }
    }
  };
}

/// Configures Space and the left mouse button for one selection action.
///
/// # Returns
/// A neutral input state containing the `select` action.
///
/// # Panics
/// Panics if this fixed test registration is rejected.
fn selection_state() -> InputState {
  let mut map = InputMap::new();
  map.add_action("select", &[SPACE, LEFT_BUTTON]).unwrap();

  return InputState::new(map);
}

/// Extra presses and releases cannot change the number of active bindings.
#[test]
fn input_held_tracks_each_binding_once() {
  let mut state = selection_state();
  assert!(!state.is_action_held("select"));

  for (binding, pressed, expected) in [
    (SPACE, false, false),
    (SPACE, true, true),
    (SPACE, true, true),
    (LEFT_BUTTON, true, true),
    (SPACE, false, true),
    (SPACE, false, true),
    (LEFT_BUTTON, false, false),
  ] {
    state.process_event(&transition(binding, pressed));

    assert_eq!(state.is_action_held("select"), expected);
    assert!(!state.is_action_held("unknown"));
  }
}

/// Unidentified and unrelated events cannot activate a mapped control.
#[test]
fn input_held_ignores_unrelated_events() {
  let mut state = selection_state();
  let issued_at = Instant::now();

  for event in [
    transition(InputBinding::Key(VirtualKey::KeyS), true),
    Events::Keyboard {
      event: Key::Pressed {
        scan_code: 0,
        virtual_key: None,
      },
      issued_at,
    },
    Events::Keyboard {
      event: Key::ModifierPressed {
        modifier: 0,
        virtual_key: VirtualKey::Space,
      },
      issued_at,
    },
    Events::Mouse {
      event: Mouse::Scrolled { device_id: 0 },
      issued_at,
    },
    Events::Window {
      event: crate::events::WindowEvent::Close,
      issued_at,
    },
  ] {
    state.process_event(&event);

    assert!(!state.is_action_held("select"));
  }
}

/// Reads the selection state twice to verify that queries preserve edges.
///
/// # Arguments
/// - `state`: Configured input state to inspect.
/// - `held`: Expected held value of the `select` action.
/// - `pressed`: Expected press transition in the current frame.
/// - `released`: Expected release transition in the current frame.
///
/// # Panics
/// Panics if either read differs from the expected values.
fn assert_selection(
  state: &InputState,
  held: bool,
  pressed: bool,
  released: bool,
) {
  for _ in 0..2 {
    assert_eq!(state.is_action_held("select"), held);
    assert_eq!(state.is_action_just_pressed("select"), pressed);
    assert_eq!(state.is_action_just_released("select"), released);
  }
}

/// Replays the multi-binding transitions in the input specification.
#[test]
fn input_edges_latch_only_changes_to_the_whole_action() {
  let mut state = selection_state();

  state.process_event(&transition(SPACE, true));
  state.process_event(&transition(SPACE, true));
  assert_selection(&state, true, true, false);

  state.end_frame();
  state.process_event(&transition(LEFT_BUTTON, true));
  assert_selection(&state, true, false, false);

  state.process_event(&transition(SPACE, false));
  assert_selection(&state, true, false, false);

  state.process_event(&transition(LEFT_BUTTON, false));
  assert_selection(&state, false, false, true);

  state.end_frame();
  state.process_event(&transition(SPACE, true));
  state.process_event(&transition(SPACE, false));
  assert_selection(&state, false, true, true);

  state.end_frame();
  assert_selection(&state, false, false, false);
}

/// A full reset clears held inputs and edges but keeps the configuration.
#[test]
fn input_edges_survive_reactivation_until_frame_end_or_reset() {
  let mut state = selection_state();

  for pressed in [true, false, true] {
    state.process_event(&transition(SPACE, pressed));
  }

  assert_selection(&state, true, true, true);
  assert!(!state.is_action_just_pressed("unknown"));
  assert!(!state.is_action_just_released("unknown"));

  state.end_frame();
  assert_selection(&state, true, false, false);

  state.reset();
  assert_selection(&state, false, false, false);

  state.process_event(&transition(SPACE, true));
  assert_selection(&state, true, true, false);

  state.reset();
  assert_selection(&state, false, false, false);
}

/// Each side contributes at most once and opposing directions cancel.
#[test]
fn input_axis_value_follows_the_current_held_set() {
  let right = InputBinding::Key(VirtualKey::KeyD);
  let alternate = InputBinding::Key(VirtualKey::ArrowRight);
  let left = InputBinding::Key(VirtualKey::KeyA);

  let mut map = InputMap::new();

  map
    .add_axis("horizontal", &[right, alternate], &[left])
    .unwrap();
  map.add_action("right", &[right]).unwrap();

  let mut state = InputState::new(map);

  for (binding, pressed, expected) in [
    (right, true, 1.0),
    (alternate, true, 1.0),
    (left, true, 0.0),
    (right, false, 0.0),
    (alternate, false, -1.0),
    (left, false, 0.0),
  ] {
    state.process_event(&transition(binding, pressed));

    assert_eq!(state.get_axis("horizontal"), expected);
    assert_eq!(state.get_axis("unknown"), 0.0);

    if binding == right {
      assert_eq!(state.is_action_held("right"), pressed);
    }

    state.end_frame();
    assert_eq!(state.get_axis("horizontal"), expected);
  }
}

/// Axis-only bindings share the same reset lifecycle as actions.
#[test]
fn input_axis_value_resets_one_sided_mouse_bindings() {
  let mut map = InputMap::new();
  map.add_axis("zoom", &[], &[LEFT_BUTTON]).unwrap();

  let mut state = InputState::new(map);
  state.process_event(&transition(LEFT_BUTTON, true));
  assert_eq!(state.get_axis("zoom"), -1.0);

  state.reset();
  assert_eq!(state.get_axis("zoom"), 0.0);
}

/// Both axis sides contribute, including bindings absent from actions.
#[test]
fn input_required_mask_includes_each_distinct_category() {
  use crate::events::EventMask;

  assert_eq!(InputState::default().required_event_mask(), EventMask::NONE);

  for (binding, expected) in [
    (SPACE, EventMask::KEYBOARD),
    (LEFT_BUTTON, EventMask::MOUSE),
  ] {
    let mut map = InputMap::new();
    map.add_action("select", &[binding]).unwrap();
    assert_eq!(InputState::new(map).required_event_mask(), expected);
  }

  let mixed = EventMask::KEYBOARD | EventMask::MOUSE;
  assert_eq!(selection_state().required_event_mask(), mixed);

  let mut map = InputMap::new();
  map.add_axis("move", &[SPACE], &[LEFT_BUTTON]).unwrap();

  let mut state = InputState::new(map);
  assert_eq!(state.required_event_mask(), mixed);

  state.reset();
  assert_eq!(state.required_event_mask(), mixed);
}
