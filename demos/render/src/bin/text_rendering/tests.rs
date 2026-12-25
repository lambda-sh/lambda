//! Exercise the native demo's callbacks without constructing a GPU.

use super::*;

/// Ensures a missing asset identifies the file in the selected directory.
///
/// # Panics
/// Fails if loading silently uses another directory or loses the filename.
#[test]
fn missing_font_reports_the_selected_asset_path() {
  let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("missing-fonts");
  assert!(matches!(
    Families::from_directory(&directory),
    Err(TextError::FontIo {path, ..})
      if path == directory.join("NotoSans-Regular.ttf")
  ));
}

/// Initializes a 2x layout through the public resize callback.
///
/// # Returns
/// The demo with labels, no active selection and frame zero.
///
/// # Panics
/// Panics if the fixture fonts or layout fail.
fn ready() -> Harbor {
  let mut demo = Harbor::default();
  demo
    .on_window_event(&WindowEvent::Resize {
      width: 2160,
      height: 1380,
    })
    .unwrap();
  return demo;
}

/// Sends an actual physical left-button down event.
///
/// # Arguments
/// - `demo`: Scene receiving the press.
/// - `point`: Physical cursor coordinates in the window.
///
/// # Panics
/// Panics if the callback rejects the coordinates.
fn press(demo: &mut Harbor, point: [f64; 2]) {
  let [x, y] = point;
  demo
    .on_mouse_event(&Mouse::Pressed {
      x,
      y,
      button: Button::Left,
      device_id: 0,
    })
    .unwrap();
}

/// Verifies that the composite shader and input inversion agree across runs.
///
/// # Panics
/// Panics on a missing layout, invalid pick or different logical selection.
#[test]
fn both_views_select_the_same_mixed_direction_intervals() {
  let mut demo = ready();
  let panel = demo.panel.as_ref().unwrap();
  assert!(panel.message.missing_ranges().is_empty());
  let [left, top, width, height] = panel.inset.map(f64::from);
  let mut intervals = Vec::new();
  let mut original = None;
  for inset in [false, true] {
    let cursor = |horizontal: f64| {
      if inset {
        return [
          left * 2160.0 + horizontal * width,
          top * 1380.0 + 364.0 * height,
        ];
      }
      return [horizontal, 364.0];
    };
    press(&mut demo, cursor(400.0));
    assert_eq!(demo.selection.as_ref().unwrap().drag, Some(inset));
    let [x, y] = cursor(125.0);
    demo
      .on_mouse_event(&Mouse::Moved {
        x,
        y,
        dx: 0.0,
        dy: 0.0,
        device_id: 0,
      })
      .unwrap();
    let selection = demo.selection.as_ref().unwrap();
    let range = selection.anchor..selection.caret.byte;
    let message = &demo.panel.as_ref().unwrap().message;
    message
      .selection_rects(range.clone(), &mut intervals)
      .unwrap();
    assert_eq!(intervals.len(), 2);
    assert!(message.text()[range.clone()].contains("lex 42"));
    if let Some(expected) = &original {
      assert_eq!(&range, expected);
    }
    original = Some(range);
    demo
      .on_mouse_event(&Mouse::Released {
        x,
        y,
        button: Button::Left,
        device_id: 0,
      })
      .unwrap();
    assert!(demo.selection.as_ref().unwrap().drag.is_none());
  }
  press(&mut demo, [10.0, 364.0]);
  assert!(demo.selection.is_none());
}

/// Reflow preserves source positions but invalidates old drag transforms.
///
/// # Panics
/// Panics if resize fails, a drag leaks or text does not wrap.
#[test]
fn resizing_reflows_and_suspends_picking_until_restore() {
  let mut demo = ready();
  press(&mut demo, [400.0, 364.0]);
  let caret = demo.selection.as_ref().unwrap().caret;
  assert_eq!(demo.panel.as_ref().unwrap().message.lines().len(), 1);

  demo
    .on_window_event(&WindowEvent::Resize {
      width: 1280,
      height: 900,
    })
    .unwrap();
  let panel = demo.panel.as_ref().unwrap();
  assert!(panel.message.lines().len() > 1);
  assert_eq!(panel.map.x + panel.map.width, 1280);
  assert!(panel.message.caret(caret).is_ok());
  assert!(demo.selection.as_ref().unwrap().drag.is_none());

  demo
    .on_window_event(&WindowEvent::Resize {
      width: 0,
      height: 0,
    })
    .unwrap();
  assert!(demo.panel.is_none());
  press(&mut demo, [100.0, 364.0]);
  assert_eq!(demo.selection.as_ref().unwrap().caret, caret);
  demo
    .on_window_event(&WindowEvent::Resize {
      width: 1080,
      height: 690,
    })
    .unwrap();
  assert_eq!(demo.panel.as_ref().unwrap().surface.width, 1080);
}

/// Initial sizing waits for a drawable surface. Later restores keep the
/// user's display choices even across repeated suspension notifications.
///
/// # Panics
/// Panics if resizing or input fails, or the restored settings change.
#[test]
fn restoring_keeps_the_selected_scale_and_technique() {
  let mut demo = Harbor::default();
  let suspended = WindowEvent::Resize {
    width: 0,
    height: 0,
  };
  demo.on_window_event(&suspended).unwrap();
  demo
    .on_window_event(&WindowEvent::Resize {
      width: 2160,
      height: 1380,
    })
    .unwrap();
  assert_eq!(demo.panel.as_ref().unwrap().scale, 2.0);

  for key in [VirtualKey::Digit3, VirtualKey::KeyS, VirtualKey::KeyS] {
    demo
      .on_keyboard_event(&Key::Pressed {
        scan_code: 0,
        virtual_key: Some(key),
      })
      .unwrap();
  }

  demo.on_window_event(&suspended).unwrap();
  demo.on_window_event(&suspended).unwrap();
  assert!(demo.panel.is_none());
  demo
    .on_window_event(&WindowEvent::Resize {
      width: 1080,
      height: 690,
    })
    .unwrap();
  let restored = demo.panel.as_ref().unwrap();
  assert_eq!(restored.scale, 1.5);
  assert_eq!(restored.technique, TextTechnique::Sdf);
}

/// Only the counter changes storage when another whole second passes.
///
/// # Panics
/// Panics if updates fail or any retained label is rebuilt.
#[test]
fn ticking_retains_the_message_and_map_layouts() {
  let mut demo = ready();
  let panel = demo.panel.as_ref().unwrap();
  let original = panel.counter.clone();
  let message = panel.message.clone();
  let street = panel.street.clone();
  let player = panel.player.clone();
  demo.on_update(&Duration::from_millis(900)).unwrap();
  assert_eq!(
    demo.panel.as_ref().unwrap().counter.text().as_ptr(),
    original.text().as_ptr()
  );

  demo.on_update(&Duration::from_millis(100)).unwrap();
  let panel = demo.panel.as_ref().unwrap();
  assert_eq!(panel.counter.text(), "Live   /   0001 s");
  for (before, after) in [
    (message, &panel.message),
    (street, &panel.street),
    (player, &panel.player),
  ] {
    assert_eq!(before.text().as_ptr(), after.text().as_ptr());
  }
}

/// Verifies camera replay and a forced technique at fractional scale.
///
/// # Panics
/// Panics if controls fail or route, scale or picking diverge.
#[test]
fn controls_freeze_and_reset_the_route_and_keep_picking_aligned() {
  let mut demo = ready();
  demo.on_update(&Duration::ZERO).unwrap();
  for key in [
    VirtualKey::Space,
    VirtualKey::Digit2,
    VirtualKey::Digit3,
    VirtualKey::KeyS,
    VirtualKey::KeyS,
    VirtualKey::KeyR,
  ] {
    demo
      .on_keyboard_event(&Key::Pressed {
        scan_code: 0,
        virtual_key: Some(key),
      })
      .unwrap();
  }
  demo.on_update(&Duration::ZERO).unwrap();
  assert_eq!(demo.frame, 0);
  let panel = demo.panel.as_ref().unwrap();
  assert_eq!(panel.technique, TextTechnique::Sdf);
  assert_eq!(panel.scale, 1.5);
  let camera = panel.camera(demo.frame).unwrap();
  assert_eq!(camera.zoom(), panel.scale);
  assert_ne!(
    camera.world_to_screen(PLAYER).unwrap(),
    panel.camera(120).unwrap().world_to_screen(PLAYER).unwrap()
  );
  press(&mut demo, [300.0, 273.0]);
  assert!(demo.selection.is_some());
}

/// Checks both directions of the font cycle and the retained scene state.
///
/// # Panics
/// Panics if the selected family fails to reach a label, a glyph is
/// missing, or the old drag transform survives a change of typeface.
#[test]
fn switching_fonts_reflows_all_labels_and_preserves_selection() {
  let mut demo = ready();
  demo
    .on_keyboard_event(&Key::Pressed {
      scan_code: 0,
      virtual_key: Some(VirtualKey::Digit3),
    })
    .unwrap();
  demo.on_update(&Duration::from_secs(7)).unwrap();
  press(&mut demo, [400.0, 364.0]);
  let caret = demo.selection.as_ref().unwrap().caret;
  let frame = demo.frame;
  let original = demo.panel.as_ref().unwrap().street.clone();

  for (key, expected) in [
    (VirtualKey::KeyF, "OpenMono"),
    (VirtualKey::ArrowRight, "Gohufont"),
    (VirtualKey::KeyF, "Geist Pixel Square"),
    (VirtualKey::ArrowRight, "Geist Pixel Grid"),
    (VirtualKey::KeyF, "Geist Pixel Circle"),
    (VirtualKey::ArrowRight, "Geist Pixel Triangle"),
    (VirtualKey::KeyF, "Geist Pixel Line"),
    (VirtualKey::KeyF, "Datatype"),
    (VirtualKey::KeyF, "Noto Sans"),
    (VirtualKey::ArrowLeft, "Datatype"),
    (VirtualKey::ArrowLeft, "Geist Pixel Line"),
    (VirtualKey::ArrowLeft, "Geist Pixel Triangle"),
    (VirtualKey::ArrowLeft, "Geist Pixel Circle"),
    (VirtualKey::ArrowLeft, "Geist Pixel Grid"),
    (VirtualKey::ArrowLeft, "Geist Pixel Square"),
  ] {
    demo
      .on_keyboard_event(&Key::Pressed {
        scan_code: 0,
        virtual_key: Some(key),
      })
      .unwrap();
    let (name, family) = &demo.families.as_ref().unwrap().latin[0];
    assert_eq!(*name, expected);
    let panel = demo.panel.as_ref().unwrap();
    assert_eq!(panel.counter.text(), "Live   /   0007 s");
    assert_eq!(panel.scale, 2.0);
    assert_eq!(panel.technique, TextTechnique::Sdf);
    assert_eq!(demo.frame, frame);
    let selection = demo.selection.as_ref().unwrap();
    assert_eq!(selection.caret, caret);
    assert_eq!(selection.drag, None);
    assert!(panel.message.caret(caret).is_ok());
    assert!(panel.message.missing_ranges().is_empty());

    for (layout, style) in [
      (&panel.player, FaceStyle::Bold),
      (&panel.street, FaceStyle::Bold),
      (&panel.counter, FaceStyle::Regular),
    ] {
      let reference = TextLayoutBuilder::new(family, 16.0)
        .build_spans(&[TextSpan::new(layout.text()).with_style(style)])
        .unwrap();
      assert!(layout.missing_ranges().is_empty());
      assert_eq!(layout.size(), reference.size());
      assert_eq!(layout.ink_bounds(), reference.ink_bounds());
    }
    if expected == "Noto Sans" {
      assert_eq!(panel.street.size(), original.size());
    } else {
      assert_ne!(panel.street.size(), original.size());
    }
  }
}

/// Verifies the actual demo inputs across all nine Latin selections.
///
/// # Panics
/// Panics if a face lacks demo characters, the markup prints literally,
/// or its styling differs from the corresponding typed spans.
#[test]
fn every_face_shows_the_rich_text_example() {
  for (name, family) in Families::load().unwrap().latin {
    let [literal, typed, parsed] = Panel::rich_text(&family).unwrap();
    let plain = TextLayoutBuilder::new(&family, 16.0)
      .build("Café 7")
      .unwrap();
    assert!(literal.text().contains("[size=22]"));
    assert!(literal.text().contains("[color=#00FFFF]"));
    assert_eq!(parsed.text(), plain.text());
    assert_eq!(parsed.text(), typed.text());
    assert_eq!(parsed.lines(), typed.lines(), "{name}");
    assert_eq!(parsed.ink_bounds(), typed.ink_bounds(), "{name}");
    assert!(parsed.size()[1] > plain.size()[1], "{name}");
    for layout in [literal, typed, parsed] {
      assert!(layout.missing_ranges().is_empty(), "{name}");
    }
  }
}

/// Checks that bold labels use real face variants where available.
///
/// # Panics
/// Panics if a demo font loses its bold face or a single-weight family
/// gains a synthetic weight. The letter A changes its ink bounds in all
/// three bold faces even when the advance stays fixed.
#[test]
fn bold_markup_selects_the_registered_weight() {
  for (name, family) in Families::load().unwrap().latin {
    let builder = TextLayoutBuilder::new(&family, 24.0);
    let regular = builder.build("A").unwrap();
    let bold = builder.build_markup("[b]A[/b]").unwrap();
    assert_eq!(bold.text(), regular.text());
    assert!(bold.missing_ranges().is_empty());
    assert_eq!(
      bold.ink_bounds() != regular.ink_bounds(),
      matches!(name, "Noto Sans" | "OpenMono" | "Gohufont"),
      "{name}"
    );
  }
}

/// Keeps the selector, title and large sample clear of the first rule.
///
/// # Panics
/// Panics if ink crosses another row, the sample crowds a label, a compact
/// hint loses the name, or rounding consumes the divider clearance.
#[test]
fn header_fits_each_face_at_all_display_scales() {
  for (name, family) in Families::load().unwrap().latin {
    for width in [164.0, 397.0] {
      let rows = Panel::header(&family, name, width).unwrap();
      let specimen = Panel::specimen(&family, &rows, width).unwrap();
      assert_eq!(specimen.is_some(), width == 397.0, "{name}");
      if let Some((sample, [left, top])) = specimen {
        assert!(sample.missing_ranges().is_empty());
        let bounds = sample.ink_bounds().unwrap();
        let start = left + bounds.origin[0];
        assert!((start + bounds.size[0] - width).abs() < 0.01, "{name}");
        assert!(top + bounds.origin[1] >= 8.0, "{name}");
        assert!(top + bounds.origin[1] + bounds.size[1] <= HEADER_HEIGHT - 8.0);
        for (layout, _) in &rows {
          let ink = layout.ink_bounds().unwrap();
          assert!(ink.origin[0] + ink.size[0] + 16.0 <= start, "{name}");
        }
      }
      let selector = &rows[2].0;
      assert!(selector.text().ends_with(name));
      assert!(selector.size()[0] <= width, "{name}");
      assert_eq!(selector.lines().len(), 1);
      for scale in [1.0_f32, 1.5, 2.0] {
        let mut previous_bottom = 0.0;
        for (layout, origin) in &rows {
          let bounds = layout.ink_bounds().unwrap();
          let top = (origin + bounds.origin[1]) * scale;
          assert!(top.floor() >= previous_bottom + 6.0, "{name}");
          previous_bottom = (top + bounds.size[1] * scale).ceil();
        }
        let rule = ((HEADER_HEIGHT - 0.6) * scale).floor();
        assert!(previous_bottom + 6.0 <= rule, "{name}");
      }
    }
  }
}
