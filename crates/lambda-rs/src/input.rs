//! Named digital controls for keyboard and mouse input.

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
