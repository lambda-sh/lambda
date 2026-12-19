//! Named digital controls for keyboard and mouse input.

use std::{
  collections::HashSet,
  fmt,
};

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

/// The namespace of a control being registered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputKind {
  /// A Boolean action.
  Action,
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
    let kind = InputKind::Action;
    if name.trim().is_empty() {
      return Err(InputMapError::BlankName {
        name: name.to_owned(),
        kind,
      });
    }
    if self.action(name).is_some() {
      return Err(InputMapError::DuplicateName {
        name: name.to_owned(),
        kind,
      });
    }
    if bindings.is_empty() {
      return Err(InputMapError::EmptyBindings {
        name: name.to_owned(),
        kind,
      });
    }
    self.actions.push(InputAction {
      name: name.to_owned(),
      bindings: unique_bindings(bindings),
    });
    return Ok(self);
  }
}

#[cfg(test)]
mod tests;
