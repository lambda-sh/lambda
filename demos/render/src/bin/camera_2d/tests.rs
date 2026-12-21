//! Exercise the actual callbacks with a substitute for the GPU write.

use lambda::events::Button;

use super::*;

/// Creates a view after the first successful upload.
///
/// # Returns
/// A demo with a 100-pixel world unit and no selected point.
///
/// # Panics
/// Panics if the resize or initial upload fails.
fn attached_demo() -> CameraDemo {
  let mut demo = CameraDemo::default();
  demo
    .on_window_event(&WindowEvent::Resize {
      width: 800,
      height: 800,
    })
    .unwrap();
  demo.views.prepare(|_| Ok(())).unwrap().unwrap();
  return demo;
}

/// Sends a physical left-button press through the component.
///
/// # Arguments
/// - `demo`: Receiver of the event.
/// - `x`: Horizontal cursor position in pixels.
/// - `y`: Vertical cursor position in pixels.
///
/// # Panics
/// Panics if the handler rejects the event.
fn click(demo: &mut CameraDemo, x: f64, y: f64) {
  demo
    .on_mouse_event(&Mouse::Pressed {
      x,
      y,
      button: Button::Left,
      device_id: 0,
    })
    .unwrap();
}

/// Queues a key for the next update.
///
/// # Arguments
/// - `demo`: Receiver of the event.
/// - `key`: Physical control key.
///
/// # Panics
/// Panics if the handler rejects the event.
fn press(demo: &mut CameraDemo, key: VirtualKey) {
  demo
    .on_keyboard_event(&Key::Pressed {
      scan_code: 0,
      virtual_key: Some(key),
    })
    .unwrap();
}

/// A queued pan cannot change the two positions captured before update.
/// Both project left together after the new view uploads.
#[test]
fn clicks_use_the_displayed_view_before_motion() {
  let mut demo = attached_demo();
  assert!(demo
    .event_mask()
    .contains(EventMask::MOUSE | EventMask::WINDOW | EventMask::KEYBOARD));
  click(&mut demo, 400.0, 400.0);
  let first = demo.selection.unwrap();
  press(&mut demo, VirtualKey::ArrowRight);
  click(&mut demo, 500.0, 400.0);
  let second = demo.selection.unwrap();
  demo.on_update(&Duration::ZERO).unwrap();
  let camera = demo.views.prepare(|_| Ok(())).unwrap().unwrap();

  assert_eq!(first, [0.0, 0.0]);
  assert_eq!(second, [1.0, 0.0]);
  assert_eq!(camera.world_to_screen(first).unwrap(), [375.0, 400.0]);
  assert_eq!(camera.world_to_screen(second).unwrap(), [475.0, 400.0]);
  assert_eq!(demo.selection, Some(second));
  demo
    .views
    .prepare(|_| panic!("unchanged view uploaded twice"))
    .unwrap();
}

/// An 800 by 600 window at 2× starts with 1600 by 1200 physical pixels.
/// Reset after the first resize must retain the initial framing. A later
/// resize must retain the zoom chosen by the user.
#[test]
fn startup_fits_the_first_drawable_surface() {
  let mut demo = CameraDemo::default();
  demo.views.resize(1600, 1200).unwrap();
  let first = demo.views.prepare(|_| Ok(())).unwrap().unwrap();
  let initial = first.view_projection_matrix();
  assert_eq!(first.world_to_screen([1.0, 0.0]).unwrap(), [950.0, 600.0]);
  click(&mut demo, 950.0, 600.0);
  assert_eq!(demo.selection, Some([1.0, 0.0]));

  demo
    .on_window_event(&WindowEvent::Resize {
      width: 1600,
      height: 1200,
    })
    .unwrap();
  press(&mut demo, VirtualKey::KeyR);
  demo.on_update(&Duration::ZERO).unwrap();
  let reset = demo.views.prepare(|_| Ok(())).unwrap().unwrap();
  assert_eq!(reset.view_projection_matrix(), initial);

  press(&mut demo, VirtualKey::KeyZ);
  demo.on_update(&Duration::ZERO).unwrap();
  demo.views.resize(1200, 900).unwrap();
  demo.views.resize(900, 1200).unwrap();
  let resized = demo.views.prepare(|_| Ok(())).unwrap().unwrap();
  assert_eq!(resized.zoom(), 300.0);
  assert_eq!(resized.world_to_screen([1.0, 0.0]).unwrap(), [750.0, 600.0]);
}

/// The two zero dimensions independently suspend both reads and draws.
/// A valid resize resumes only once the matching view uploads.
#[test]
fn suspended_window_waits_for_a_fresh_view() {
  for (width, height) in [(0, 800), (800, 0)] {
    let mut demo = attached_demo();
    demo
      .on_window_event(&WindowEvent::Resize { width, height })
      .unwrap();
    click(&mut demo, 400.0, 400.0);
    assert_eq!(demo.selection, None);
    assert!(demo
      .views
      .prepare(|_| panic!("uploaded while suspended"))
      .unwrap()
      .is_none());

    demo
      .on_window_event(&WindowEvent::Resize {
        width: 1200,
        height: 500,
      })
      .unwrap();
    click(&mut demo, 400.0, 400.0);
    assert_eq!(demo.selection, None);
    let camera = demo.views.prepare(|_| Ok(())).unwrap().unwrap();
    assert_eq!(camera.viewport().width, 1200);
    assert_eq!(camera.zoom(), 100.0);
    click(&mut demo, 700.0, 250.0);
    assert_eq!(demo.selection, Some([1.0, 0.0]));
  }
}

/// A failed upload skips the draw and keeps the previous pick transform.
/// The next successful attempt publishes the queued view exactly once.
#[test]
fn failed_upload_retains_the_previous_pick_transform() {
  let mut demo = attached_demo();
  press(&mut demo, VirtualKey::ArrowRight);
  demo.on_update(&Duration::ZERO).unwrap();
  assert_eq!(
    demo.views.prepare(|_| Err("write failed")).unwrap_err(),
    "write failed"
  );

  click(&mut demo, 400.0, 400.0);
  assert_eq!(demo.selection, Some([0.0, 0.0]));
  demo.views.prepare(|_| Ok(())).unwrap().unwrap();
  click(&mut demo, 400.0, 400.0);
  assert_eq!(demo.selection, Some([0.25, 0.0]));
}

/// Reset, zoom, and rotation retain their event order within one update.
#[test]
fn quarter_turn_places_the_square_below_center() {
  let mut demo = attached_demo();
  for key in [
    VirtualKey::ArrowLeft,
    VirtualKey::KeyR,
    VirtualKey::KeyZ,
    VirtualKey::KeyQ,
  ] {
    press(&mut demo, key);
  }
  demo.on_update(&Duration::ZERO).unwrap();
  let camera = demo.views.prepare(|_| Ok(())).unwrap().unwrap();
  assert_eq!(camera.world_to_screen([1.0, 0.0]).unwrap(), [400.0, 600.0]);
  click(&mut demo, 400.0, 600.0);
  let [x, y] = demo.selection.unwrap();
  assert_eq!(x, 1.0);
  assert!(y.abs() < 1e-4);
}
