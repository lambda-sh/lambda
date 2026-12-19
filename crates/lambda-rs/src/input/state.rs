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

/// Each binding transitions once, even when several controls share it.
#[derive(Debug, Default)]
struct BindingState {
  held: bool,
  actions: Vec<usize>,
}

/// Current count and transitions accumulated since the last frame.
#[derive(Debug, Default)]
struct ActionState {
  active_bindings: usize,
  just_pressed: bool,
  just_released: bool,
}

/// Tracks the digital controls of one component or standalone event stream.
#[derive(Debug, Default)]
pub struct InputState {
  required_mask: EventMask,

  bindings: HashMap<InputBinding, BindingState>,

  action_indices: HashMap<String, usize>,
  actions: Vec<ActionState>,

  axes: HashMap<String, [Vec<InputBinding>; 2]>,
}

impl InputState {
  /// Compiles a map into neutral state with direct binding lookups.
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
  ///
  /// # Arguments
  /// - `event`: The borrowed Lambda event to process.
  ///
  /// # Returns
  /// Updates the affected controls in place.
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
  /// Each active side contributes once. Opposing sides cancel, and an
  /// unknown or inactive axis returns zero.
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
  /// # Returns
  /// Advances this state to the next input frame in place.
  pub fn end_frame(&mut self) {
    for action in &mut self.actions {
      action.just_pressed = false;
      action.just_released = false;
    }
  }

  /// Clears held inputs and pending transitions without emitting releases.
  ///
  /// # Returns
  /// Restores neutral state and retains the original configuration.
  pub fn reset(&mut self) {
    for binding in self.bindings.values_mut() {
      binding.held = false;
    }

    for action in &mut self.actions {
      *action = ActionState::default();
    }
  }
}
