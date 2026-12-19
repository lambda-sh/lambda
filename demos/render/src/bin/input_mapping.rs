//! Move with A/D or the arrow keys. Space and the left mouse button share
//! one selection action. Raw mouse events also log each physical position.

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

/// Set the complete map before the runtime indexes component subscriptions.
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

/// Own the input state alongside the position and count that it controls.
#[derive(Default)]
struct InputDemo {
  input: InputState,

  position: f32,
  direction: f32,
  selections: u32,

  display: Option<display::Display>,
}

impl Component<ComponentResult, String> for InputDemo {
  fn event_mask(&self) -> EventMask {
    return self.input.required_event_mask();
  }

  fn input_state(&mut self) -> Option<&mut InputState> {
    return Some(&mut self.input);
  }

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

  fn on_attach(
    &mut self,
    context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    self.display = Some(display::Display::new(context));

    return Ok(ComponentResult::Success);
  }

  fn on_render(&mut self, context: &mut RenderContext) -> Vec<RenderCommand> {
    let Some(display) = &self.display else {
      return Vec::new();
    };

    return display.draw(
      context.surface_size(),
      self.position,
      self.selections,
      self.input.is_action_held("select"),
    );
  }

  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    self.display = None;

    return Ok(ComponentResult::Success);
  }
}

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
