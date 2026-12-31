//! Input mapping tests that exercise the runtime without opening a window.
//!
//! These tests use the private runtime helpers for mask validation, raw
//! dispatch, repeat filtering, focus changes and frame cleanup. They verify
//! automatic component integration alongside the standalone state tests.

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

/// Shared log of action names and press flags observed in callback order.
///
/// Multiple fixture components can append to the same log to verify
/// dispatch order and whether callbacks observe the latest mapped input.
type Observations = Rc<RefCell<Vec<(&'static str, bool)>>>;

/// Component with an explicit subscription and a component-owned state.
#[derive(Default)]
struct InputComponent {
  /// Event categories explicitly declared by this fixture.
  mask: EventMask,
  /// Owned state exposed to automatic mapping when enabled.
  input: InputState,
  /// Name of the action sampled inside callbacks.
  action: &'static str,
  /// Shared record of callback order and observed press edges.
  observations: Observations,

  /// Whether the raw keyboard callback should return a fixture error.
  fail_keyboard: bool,
  /// Whether the update callback should return a fixture error.
  fail_update: bool,
  /// Number of simulation steps to record during a successful update.
  simulation_steps: usize,
  /// Whether the fixture opts out of mapping while retaining raw delivery.
  raw_only: bool,
  /// Supply a 10 ms clock through the standard factory.
  scheduled: bool,
  /// Remember an edge until a tick consumes it.
  queued: bool,
  /// Fail the first attempted tick of each advance.
  fail_tick: bool,
}

impl Component<ComponentResult, String> for InputComponent {
  /// Rejects attachment to ensure startup validation runs first.
  ///
  /// # Arguments
  /// - The render context, unused because attachment must never succeed.
  ///
  /// # Panics
  /// Always panics. The input runtime fixtures must never open a window.
  fn on_attach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    panic!("invalid subscriptions must fail before attachment");
  }

  /// Completes detachment without renderer resources.
  ///
  /// # Arguments
  /// - The unused render context.
  ///
  /// # Returns
  /// `ComponentResult::Success`.
  ///
  /// # Errors
  /// This handler does not return errors.
  fn on_detach(
    &mut self,
    _: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Returns the fixture's configured subscription mask.
  ///
  /// # Returns
  /// The mask assigned by the test scenario.
  fn event_mask(&self) -> EventMask {
    return self.mask;
  }

  /// Exposes the mapped input state unless the fixture is raw-only.
  ///
  /// # Returns
  /// A mutable state reference, or `None` for a raw-only listener.
  fn input_state(&mut self) -> Option<&mut InputState> {
    if self.raw_only {
      return None;
    }

    return Some(&mut self.input);
  }

  /// Records the mapped press edge observed by the raw keyboard handler.
  ///
  /// # Arguments
  /// - The raw key event, unused because the test inspects the mapped state.
  ///
  /// # Returns
  /// `Ok(())` after adding an observation to the shared log.
  ///
  /// # Errors
  /// Returns the fixture's keyboard failure when `fail_keyboard` is set.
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

  /// Records a frame observation and one observation per simulation step.
  ///
  /// # Arguments
  /// - The elapsed frame duration, unused by the simulated update.
  ///
  /// # Returns
  /// `ComponentResult::Success` after recording the observations.
  ///
  /// # Errors
  /// Returns the fixture's update failure when `fail_update` is set.
  fn on_update(&mut self, _: &Duration) -> Result<ComponentResult, String> {
    let mut observations = self.observations.borrow_mut();
    observations
      .push((self.action, self.input.is_action_just_pressed(self.action)));

    if self.fail_update {
      return Err("update failure".into());
    }

    self.queued |= self.input.is_action_just_pressed(self.action);
    for _ in 0..self.simulation_steps {
      observations
        .push(("step", self.input.is_action_just_pressed(self.action)));
    }

    return Ok(ComponentResult::Success);
  }

  /// Provide an independent clock for the scheduled scenarios.
  ///
  /// # Returns
  /// A 10 ms clock or no clock for the legacy fixture.
  ///
  /// # Errors
  /// Returns clock validation errors as diagnostics.
  fn create_fixed_step_scheduler(
    &self,
  ) -> Result<Option<crate::time::FixedStepScheduler>, String> {
    if !self.scheduled {
      return Ok(None);
    }
    return crate::time::FixedStepSchedulerBuilder::new(Duration::from_millis(
      10,
    ))
    .build()
    .map(Some)
    .map_err(|error| error.to_string());
  }

  /// Consume a queued action once, even across a catch-up burst.
  ///
  /// # Arguments
  /// - `interval` - Configured fixed timestep.
  ///
  /// # Returns
  /// Success after recording the consumed action.
  ///
  /// # Errors
  /// Returns the injected tick failure before consumption.
  fn on_fixed_update(&mut self, interval: Duration) -> Result<(), String> {
    if self.fail_tick {
      return Err("tick failure".into());
    }
    assert_eq!(interval, Duration::from_millis(10));
    self
      .observations
      .borrow_mut()
      .push(("tick", std::mem::take(&mut self.queued)));
    return Ok(());
  }

  /// Expose the difference between an idle frame and an overloaded one.
  ///
  /// # Arguments
  /// - `report` - Final report for a successful frame.
  fn on_fixed_step_report(&mut self, report: crate::time::FixedStepReport) {
    self
      .observations
      .borrow_mut()
      .push(("dropped", !report.dropped.is_zero()));
  }

  /// Leaves actual rendering to the injected frame callback in the test.
  ///
  /// # Arguments
  /// - The unused render context.
  ///
  /// # Returns
  /// An empty command list.
  fn on_render(&mut self, _: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// Creates a state with a keyboard action and a mixed keyboard/mouse axis.
///
/// # Returns
/// Neutral `select` and `horizontal` controls that require keyboard and
/// mouse event categories.
///
/// # Panics
/// Panics if either fixed test definition fails registration.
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

/// Creates a subscriber that records its mapped action in raw callbacks.
///
/// # Arguments
/// - `action`: Name of the action to bind to Space and observe.
///
/// # Returns
/// A fixture with a neutral keyboard-only input map and empty observation
/// log.
///
/// # Panics
/// Panics if action registration fails.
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
  dispatch_event(
    #[cfg(any(
      feature = "profiling-runtime-detail",
      feature = "profiling-render-detail"
    ))]
    None,
    &event.into(),
    &listeners,
    &mut components,
    |error| errors.push(error),
  );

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
    dispatch_event(
      #[cfg(any(
        feature = "profiling-runtime-detail",
        feature = "profiling-render-detail"
      ))]
      None,
      event,
      &listeners,
      &mut components,
      |error| panic!("{error}"),
    );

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
          #[cfg(feature = "profiling-runtime")]
          &crate::profiling::RuntimeFrame::begin(None, policy),
          #[cfg(feature = "profiling-render-detail")]
          None,
          |index, component| {
            // A failed update leaves subsequent component identifiers intact.
            assert_eq!(index, 1);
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

/// A focus change resets the entire stack, including keyboard-only listeners.
/// Raw events continue while suspended. Even after refocus, a repeat cannot
/// bring back a key whose release happened outside the window.
#[test]
fn input_focus_resets_all_maps_and_waits_for_a_fresh_press() {
  let first = InputComponent {
    mask: EventMask::KEYBOARD | EventMask::MOUSE,
    action: "select",
    input: mixed_input(),
    ..Default::default()
  };
  let observations = first.observations.clone();

  let mut components: Vec<Box<dyn Component<ComponentResult, String>>> =
    vec![Box::new(first), Box::new(keyboard_component("select"))];
  let listeners = build_event_listener_index(&components);
  let mut focus = InputFocus::default();

  let send =
    |components: &mut [Box<dyn Component<ComponentResult, String>>],
     focus: &InputFocus,
     change,
     repeat| {
      let key = WinitPhysicalKey::Code(VirtualKey::Space);
      let event = translate_key(key, change, false, repeat).unwrap();

      dispatch_event(
        #[cfg(any(
          feature = "profiling-runtime-detail",
          feature = "profiling-render-detail"
        ))]
        None,
        &focus.filter(event),
        &listeners,
        components,
        |error| {
          panic!("{error}");
        },
      );
    };

  let check =
    |components: &mut [Box<dyn Component<ComponentResult, String>>],
     held,
     released| {
      for component in components.iter_mut() {
        let state = component.input_state().unwrap();
        assert_eq!(state.is_action_held("select"), held);
        assert_eq!(state.is_action_just_pressed("select"), held);
        assert_eq!(state.is_action_just_released("select"), released);
      }

      let state = components[0].input_state().unwrap();
      assert_eq!(state.get_axis("horizontal"), if held { 1.0 } else { 0.0 });
    };

  send(&mut components, &focus, ElementState::Pressed, false);
  send(&mut components, &focus, ElementState::Released, false);
  send(&mut components, &focus, ElementState::Pressed, false);
  check(&mut components, true, true);

  focus.set_focused(false, &mut components);
  check(&mut components, false, false);

  observations.borrow_mut().clear();
  send(&mut components, &focus, ElementState::Pressed, false);
  assert_eq!(*observations.borrow(), [("select", false)]);
  check(&mut components, false, false);

  focus.set_focused(true, &mut components);
  check(&mut components, false, false);

  send(&mut components, &focus, ElementState::Pressed, true);
  check(&mut components, false, false);

  send(&mut components, &focus, ElementState::Pressed, false);
  check(&mut components, true, false);
}

/// A drag continues across a cursor exit but stops on window focus loss.
#[test]
fn input_focus_keeps_drags_on_exit_and_blocks_unfocused_clicks() {
  let mut component = InputComponent {
    input: mixed_input(),
    mask: EventMask::KEYBOARD | EventMask::MOUSE,
    ..Default::default()
  };
  let mut focus = InputFocus::default();

  let press = || {
    CursorPosition::default().button(ElementState::Pressed, MouseButton::Left)
  };

  let send = |component: &mut dyn Component<ComponentResult, String>,
              focus: &InputFocus,
              event| {
    let event = focus.filter(
      Events::Mouse {
        event,
        issued_at: Instant::now(),
      }
      .into(),
    );

    dispatch_event_to_component(&event, EventMask::MOUSE, component).unwrap();
  };

  send(&mut component, &focus, press());
  send(&mut component, &focus, Mouse::LeftWindow { device_id: 0 });
  assert_eq!(component.input.get_axis("horizontal"), -1.0);

  let mut components: Vec<Box<dyn Component<ComponentResult, String>>> =
    vec![Box::new(component)];
  focus.set_focused(false, &mut components);
  send(components[0].as_mut(), &focus, press());

  let state = components[0].input_state().unwrap();
  assert_eq!(state.get_axis("horizontal"), 0.0);
}

/// Verify edge cleanup, one-shot delivery and pacing through actual adapters.
#[test]
fn scheduled_input_survives_idle_frames_and_sibling_failures() {
  for policy in [
    EventLoopPolicy::Wait,
    EventLoopPolicy::Poll,
    EventLoopPolicy::WaitUntil { target_fps: 30 },
  ] {
    let mut entries: Vec<fixed_step::Entry> = Vec::new();
    let observations = Observations::default();
    for index in 0..3 {
      let mut component = keyboard_component("select");
      component.scheduled = true;
      component.fail_update = index == 0;
      component.fail_tick = index == 1;
      if index == 2 {
        component.observations = observations.clone();
      }
      entries.push(Box::new(component));
    }
    let listeners = build_event_listener_index(&entries);
    assert!(fixed_step::Lifecycle::default().resume(
      &mut entries,
      || {},
      |_, _| Ok(ComponentResult::Success),
      |error| panic!("{error}")
    ));
    assert_eq!(listeners, build_event_listener_index(&entries));

    let event = translate_key(
      WinitPhysicalKey::Code(VirtualKey::Space),
      ElementState::Pressed,
      false,
      false,
    )
    .unwrap();
    dispatch_event(
      #[cfg(any(
        feature = "profiling-runtime-detail",
        feature = "profiling-render-detail"
      ))]
      None,
      &event,
      &listeners,
      &mut entries,
      |error| panic!("{error}"),
    );
    let frames = FrameLoop::new(policy);
    let mut presentation = Presentation::default();
    let mut limit = NonZeroU64::new(2);
    for millis in [5, 100] {
      let mut errors = Vec::new();
      let mut draws = Vec::new();
      presentation.set_occluded(millis == 100);
      frames.run_frame(
        &mut entries,
        &Duration::from_millis(millis),
        #[cfg(feature = "profiling-runtime")]
        &crate::profiling::RuntimeFrame::begin(None, policy),
        #[cfg(feature = "profiling-render-detail")]
        None,
        |index, _| {
          if presentation.should_render(true, Instant::now()) {
            draws.push(index);
          }
        },
        |error| errors.push(error),
      );
      assert!(errors[0].contains("update failure"));
      if millis == 5 {
        assert_eq!(draws, [1, 2]);
        assert_eq!(errors.len(), 1);
      } else {
        assert!(draws.is_empty());
        assert!(errors[1].contains("tick failure"));
      }
      assert_eq!(finish_frame(&mut limit), millis == 100);
      for entry in &mut entries {
        let input = entry.input_state().unwrap();
        assert!(!input.is_action_just_pressed("select"));
        assert!(input.is_action_held("select"));
      }
    }
    assert_eq!(
      *observations.borrow(),
      [
        ("select", true),
        ("select", true),
        ("dropped", false),
        ("select", false),
        ("tick", true),
        ("tick", false),
        ("tick", false),
        ("tick", false),
        ("dropped", true),
      ]
    );
    InputFocus::default().set_focused(false, &mut entries);
    for entry in &mut entries {
      assert!(!entry.input_state().unwrap().is_action_held("select"));
    }
  }
}
