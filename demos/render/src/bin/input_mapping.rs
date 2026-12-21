//! Move with A/D or the arrow keys. Space and the left mouse button share
//! one selection action. Raw mouse events also log each physical position.
//! The camera fits the entire track and counter on every usable resize.

#![allow(clippy::needless_return)]

#[path = "input_mapping/display.rs"]
mod display;

use std::time::Duration;

use lambda::{
  component::Component,
  events::{
    Button,
    EventMask,
    Mouse,
    VirtualKey,
    WindowEvent,
  },
  input::{
    InputBinding,
    InputMap,
    InputMapError,
    InputState,
  },
  render::{
    command::RenderCommand,
    RenderContext,
  },
  runtime::Runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
    EventLoopPolicy,
  },
};

/// Creates the movement and selection bindings for the demo.
///
/// Arrow keys and A/D drive the horizontal axis. Space and the left
/// mouse button activate the same selection action.
///
/// # Returns
/// A neutral mapped state ready to be assigned before runtime startup.
///
/// # Errors
/// Returns the registration error if either control definition is invalid.
fn controls() -> Result<InputState, InputMapError> {
  let mut map = InputMap::new();

  map.add_axis(
    "horizontal",
    &[
      InputBinding::Key(VirtualKey::KeyD),
      InputBinding::Key(VirtualKey::ArrowRight),
    ],
    &[
      InputBinding::Key(VirtualKey::KeyA),
      InputBinding::Key(VirtualKey::ArrowLeft),
    ],
  )?;

  map.add_action(
    "select",
    &[
      InputBinding::Key(VirtualKey::Space),
      InputBinding::MouseButton(Button::Left),
    ],
  )?;

  return Ok(InputState::new(map));
}

/// Presents the movement and selection controls in a rendered demo window.
#[derive(Default)]
struct InputDemo {
  /// Component-owned state updated automatically by the runtime.
  input: InputState,

  /// Normalized horizontal marker position, clamped to `[-1.0, 1.0]`.
  position: f32,
  /// Most recently observed axis value, retained for logging direction changes.
  direction: f32,
  /// Number of frames in which the selection action became held.
  selections: u32,

  /// Last physical dimensions, including a suspended zero-size window.
  size: (u32, u32),
  /// Rendering resources created on attachment and cleared on detachment.
  display: Option<display::Display>,
}

impl Component<ComponentResult, String> for InputDemo {
  /// Returns the categories required by the movement and selection bindings.
  ///
  /// # Returns
  /// Keyboard and mouse bindings plus window events for the camera.
  fn event_mask(&self) -> EventMask {
    return self.input.required_event_mask() | EventMask::WINDOW;
  }

  /// Records physical dimensions before the next scene pass.
  ///
  /// # Arguments
  /// - `event`: Window state change delivered by the runtime.
  ///
  /// # Returns
  /// Success after recording any resize, including suspension.
  ///
  /// # Errors
  /// This handler does not return errors.
  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    if let WindowEvent::Resize { width, height } = *event {
      self.size = (width, height);
    }
    return Ok(());
  }

  /// Exposes the demo's state for automatic runtime input processing.
  ///
  /// # Returns
  /// A mutable reference to the component-owned input state.
  fn input_state(&mut self) -> Option<&mut InputState> {
    return Some(&mut self.input);
  }

  /// Logs individual cursor moves and button events with their coordinates.
  ///
  /// # Arguments
  /// - `event`: Raw mouse event, whose position is measured in physical pixels.
  ///
  /// # Returns
  /// `Ok(())` after logging a move, press, or release, or ignoring other
  /// mouse activity.
  ///
  /// # Errors
  /// This handler does not return errors.
  fn on_mouse_event(&mut self, event: &Mouse) -> Result<(), String> {
    // Keep every click's coordinates, even across several events per frame.
    match event {
      Mouse::Moved { x, y, .. } => logging::info!("Moved ({x}, {y})"),
      Mouse::Pressed { button, x, y, .. } => {
        logging::info!("{button:?} pressed ({x}, {y})");
      }
      Mouse::Released { button, x, y, .. } => {
        logging::info!("{button:?} released ({x}, {y})");
      }
      _ => {}
    }

    return Ok(());
  }

  /// Advances marker movement and counts newly pressed selection actions.
  ///
  /// # Arguments
  /// - `elapsed`: Time since the previous update, capped at 100 milliseconds
  ///   for movement so a long idle wait cannot cause a large jump.
  ///
  /// # Returns
  /// `ComponentResult::Success` after updating the demo state.
  ///
  /// # Errors
  /// This handler does not return errors.
  fn on_update(
    &mut self,
    elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    let direction = self.input.get_axis("horizontal");

    if direction != self.direction {
      self.direction = direction;
      logging::info!("Horizontal {direction} at {:.3}", self.position);
    }

    // Limit jumps when an event wakes the application after a long wait.
    let distance = direction * elapsed.as_secs_f32().min(0.1);
    self.position = (self.position + distance).clamp(-1.0, 1.0);

    if self.input.is_action_just_pressed("select") {
      self.selections += 1;
      logging::info!("Selections {}", self.selections);
    }

    return Ok(ComponentResult::Success);
  }

  /// Creates the demo's rendering resources when attached to the runtime.
  ///
  /// # Arguments
  /// - `context`: Active render context that will own the pass and pipeline.
  ///
  /// # Returns
  /// `ComponentResult::Success` after creating the display.
  ///
  /// # Errors
  /// Propagates failure to create the camera uniform.
  ///
  /// # Panics
  /// May panic if the renderer cannot compile the shaders or create
  /// the display pipeline.
  fn on_attach(
    &mut self,
    context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    self.size = context.surface_size();
    self.display = Some(display::Display::new(context)?);

    return Ok(ComponentResult::Success);
  }

  /// Builds render commands for the current marker and selection count.
  ///
  /// # Arguments
  /// - `context`: Active render context used for camera uploads.
  ///
  /// # Returns
  /// Commands for drawing the display, or an empty vector before attachment.
  fn on_render(&mut self, context: &mut RenderContext) -> Vec<RenderCommand> {
    let Some(display) = &mut self.display else {
      return Vec::new();
    };

    return display.draw(
      context,
      self.size,
      self.position,
      self.selections,
      self.input.is_action_held("select"),
    );
  }

  /// Discards the demo's display handles on detachment.
  ///
  /// # Arguments
  /// - The active render context, unused because it owns the resources.
  ///
  /// # Returns
  /// `ComponentResult::Success` after discarding the display.
  ///
  /// # Errors
  /// This handler does not return errors.
  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    self.display = None;

    return Ok(ComponentResult::Success);
  }
}

/// Runs the demo with the event loop policy selected on the command line.
///
/// The optional argument accepts `poll`, `wait`, or `wait-until`.
///
/// # Returns
/// `Ok(())` after the runtime finishes normally.
///
/// # Errors
/// Returns a message for an unknown policy, invalid input configuration,
/// or runtime initialization error.
///
/// # Panics
/// May panic if the platform cannot initialize a native window or event
/// loop, or the demo renderer cannot create its resources.
fn main() -> Result<(), String> {
  let policy = match std::env::args().nth(1).as_deref() {
    None | Some("poll") => EventLoopPolicy::Poll,
    Some("wait") => EventLoopPolicy::Wait,
    Some("wait-until") => EventLoopPolicy::WaitUntil { target_fps: 60 },
    Some(other) => {
      return Err(format!(
        "Unknown policy {other}. Use poll, wait or wait-until."
      ));
    }
  };

  let input = controls().map_err(|error| error.to_string())?;
  logging::info!(
    "Input mapping with {policy:?}. Positions use physical pixels."
  );

  return ApplicationRuntimeBuilder::new("Input mapping")
    .with_event_loop_policy(policy)
    .with_window_configured_as(|window| {
      return window.with_dimensions(720, 400).with_name(
        "Input mapping   •   A / D to move   •   Space or click to select",
      );
    })
    .with_component(move |builder, mut demo: InputDemo| {
      demo.input = input;

      return (builder, demo);
    })
    .build()
    .run();
}

#[cfg(test)]
mod tests {
  use std::time::Instant;

  use lambda::events::{
    Events,
    Key,
  };

  use super::*;

  /// Window events must not displace the mapped controls. Opposing
  /// directions cancel, and resetting focus clears movement and selection
  /// without counting a second press when Space and the mouse overlap.
  #[test]
  fn resizing_keeps_mapped_actions_and_focus_reset() {
    let mut demo = InputDemo {
      input: controls().unwrap(),
      ..InputDemo::default()
    };
    assert!(demo
      .event_mask()
      .contains(EventMask::WINDOW | EventMask::KEYBOARD | EventMask::MOUSE));

    let key = |key| Events::Keyboard {
      event: Key::Pressed {
        scan_code: 0,
        virtual_key: Some(key),
      },
      issued_at: Instant::now(),
    };
    let elapsed = Duration::from_millis(50);
    demo.input.process_event(&key(VirtualKey::KeyD));
    demo.input.process_event(&key(VirtualKey::Space));
    demo.on_update(&elapsed).unwrap();
    demo.input.end_frame();
    let moved = demo.position;
    assert!(moved > 0.0);

    for (width, height) in [(0, 0), (400, 720)] {
      demo
        .on_window_event(&WindowEvent::Resize { width, height })
        .unwrap();
      assert_eq!(demo.size, (width, height));
    }

    demo.input.process_event(&key(VirtualKey::ArrowLeft));
    demo.input.process_event(&Events::Mouse {
      event: Mouse::Pressed {
        button: Button::Left,
        x: 70.5,
        y: 10.0,
        device_id: 0,
      },
      issued_at: Instant::now(),
    });
    demo.on_update(&elapsed).unwrap();
    assert_eq!(demo.position, moved);
    assert_eq!(demo.selections, 1);

    demo.input.reset();
    demo.on_update(&elapsed).unwrap();
    assert_eq!(demo.position, moved);
    assert!(!demo.input.is_action_held("select"));
  }
}
