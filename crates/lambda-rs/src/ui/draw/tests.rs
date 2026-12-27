//! Recording integrity and retained resources without submitting a pass.

use super::*;
use crate::ui::widget::tests::{
  Heading,
  Slider,
};

/// Consecutive groups share storage and empty ones consume no commands.
#[test]
fn groups_preserve_order_and_capacity() {
  let mut recorder = UiRecorder::new().unwrap();
  let mut slider = Slider::default();
  slider.value = 0.75;
  slider.set_bounds(Rect::new(0.0, 0.0, 100.0, 16.0).unwrap());
  let first = recorder.record(&slider).unwrap();
  let empty = recorder.record(&Heading::default()).unwrap();
  let last = recorder.record(&slider).unwrap();

  assert_eq!(first.range, 0..2);
  assert_eq!(empty.range, 2..2);
  assert_eq!(last.range, 2..4);
  let widths: Vec<_> = recorder
    .commands
    .iter()
    .map(|command| {
      let Command::Fill { bounds, .. } = command else {
        panic!("expected a rectangle");
      };
      return bounds.width;
    })
    .collect();
  assert_eq!(widths, [100.0, 75.0, 100.0, 75.0]);

  let capacity = recorder.commands.capacity();
  recorder.clear();
  assert!(recorder.commands.is_empty());
  assert_eq!(recorder.record(&slider).unwrap().range, 0..2);
  assert_eq!(recorder.commands.capacity(), capacity);
}

/// A second recorder cannot supply a group with the same number and range.
#[test]
fn foreign_group_with_matching_range_and_sequence_is_rejected() {
  let mut recorder = UiRecorder::new().unwrap();
  let mut other = UiRecorder::new().unwrap();
  let foreign = other.record(&Heading::default()).unwrap();
  let result = recorder.record_with(|context| {
    let current = context.draw_list().finish();
    assert_eq!(current.group, foreign.group);
    assert_eq!(current.range, foreign.range);
    return foreign;
  });
  assert!(matches!(result, Err(UiError::InvalidDraw { .. })));
}

/// Clearing a recorder invalidates old receipts even at the same index.
#[test]
fn clear_does_not_reuse_callback_identity() {
  let mut recorder = UiRecorder::new().unwrap();
  let stale = recorder.record(&Heading::default()).unwrap();
  recorder.clear();
  let result = recorder.record_with(|context| {
    let _current = context.draw_list().finish();
    return stale;
  });
  assert!(matches!(result, Err(UiError::InvalidDraw { .. })));
}

/// A bad color, malformed geometry or duplicate list rolls back one group.
#[test]
fn rejected_draws_preserve_prior_commands_and_allow_retry() {
  let mut recorder = UiRecorder::new().unwrap();
  let slider = Slider::default();
  assert_eq!(recorder.record(&slider).unwrap().len(), 2);
  let valid = Rect::default();
  let invalid = Rect {
    width: -1.0,
    ..valid
  };

  for (bounds, channel) in [(valid, f32::NAN), (valid, 1.1), (invalid, 0.5)] {
    let result = recorder.record_with(|context| {
      let mut draws = context.draw_list();
      draws.fill_rect(valid, [1.0; 4]);
      draws.fill_rect(bounds, [channel; 4]);
      return draws.finish();
    });
    assert!(matches!(result, Err(UiError::InvalidDraw { .. })));
    assert_eq!(recorder.commands.len(), 2);
  }

  let duplicate = recorder.record_with(|context| {
    let _first = context.draw_list().finish();
    return context.draw_list().finish();
  });
  assert!(matches!(duplicate, Err(UiError::InvalidDraw { .. })));
  assert!(duplicate.unwrap_err().to_string().contains("one draw list"));
  assert_eq!(recorder.record(&slider).unwrap().range, 2..4);
}

/// Exhausting the callback sequence cannot alias a previously issued group.
#[test]
fn exhausted_recorder_rejects_a_new_callback() {
  let mut recorder = UiRecorder::new().unwrap();
  recorder.group = u64::MAX;
  let result = recorder.record_with(|_| panic!("exhausted recorder ran"));
  let error = result.unwrap_err();
  assert_eq!(error, UiError::IdentityExhausted);
  assert!(error.to_string().contains("exhausted"));
}

/// The recorder keeps prepared text usable after the widget drops its copy.
#[cfg(lambda_text_fixtures)]
#[test]
fn prepared_text_survives_the_callback() {
  use crate::text::{
    Font,
    FontFamily,
    TextLayoutBuilder,
  };

  let font = Font::from_bytes(font_fixture!("latin-variable.ttf")).unwrap();
  let label = TextLayoutBuilder::new(&FontFamily::new(&font), 14.0)
    .build("Volume")
    .unwrap();
  let mut recorder = UiRecorder::new().unwrap();
  let group = recorder
    .record_with(|context| {
      let mut draws = context.draw_list();
      draws.fill_rect(Rect::default(), [1.0; 4]);
      draws.draw_text(&label, Point::default());
      return draws.finish();
    })
    .unwrap();
  drop(label);

  assert_eq!(group.range, 0..2);
  assert!(matches!(&recorder.commands[1], Command::Text { layout, .. }
    if layout.text() == "Volume"));
}

/// An image keeps its texture view after the original handle is released.
#[test]
fn recording_retains_the_sampled_texture() {
  use crate::render::{
    gpu::create_test_gpu,
    texture::{
      TextureBuilder,
      TextureFormat,
    },
  };

  let Some(graphics) = create_test_gpu("ui-recorder") else {
    return;
  };
  let texture = TextureBuilder::new_2d(TextureFormat::Rgba8Unorm)
    .with_size(1, 1)
    .with_data(&[255, 0, 0, 255])
    .build(&graphics)
    .unwrap();
  let destination = Rect::new(2.0, 3.0, 10.0, 12.0).unwrap();
  let mut recorder = UiRecorder::new().unwrap();
  let group = recorder
    .record_with(|context| {
      let mut draws = context.draw_list();
      draws.draw_image(&texture, destination);
      return draws.finish();
    })
    .unwrap();
  drop(texture);

  assert_eq!(group.range, 0..1);
  let Command::Image {
    _texture: retained,
    bounds,
  } = &recorder.commands[0]
  else {
    panic!("expected the recorded texture");
  };
  assert_eq!(*bounds, destination);
  let _view = retained.view_ref();
}
