//! Input mapping tests that exercise the runtime without opening a window.

use std::{
  cell::RefCell,
  rc::Rc,
};

use super::{
  tests::RecordingComponent,
  *,
};
use crate::{
  events::VirtualKey,
  input::{
    InputBinding,
    InputMap,
    InputState,
  },
  render::{
    command::RenderCommand,
    RenderContext,
  },
};

/// Action names and press flags observed in callback order.
type Observations = Rc<RefCell<Vec<(&'static str, bool)>>>;

/// Component with an explicit subscription and a component-owned state.
#[derive(Default)]
struct InputComponent {
  mask: EventMask,
  input: InputState,
  action: &'static str,
  observations: Observations,
  fail_keyboard: bool,
  fail_update: bool,
  simulation_steps: usize,
  raw_only: bool,
}

impl Component<ComponentResult, String> for InputComponent {
  fn on_attach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    panic!("invalid subscriptions must fail before attachment");
  }

  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  fn event_mask(&self) -> EventMask {
    return self.mask;
  }

  fn input_state(&mut self) -> Option<&mut InputState> {
    if self.raw_only {
      return None;
    }
    return Some(&mut self.input);
  }

  fn on_keyboard_event(&mut self, _: &Key) -> Result<(), String> {
    self
      .observations
      .borrow_mut()
      .push((self.action, self.input.is_action_just_pressed(self.action)));
    if self.fail_keyboard {
      return Err("keyboard failure".into());
    }
    return Ok(());
  }

  fn on_update(&mut self, _: &Duration) -> Result<ComponentResult, String> {
    let mut observations = self.observations.borrow_mut();
    observations
      .push((self.action, self.input.is_action_just_pressed(self.action)));
    if self.fail_update {
      return Err("update failure".into());
    }
    for _ in 0..self.simulation_steps {
      observations
        .push(("step", self.input.is_action_just_pressed(self.action)));
    }
    return Ok(ComponentResult::Success);
  }

  fn on_render(&mut self, _: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// A keyboard action plus an axis whose negative side needs the mouse.
fn mixed_input() -> InputState {
  let mut map = InputMap::new();
  let key = InputBinding::Key(VirtualKey::Space);
  map.add_action("select", &[key]).unwrap();
  map
    .add_axis(
      "horizontal",
      &[key],
      &[InputBinding::MouseButton(Button::Left)],
    )
    .unwrap();
  return InputState::new(map);
}

/// Run the public startup path with an invalid second component. A failure
/// to return early would try to initialize a native event loop on a test thread.
#[test]
fn input_mask_validation_reports_every_missing_category_before_startup() {
  for mask in [EventMask::NONE, EventMask::KEYBOARD, EventMask::MOUSE] {
    let runtime = ApplicationRuntimeBuilder::new("Validate input")
      .with_component(|builder, component: RecordingComponent| {
        (builder, component)
      })
      .with_component(|builder, mut component: InputComponent| {
        component.mask = mask;
        component.input = mixed_input();
        return (builder, component);
      })
      .build();
    let error = runtime.run().unwrap_err();
    assert!(error.contains("Component 1"));
    assert_eq!(
      error.contains("EventMask::KEYBOARD"),
      !mask.contains(EventMask::KEYBOARD)
    );
    assert_eq!(
      error.contains("EventMask::MOUSE"),
      !mask.contains(EventMask::MOUSE)
    );
    assert!(error.contains("event_mask()"));
  }
}

/// Legacy components, empty maps and extra subscriptions are valid.
#[test]
fn input_mask_validation_accepts_empty_maps_and_supersets() {
  let mut legacy = RecordingComponent::default();
  assert!(legacy.input_state().is_none());
  let mut components: Vec<Box<dyn Component<ComponentResult, String>>> = vec![
    Box::new(legacy),
    Box::new(InputComponent::default()),
    Box::new(InputComponent {
      input: mixed_input(),
      mask: EventMask::KEYBOARD | EventMask::MOUSE | EventMask::WINDOW,
      ..Default::default()
    }),
  ];
  assert_eq!(validate_input_masks(&mut components), Ok(()));
}

/// A subscriber records its own action as observed inside the raw handler.
fn keyboard_component(action: &'static str) -> InputComponent {
  let mut map = InputMap::new();
  map
    .add_action(action, &[InputBinding::Key(VirtualKey::Space)])
    .unwrap();
  return InputComponent {
    mask: EventMask::KEYBOARD,
    input: InputState::new(map),
    action,
    ..Default::default()
  };
}

/// Both callbacks observe their own mapped press even when the first
/// subscriber fails. The unrelated window subscriber receives neither.
#[test]
fn input_dispatch_updates_subscribers_in_order_before_raw_handlers() {
  let mut first = keyboard_component("jump");
  let observations = first.observations.clone();
  first.fail_keyboard = true;
  let mut second = keyboard_component("select");
  second.observations = observations.clone();
  let window = InputComponent {
    mask: EventMask::WINDOW,
    observations: observations.clone(),
    ..Default::default()
  };
  let mut components: Vec<Box<dyn Component<ComponentResult, String>>> =
    vec![Box::new(first), Box::new(window), Box::new(second)];
  let listeners = build_event_listener_index(&components);
  let event = Events::Keyboard {
    event: Key::Pressed {
      scan_code: 0,
      virtual_key: Some(VirtualKey::Space),
    },
    issued_at: Instant::now(),
  };
  let mut errors = Vec::new();
  dispatch_event(&event.into(), &listeners, &mut components, |error| {
    errors.push(error)
  });
  assert_eq!(errors.len(), 1);
  assert!(errors[0].contains("keyboard failure"));
  assert_eq!(*observations.borrow(), [("jump", true), ("select", true)]);
  assert!(components[0].input_state().unwrap().is_action_held("jump"));
}

/// Mouse button input goes through the same path as keyboard input.
#[test]
fn input_dispatch_applies_mouse_buttons_only_after_the_mask_check() {
  let mut component = InputComponent {
    input: mixed_input(),
    ..Default::default()
  };
  let event = TranslatedEvent::from(Events::Mouse {
    event: Mouse::Pressed {
      button: Button::Left,
      x: 4.0,
      y: 5.0,
      device_id: 0,
    },
    issued_at: Instant::now(),
  });
  dispatch_event_to_component(&event, EventMask::MOUSE, &mut component)
    .unwrap();
  assert_eq!(component.input.get_axis("horizontal"), 0.0);
  component.mask = EventMask::MOUSE;
  dispatch_event_to_component(&event, EventMask::MOUSE, &mut component)
    .unwrap();
  assert_eq!(component.input.get_axis("horizontal"), -1.0);
}

/// Synthetic presses and releases are discarded before dispatch. Repeats
/// trigger exactly one raw callback per listener without reviving a reset key.
#[test]
fn input_repeat_preserves_raw_delivery_and_filters_synthetic_keys() {
  let mapped = keyboard_component("jump");
  let observations = mapped.observations.clone();
  let raw = InputComponent {
    action: "raw",
    raw_only: true,
    mask: EventMask::KEYBOARD,
    observations: observations.clone(),
    ..Default::default()
  };
  let mut components: Vec<Box<dyn Component<ComponentResult, String>>> =
    vec![Box::new(mapped), Box::new(raw)];
  let listeners = build_event_listener_index(&components);
  let key = WinitPhysicalKey::Code(VirtualKey::Space);
  for state in [ElementState::Pressed, ElementState::Released] {
    assert!(translate_key(key, state, true, false).is_none());
  }
  let press = translate_key(key, ElementState::Pressed, false, false).unwrap();
  let repeat = translate_key(key, ElementState::Pressed, false, true).unwrap();
  for (event, held, edge) in [
    (&press, true, true),
    (&repeat, true, false),
    (&repeat, false, false),
    (&press, true, true),
  ] {
    dispatch_event(event, &listeners, &mut components, |error| {
      panic!("{error}")
    });
    assert_eq!(*observations.borrow(), [("jump", edge), ("raw", false)]);
    observations.borrow_mut().clear();
    let state = components[0].input_state().unwrap();
    assert_eq!(state.is_action_held("jump"), held);
    assert_eq!(state.is_action_just_pressed("jump"), edge);
    assert!(!state.is_action_just_released("jump"));
    if held && !edge {
      state.reset();
    } else {
      state.end_frame();
    }
  }
}

/// A failed component must still lose its edges. The following component
/// reads both transitions on update and render, even if no simulation runs.
#[test]
fn input_frame_clears_edges_after_render_for_every_policy() {
  for policy in [
    EventLoopPolicy::Poll,
    EventLoopPolicy::Wait,
    EventLoopPolicy::WaitUntil { target_fps: 60 },
  ] {
    for simulation_steps in [0, 3] {
      let frames = FrameLoop::new(policy);
      let observations = Observations::default();
      let mut components: Vec<Box<dyn Component<ComponentResult, String>>> =
        Vec::new();
      for fail_update in [true, false] {
        let mut input = mixed_input();
        // A quick tap followed by a hold sets both edges and the axis.
        for change in [
          ElementState::Pressed,
          ElementState::Released,
          ElementState::Pressed,
        ] {
          let event = translate_key(
            WinitPhysicalKey::Code(VirtualKey::Space),
            change,
            false,
            false,
          )
          .unwrap();
          input.process_event(&event.event);
        }
        components.push(Box::new(InputComponent {
          action: "select",
          mask: input.required_event_mask(),
          input,
          simulation_steps,
          fail_update,
          observations: observations.clone(),
          ..Default::default()
        }));
      }
      for edge in [true, false] {
        frames.run_frame(
          &mut components,
          &Duration::from_millis(8),
          |component| {
            let state = component.input_state().unwrap();
            assert_eq!(state.is_action_just_released("select"), edge);
            observations
              .borrow_mut()
              .push(("render", state.is_action_just_pressed("select")));
          },
          |error| {
            assert_eq!(error, "update failure");
            observations.borrow_mut().push(("failure", false));
          },
        );
        let mut expected =
          vec![("select", edge), ("failure", false), ("select", edge)];
        for _ in 0..simulation_steps {
          expected.push(("step", edge));
        }
        expected.push(("render", edge));
        assert_eq!(*observations.borrow(), expected, "{policy:?}");
        observations.borrow_mut().clear();
        for component in &mut components {
          let state = component.input_state().unwrap();
          assert!(state.is_action_held("select"));
          assert_eq!(state.get_axis("horizontal"), 1.0);
          assert!(!state.is_action_just_pressed("select"));
          assert!(!state.is_action_just_released("select"));
        }
      }
    }
  }
}
