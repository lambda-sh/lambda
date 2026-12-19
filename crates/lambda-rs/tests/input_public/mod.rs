//! Exercise input mapping entirely through Lambda's public API.
//!
//! This integration test module is compiled outside the library crate. It
//! checks independent maps and compares bounded event sequences against a
//! separate reference model. The library's `input::tests` module contains
//! focused cases for validation and individual input rules.

use std::time::Instant;

use lambda::{
  events::{
    Button,
    Events,
    Key,
    Mouse,
    VirtualKey,
  },
  input::{
    InputBinding,
    InputMap,
    InputState,
  },
};

use self::Operation::*;

const SPACE: InputBinding = InputBinding::Key(VirtualKey::Space);
const LEFT: InputBinding = InputBinding::MouseButton(Button::Left);

/// One operation in the standalone input stream supplied to the model.
#[derive(Clone, Copy, Debug)]
enum Operation {
  /// Space key transition. True is a press and false is a release.
  Space(bool),
  /// Left mouse button transition. True is a press and false is a release.
  Left(bool),
  /// Advance the frame while preserving held inputs.
  EndFrame,
  /// Reset held inputs and pending transitions.
  Reset,
}

impl Operation {
  /// Delivers a Lambda event or advances the standalone state lifecycle.
  ///
  /// # Arguments
  /// - `state`: Public input state receiving the operation.
  ///
  /// # Returns
  /// Returns unit after processing the event, ending the frame or resetting
  /// the state.
  fn apply(self, state: &mut InputState) {
    let issued_at = Instant::now();

    let event = match self {
      Space(pressed) => {
        let virtual_key = Some(VirtualKey::Space);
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

      Left(pressed) => {
        let event = if pressed {
          Mouse::Pressed {
            button: Button::Left,
            device_id: 0,
            x: 8.5,
            y: 4.0,
          }
        } else {
          Mouse::Released {
            button: Button::Left,
            device_id: 0,
            x: 10.0,
            y: 2.0,
          }
        };

        Events::Mouse { event, issued_at }
      }

      EndFrame => return state.end_frame(),
      Reset => return state.reset(),
    };

    state.process_event(&event);
  }
}

/// Builds an independent state with the common action and axis names.
///
/// # Arguments
/// - `bindings`: Inputs that activate the `select` action.
/// - `positive`: Input that contributes positively to `horizontal`.
/// - `negative`: Input that contributes negatively to `horizontal`.
///
/// # Returns
/// A neutral state with the supplied bindings in its own configuration.
///
/// # Panics
/// Panics if the supplied test configuration fails registration.
fn controls(
  bindings: &[InputBinding],
  positive: InputBinding,
  negative: InputBinding,
) -> InputState {
  let mut map = InputMap::new();

  map
    .add_action("select", bindings)
    .unwrap()
    .add_axis("horizontal", &[positive], &[negative])
    .unwrap();

  return InputState::new(map);
}

/// Reads the configured action and axis as one observable snapshot.
///
/// # Arguments
/// - `state`: Public input state to query.
///
/// # Returns
/// A tuple containing the `select` held, just-pressed and just-released
/// flags, followed by the `horizontal` axis value.
fn read(state: &InputState) -> (bool, bool, bool, f32) {
  return (
    state.is_action_held("select"),
    state.is_action_just_pressed("select"),
    state.is_action_just_released("select"),
    state.get_axis("horizontal"),
  );
}

/// Replay the action table with a second map that selects only on a click
/// and assigns the opposite sign to each binding.
#[test]
fn independent_maps_follow_the_same_stream() {
  let mut either = controls(&[SPACE, LEFT], SPACE, LEFT);
  let mut mouse = controls(&[LEFT], LEFT, SPACE);

  let idle = (false, false, false, 0.0);
  let press = (true, true, false, 1.0);
  let held = (true, false, false, 1.0);
  let negative = (false, false, false, -1.0);
  let release = (false, false, true, 0.0);
  let tap = (false, true, true, 0.0);

  for (operation, first, second) in [
    (Space(true), press, negative),
    (Space(true), press, negative),
    (EndFrame, held, negative),
    (
      Left(true),
      (true, false, false, 0.0),
      (true, true, false, 0.0),
    ),
    (Space(false), (true, false, false, -1.0), press),
    // Only the mouse-only action began and ended within this frame.
    (Left(false), release, tap),
    (EndFrame, idle, idle),
    (Space(true), press, negative),
    (Space(false), tap, idle),
    (EndFrame, idle, idle),
    (Left(true), (true, true, false, -1.0), press),
    (Reset, idle, idle),
  ] {
    operation.apply(&mut either);
    operation.apply(&mut mouse);

    assert_eq!(read(&either), first, "{operation:?}");
    assert_eq!(read(&mouse), second, "{operation:?}");
  }
}

/// Enumerate all four-operation streams. Checking every prefix covers all
/// shorter streams, including repeated transitions and partial frames.
#[test]
fn all_short_sequences_match_the_two_button_model() {
  let operations = [
    Space(true),
    Space(false),
    Left(true),
    Left(false),
    EndFrame,
    Reset,
  ];

  for mut sequence in 0..operations.len().pow(4) {
    let mut state = controls(&[SPACE, LEFT], SPACE, LEFT);
    let mut space = false;
    let mut left = false;
    let mut pressed = false;
    let mut released = false;
    let mut prefix = Vec::new();

    assert_eq!(read(&state), (false, false, false, 0.0));

    for _ in 0..4 {
      let operation = operations[sequence % operations.len()];
      sequence /= operations.len();
      prefix.push(operation);

      operation.apply(&mut state);

      // Recompute from physical switches, independently of binding counts.
      let before = space || left;

      match operation {
        Space(down) => space = down,
        Left(down) => left = down,
        EndFrame | Reset => {
          pressed = false;
          released = false;

          if matches!(operation, Reset) {
            space = false;
            left = false;
          }
        }
      }

      let held = space || left;

      if !matches!(operation, Reset) && before != held {
        if held {
          pressed = true;
        } else {
          released = true;
        }
      }

      let axis = (space as i8 - left as i8) as f32;
      let expected = (held, pressed, released, axis);

      for _ in 0..2 {
        assert_eq!(read(&state), expected, "{prefix:?}");
      }
    }
  }
}
