//! Input mapping tests that exercise the runtime without opening a window.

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

/// Component with an explicit subscription and a component-owned state.
#[derive(Default)]
struct InputComponent {
  mask: EventMask,
  input: InputState,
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
    return Some(&mut self.input);
  }

  fn on_update(&mut self, _: &Duration) -> Result<ComponentResult, String> {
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
    }),
  ];
  assert_eq!(validate_input_masks(&mut components), Ok(()));
}
