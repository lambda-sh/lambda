//! Live controls compiled from the component's immutable bindings.

use std::collections::HashMap;

use super::{
  InputBinding,
  InputMap,
};
use crate::events::{
  EventMask,
  Events,
  Key,
  Mouse,
};

/// Tracks one physical input shared by every action and axis that uses it.
///
/// A repeated press or release leaves this state unchanged. Actions use
/// the stored indices to update only the mappings affected by a transition.
#[derive(Debug, Default)]
struct BindingState {
  /// Whether the key or mouse button is currently down.
  held: bool,

  /// Indices into `InputState::actions` for every action using this binding.
  /// Axis-only bindings leave this list empty.
  actions: Vec<usize>,
}

/// Tracks the combined state of all bindings for one named action.
///
/// An action is held while at least one of its bindings is down. Both
/// transition flags can be set during the same frame.
#[derive(Debug, Default)]
struct ActionState {
  /// Number of distinct bindings currently held. Zero means the action
  /// is idle.
  active_bindings: usize,

  /// Whether the action changed from idle to held during this frame.
  just_pressed: bool,

  /// Whether the action changed from held to idle during this frame.
  just_released: bool,
}

/// Tracks the digital controls of one component or standalone event stream.
///
/// Construct a state from an [`InputMap`] to compile its named controls and
/// initialize every binding as released. The default state has an empty
/// configuration. Each state owns its configuration and progresses
/// independently, even when another state receives the same events.
///
/// Components can expose their state to the application runtime through
/// [`Component::input_state`](crate::component::Component::input_state).
/// Standalone consumers advance it with [`Self::process_event`],
/// [`Self::end_frame`] and [`Self::reset`]. Reads never consume transitions.
#[derive(Debug, Default)]
pub struct InputState {
  /// Combined event categories required by all configured actions and axes.
  /// Computed at construction for startup validation and subscriptions.
  required_mask: EventMask,

  /// State for each distinct key or mouse button in the map. Shared
  /// bindings have one held flag regardless of how many controls use them.
  bindings: HashMap<InputBinding, BindingState>,

  /// Maps case-sensitive action names to stable indices in `actions`.
  action_indices: HashMap<String, usize>,

  /// Held counts and frame transitions for registered actions. Indexed
  /// by `action_indices` and by the action lists in `bindings`.
  actions: Vec<ActionState>,

  /// Named digital axes stored as pairs of binding lists, positive at
  /// index zero and negative at index one. Queries resolve their held
  /// values through `bindings`.
  axes: HashMap<String, [Vec<InputBinding>; 2]>,
}

impl InputState {
  /// Compiles a map into neutral state with direct binding lookups.
  ///
  /// Builds the reverse binding-to-action index and determines which event
  /// categories the state needs. The configuration remains fixed for the
  /// lifetime of this state.
  ///
  /// # Arguments
  /// - `map`: Completed configuration consumed by this state.
  ///
  /// # Returns
  /// An independent state with all bindings released.
  pub fn new(map: InputMap) -> Self {
    let mut state = Self::default();

    for action in map.actions {
      let index = state.actions.len();
      state.action_indices.insert(action.name, index);
      state.actions.push(ActionState::default());

      for binding in action.bindings {
        state
          .bindings
          .entry(binding)
          .or_default()
          .actions
          .push(index);
      }
    }

    for axis in map.axes {
      for &binding in axis.positive.iter().chain(&axis.negative) {
        state.bindings.entry(binding).or_default();
      }

      state.axes.insert(axis.name, [axis.positive, axis.negative]);
    }

    for binding in state.bindings.keys() {
      state.required_mask |= match binding {
        InputBinding::Key(_) => EventMask::KEYBOARD,
        InputBinding::MouseButton(_) => EventMask::MOUSE,
      };
    }

    return state;
  }

  /// Returns the event categories required by the configured controls.
  ///
  /// # Returns
  /// The union of all action and axis categories, or `EventMask::NONE`
  /// for an empty map. Combine this with any additional raw subscriptions.
  pub fn required_event_mask(&self) -> EventMask {
    return self.required_mask;
  }

  /// Applies a key or mouse button transition in delivery order.
  ///
  /// Unknown keys, unbound inputs, unrelated events and repeated states
  /// have no effect. Each bound key or button contributes at most once.
  /// Standalone consumers should filter platform repeat events and stop
  /// applying input while their window is unfocused.
  ///
  /// # Arguments
  /// - `event`: The borrowed Lambda event to process.
  ///
  /// # Returns
  /// Returns unit after updating the affected controls in place.
  pub fn process_event(&mut self, event: &Events) {
    let (binding, pressed) = match event {
      Events::Keyboard { event, .. } => match event {
        Key::Pressed {
          virtual_key: Some(key),
          ..
        } => (InputBinding::Key(*key), true),
        Key::Released {
          virtual_key: Some(key),
          ..
        } => (InputBinding::Key(*key), false),
        _ => return,
      },

      Events::Mouse { event, .. } => match event {
        Mouse::Pressed { button, .. } => {
          (InputBinding::MouseButton(*button), true)
        }
        Mouse::Released { button, .. } => {
          (InputBinding::MouseButton(*button), false)
        }
        _ => return,
      },

      _ => return,
    };

    let Some(binding) = self.bindings.get_mut(&binding) else {
      return;
    };

    if binding.held == pressed {
      return;
    }

    binding.held = pressed;

    for &index in &binding.actions {
      let action = &mut self.actions[index];

      if pressed {
        action.just_pressed |= action.active_bindings == 0;
        action.active_bindings += 1;
      } else {
        action.active_bindings -= 1;
        action.just_released |= action.active_bindings == 0;
      }
    }
  }

  /// Resolves an action name without allocating during updates.
  ///
  /// # Arguments
  /// - `name`: Case-sensitive name of a configured action.
  ///
  /// # Returns
  /// The action's current state, or `None` if the name is unregistered.
  fn action(&self, name: &str) -> Option<&ActionState> {
    let index = *self.action_indices.get(name)?;

    return self.actions.get(index);
  }

  /// Checks whether any binding currently holds the given action.
  ///
  /// # Arguments
  /// - `name`: Case-sensitive action name.
  ///
  /// # Returns
  /// True while any binding is down. Unknown actions return false.
  pub fn is_action_held(&self, name: &str) -> bool {
    return self
      .action(name)
      .is_some_and(|action| action.active_bindings > 0);
  }

  /// Checks for a transition from idle to held in the current frame.
  ///
  /// The flag remains set until [`Self::end_frame`] or [`Self::reset`].
  ///
  /// # Arguments
  /// - `name`: Case-sensitive action name.
  ///
  /// # Returns
  /// True after the first binding goes down, even if released this frame.
  /// Unknown actions return false.
  pub fn is_action_just_pressed(&self, name: &str) -> bool {
    return self.action(name).is_some_and(|action| action.just_pressed);
  }

  /// Checks for a transition from held to idle in the current frame.
  ///
  /// The flag remains set until [`Self::end_frame`] or [`Self::reset`].
  ///
  /// # Arguments
  /// - `name`: Case-sensitive action name.
  ///
  /// # Returns
  /// True after the last binding goes up, even if pressed again this frame.
  /// Unknown actions return false.
  pub fn is_action_just_released(&self, name: &str) -> bool {
    return self.action(name).is_some_and(|action| action.just_released);
  }

  /// Reads the signed value of a digital axis.
  ///
  /// # Arguments
  /// - `name`: Case-sensitive axis name.
  ///
  /// # Returns
  /// `1.0` if only the positive side is held, `-1.0` if only the negative
  /// side is held, or `0.0` if both or neither side is held. Unknown axis
  /// names return `0.0`. Each side contributes at most once.
  pub fn get_axis(&self, name: &str) -> f32 {
    let Some([positive, negative]) = self.axes.get(name) else {
      return 0.0;
    };

    let held = |binding: &InputBinding| {
      return self.bindings.get(binding).is_some_and(|state| state.held);
    };

    let positive_active = positive.iter().any(held);
    let negative_active = negative.iter().any(held);

    return match (positive_active, negative_active) {
      (true, false) => 1.0,
      (false, true) => -1.0,
      _ => 0.0,
    };
  }

  /// Clears both transition flags while preserving held inputs.
  ///
  /// Call after consumers finish reading the current frame. The application
  /// runtime performs this automatically after all updates and renders.
  ///
  /// # Returns
  /// Returns unit after advancing this state to the next input frame.
  pub fn end_frame(&mut self) {
    for action in &mut self.actions {
      action.just_pressed = false;
      action.just_released = false;
    }
  }

  /// Clears held inputs and pending transitions without emitting releases.
  ///
  /// Use when input delivery can be interrupted, such as on focus loss.
  /// The next physical press is needed to activate a control again.
  ///
  /// # Returns
  /// Returns unit after restoring neutral state and retaining the map.
  pub fn reset(&mut self) {
    for binding in self.bindings.values_mut() {
      binding.held = false;
    }

    for action in &mut self.actions {
      *action = ActionState::default();
    }
  }
}
