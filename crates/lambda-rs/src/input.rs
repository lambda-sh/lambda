//! Named digital controls for keyboard and mouse input.
//!
//! Enable the `input-mapping` feature on `lambda-rs`. Each component can use
//! its own bindings. A press on the first binding activates an action, and
//! releasing the last binding deactivates it.
//!
//! # Automatic component input
//!
//! Configure the state before startup. The runtime checks the event mask,
//! updates the state before raw callbacks, and clears transitions after
//! every component has finished updating and rendering. It resets the state
//! on focus loss. Components can still inspect individual clicks in
//! [`on_mouse_event`](crate::component::Component::on_mouse_event).
//!
//! ```rust
//! use lambda::{
//!   component::Component,
//!   events::{Button, EventMask, VirtualKey},
//!   input::{InputBinding, InputMap, InputMapError, InputState},
//!   runtimes::{application::ComponentResult, ApplicationRuntimeBuilder},
//! };
//! # use lambda::render::{command::RenderCommand, RenderContext};
//!
//! #[derive(Default)]
//! struct Player {
//!   input: InputState,
//!   position: f32,
//!   selections: u32,
//! }
//!
//! impl Component<ComponentResult, String> for Player {
//!   fn event_mask(&self) -> EventMask {
//!     return self.input.required_event_mask();
//!   }
//!
//!   fn input_state(&mut self) -> Option<&mut InputState> {
//!     return Some(&mut self.input);
//!   }
//!
//!   fn on_update(
//!     &mut self,
//!     elapsed: &std::time::Duration,
//!   ) -> Result<ComponentResult, String> {
//!     self.position += self.input.get_axis("move") * elapsed.as_secs_f32();
//!
//!     if self.input.is_action_just_pressed("select") {
//!       self.selections += 1;
//!     }
//!
//!     return Ok(ComponentResult::Success);
//!   }
//!
//! # fn on_attach(&mut self, _: &mut RenderContext)
//! #   -> Result<ComponentResult, String> {
//! #   return Ok(ComponentResult::Success);
//! # }
//!
//! # fn on_detach(&mut self, _: &mut RenderContext)
//! #   -> Result<ComponentResult, String> {
//! #   return Ok(ComponentResult::Success);
//! # }
//!
//! # fn on_render(&mut self, _: &mut RenderContext) -> Vec<RenderCommand> {
//! #   return Vec::new();
//! # }
//! }
//!
//! # fn main() -> Result<(), InputMapError> {
//! let mut map = InputMap::new();
//!
//! map.add_action("select", &[
//!   InputBinding::Key(VirtualKey::Space),
//!   InputBinding::MouseButton(Button::Left),
//! ])?;
//!
//! map.add_axis(
//!   "move",
//!   &[InputBinding::Key(VirtualKey::KeyD)],
//!   &[InputBinding::Key(VirtualKey::KeyA)],
//! )?;
//!
//! let input = InputState::new(map);
//! let categories = EventMask::KEYBOARD | EventMask::MOUSE;
//! assert_eq!(input.required_event_mask(), categories);
//!
//! let runtime = ApplicationRuntimeBuilder::new("Player")
//!   .with_component(move |builder, mut player: Player| {
//!     player.input = input;
//!
//!     return (builder, player);
//!   })
//!   .build();
//!
//! # Ok(())
//! # }
//! ```
//!
//! # Standalone input
//!
//! A custom runtime forwards events in order, filters platform repeats and
//! calls [`InputState::reset`] on focus loss. Resume forwarding on refocus.
//! A tap can set both transitions before the next update. Reads leave those
//! flags intact until [`InputState::end_frame`] or a reset.
//!
//! ```rust
//! use lambda::{
//!   events::{Events, Key, VirtualKey},
//!   input::{InputBinding, InputMap, InputMapError, InputState},
//! };
//! # fn main() -> Result<(), InputMapError> {
//! let mut map = InputMap::new();
//!
//! map.add_action("select", &[InputBinding::Key(VirtualKey::Space)])?;
//!
//! let mut input = InputState::new(map);
//! let virtual_key = Some(VirtualKey::Space);
//!
//! for event in [
//!   Key::Pressed { scan_code: 0, virtual_key },
//!   Key::Released { scan_code: 0, virtual_key },
//! ] {
//!   input.process_event(&Events::Keyboard {
//!     event,
//!     issued_at: std::time::Instant::now(),
//!   });
//! }
//!
//! assert!(!input.is_action_held("select"));
//! assert!(input.is_action_just_pressed("select"));
//! assert!(input.is_action_just_released("select"));
//!
//! input.end_frame();
//! assert!(!input.is_action_just_pressed("select"));
//! assert!(!input.is_action_just_released("select"));
//!
//! # Ok(())
//! # }
//! ```

mod state;

use std::{
  collections::HashSet,
  fmt,
};

pub use state::InputState;

use crate::events::{
  Button,
  VirtualKey,
};

/// A physical key or mouse button that can activate a control.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum InputBinding {
  /// A key identified by its physical position.
  Key(VirtualKey),

  /// A mouse button, including additional numbered buttons.
  MouseButton(Button),
}

/// A named action activated by any of its bindings.
#[derive(Debug)]
pub struct InputAction {
  /// Exact, case-sensitive name.
  pub name: String,

  /// Distinct bindings in registration order.
  pub bindings: Vec<InputBinding>,
}

/// A digital axis with independent positive and negative bindings.
#[derive(Debug)]
pub struct InputAxis {
  /// Exact, case-sensitive name.
  pub name: String,

  /// Bindings contributing positive movement.
  pub positive: Vec<InputBinding>,

  /// Bindings contributing negative movement.
  pub negative: Vec<InputBinding>,
}

/// The namespace of a control being registered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputKind {
  /// A Boolean action.
  Action,

  /// A signed digital axis.
  Axis,
}

/// A rejected control definition. Earlier registrations remain valid.
#[derive(Debug, Eq, PartialEq)]
pub enum InputMapError {
  /// The name is empty or contains only whitespace.
  BlankName { name: String, kind: InputKind },

  /// A control of the same kind already uses this exact name.
  DuplicateName { name: String, kind: InputKind },

  /// The control has no bindings.
  EmptyBindings { name: String, kind: InputKind },

  /// The same input occurs on both sides of an axis.
  ConflictingBinding {
    name: String,
    kind: InputKind,
    binding: InputBinding,
  },
}

impl fmt::Display for InputMapError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    return match self {
      Self::BlankName { name, kind } => {
        write!(formatter, "{kind:?} name {name:?} must contain text")
      }

      Self::DuplicateName { name, kind } => {
        write!(formatter, "{kind:?} {name:?} is already registered")
      }

      Self::ConflictingBinding {
        name,
        kind,
        binding,
      } => {
        write!(
          formatter,
          "{kind:?} {name:?} uses {binding:?} on both sides"
        )
      }

      Self::EmptyBindings { name, kind } => {
        write!(formatter, "{kind:?} {name:?} needs at least one binding")
      }
    };
  }
}

impl std::error::Error for InputMapError {}

/// An owned collection of named input definitions.
#[derive(Debug, Default)]
pub struct InputMap {
  actions: Vec<InputAction>,
  axes: Vec<InputAxis>,
}

/// Checks registration errors in order before modifying either namespace.
fn validate_control(
  name: &str,
  kind: InputKind,
  duplicate: bool,
  empty: bool,
) -> Result<(), InputMapError> {
  if name.trim().is_empty() {
    return Err(InputMapError::BlankName {
      name: name.to_owned(),
      kind,
    });
  }

  if duplicate {
    return Err(InputMapError::DuplicateName {
      name: name.to_owned(),
      kind,
    });
  }

  if empty {
    return Err(InputMapError::EmptyBindings {
      name: name.to_owned(),
      kind,
    });
  }

  return Ok(());
}

/// Keeps the first occurrence of each binding in declaration order.
fn unique_bindings(bindings: &[InputBinding]) -> Vec<InputBinding> {
  let mut seen = HashSet::new();

  return bindings
    .iter()
    .copied()
    .filter(|binding| seen.insert(*binding))
    .collect();
}

impl InputMap {
  /// Creates an empty configuration.
  ///
  /// # Returns
  /// A map with no registered controls.
  pub fn new() -> Self {
    return Self::default();
  }

  /// Looks up an action by its exact name.
  ///
  /// # Arguments
  /// - `name`: Case-sensitive action name.
  ///
  /// # Returns
  /// The registered definition, or `None` for an unknown name.
  pub fn action(&self, name: &str) -> Option<&InputAction> {
    return self.actions.iter().find(|action| action.name == name);
  }

  /// Registers an action, keeping the first occurrence of each binding.
  ///
  /// # Arguments
  /// - `name`: Case-sensitive name to reserve.
  /// - `bindings`: Alternative keys and buttons that activate this action.
  ///
  /// # Returns
  /// The map for further registration.
  ///
  /// # Errors
  /// Returns `InputMapError` for a blank name, duplicate action name or
  /// empty binding list, in that order.
  pub fn add_action(
    &mut self,
    name: &str,
    bindings: &[InputBinding],
  ) -> Result<&mut Self, InputMapError> {
    validate_control(
      name,
      InputKind::Action,
      self.action(name).is_some(),
      bindings.is_empty(),
    )?;

    self.actions.push(InputAction {
      name: name.to_owned(),
      bindings: unique_bindings(bindings),
    });

    return Ok(self);
  }

  /// Looks up a digital axis by its exact name.
  ///
  /// # Arguments
  /// - `name`: Case-sensitive axis name.
  ///
  /// # Returns
  /// The registered definition, or `None` for an unknown name.
  pub fn axis(&self, name: &str) -> Option<&InputAxis> {
    return self.axes.iter().find(|axis| axis.name == name);
  }

  /// Registers a digital axis with one or both directions bound.
  ///
  /// # Arguments
  /// - `name`: Name in the axis namespace.
  /// - `positive`: Alternative bindings for positive movement.
  /// - `negative`: Alternative bindings for negative movement.
  ///
  /// # Returns
  /// The map for further registration.
  ///
  /// # Errors
  /// Rejects blank names, duplicate axis names, two empty sides, or the
  /// first negative binding also present on the positive side, in order.
  pub fn add_axis(
    &mut self,
    name: &str,
    positive: &[InputBinding],
    negative: &[InputBinding],
  ) -> Result<&mut Self, InputMapError> {
    let kind = InputKind::Axis;

    validate_control(
      name,
      kind,
      self.axis(name).is_some(),
      positive.is_empty() && negative.is_empty(),
    )?;

    if let Some(&binding) =
      negative.iter().find(|binding| positive.contains(binding))
    {
      return Err(InputMapError::ConflictingBinding {
        name: name.to_owned(),
        kind,
        binding,
      });
    }

    self.axes.push(InputAxis {
      name: name.to_owned(),
      positive: unique_bindings(positive),
      negative: unique_bindings(negative),
    });

    return Ok(self);
  }
}

#[cfg(test)]
mod tests;
