//! Explore multilingual text and drag over the radio message in either view.
//! Press F or the arrow keys to compare fonts and Geist Pixel shapes.

#![allow(clippy::needless_return)]

use std::{
  path::Path,
  time::Duration,
};

use lambda::{
  component::Component,
  events::{
    Button,
    EventMask,
    Key,
    Mouse,
    VirtualKey,
    WindowEvent,
  },
  logging,
  render::{
    camera::{
      Camera2D,
      Camera2DBuilder,
    },
    command::RenderCommand,
    text::{
      TextBatch,
      TextDraw,
      TextTechnique,
    },
    viewport::{
      Viewport,
      ViewportBuilder,
    },
    RenderContext,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
  text::{
    FaceStyle,
    Font,
    FontFamily,
    TextAlign,
    TextError,
    TextLayout,
    TextLayoutBuilder,
    TextPosition,
    TextSpan,
  },
};

#[path = "text_rendering/graphics.rs"]
mod graphics;

use graphics::Graphics;

/// Player location on the map in world units.
const PLAYER: [f32; 2] = [-55.0, 78.0];
/// Shared highlight for the player and the sender in linear RGBA.
const GOLD: [f32; 4] = [1.0, 0.62, 0.15, 1.0];
/// Section headings in linear RGBA.
const MINT: [f32; 4] = [0.2, 0.88, 0.73, 1.0];
/// Secondary text in linear RGBA.
const MUTED: [f32; 4] = [0.46, 0.59, 0.73, 1.0];
/// First line of the selectable message in logical pixels.
const MESSAGE_TOP: f32 = 158.0;
/// Shared horizontal inset in logical pixels.
const MARGIN: f32 = 28.0;
/// First horizontal rule in `harbor.frag`, in logical pixels.
const HEADER_HEIGHT: f32 = 106.0;

/// Keep font identities stable for cached glyphs across window resizes.
struct Families {
  /// Named Latin families in cycling order. The first is active.
  latin: [(&'static str, FontFamily); 9],
  /// Primary family of the mixed-direction radio message.
  arabic: FontFamily,
}

impl Families {
  /// Loads the scene's faces once, independent of the working directory.
  ///
  /// Prefer assets beside a standalone executable. Cargo builds use the
  /// demo's source directory when no adjacent font directory exists.
  ///
  /// # Returns
  /// Nine Latin selections in cycling order and the Arabic family.
  ///
  /// # Errors
  /// Propagates the failing file path and the read or parse error.
  fn load() -> Result<Self, TextError> {
    let assets = std::env::current_exe()
      .ok()
      .and_then(|path| path.parent().map(|root| root.join("assets/fonts")))
      .filter(|directory| directory.is_dir())
      .unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts")
      });
    return Self::from_directory(&assets);
  }

  /// Registers real bold faces where the demo includes a second weight.
  ///
  /// # Arguments
  /// - `directory` - Directory containing the original TrueType files.
  ///
  /// # Returns
  /// A retained set of families ready for layout and font switching.
  ///
  /// # Errors
  /// Reports a missing, unreadable or unsupported font with its path.
  fn from_directory(directory: &Path) -> Result<Self, TextError> {
    let load = |name: &str| Font::from_file(&directory.join(name));
    let family =
      |regular: &str, bold: Option<&str>| -> Result<FontFamily, TextError> {
        let mut family = FontFamily::new(&load(regular)?);
        if let Some(bold) = bold {
          family = family.with_face(FaceStyle::Bold, &load(bold)?);
        }
        return Ok(family);
      };
    let latin = [
      (
        "Noto Sans",
        family("NotoSans-Regular.ttf", Some("NotoSans-Bold.ttf"))?,
      ),
      (
        "OpenMono",
        family("OpenMono-Regular.ttf", Some("OpenMono-Bold.ttf"))?,
      ),
      (
        "Gohufont",
        family(
          "gohufont-regular-14px-square.ttf",
          Some("gohufont-bold-14px-square.ttf"),
        )?,
      ),
      // Vercel publishes each pixel shape as a separate regular face.
      ("Geist Pixel Square", family("GeistPixel-Square.ttf", None)?),
      ("Geist Pixel Grid", family("GeistPixel-Grid.ttf", None)?),
      ("Geist Pixel Circle", family("GeistPixel-Circle.ttf", None)?),
      (
        "Geist Pixel Triangle",
        family("GeistPixel-Triangle.ttf", None)?,
      ),
      ("Geist Pixel Line", family("GeistPixel-Line.ttf", None)?),
      ("Datatype", family("Datatype[wdth,wght].ttf", None)?),
    ];
    let arabic = family("NotoSansArabic-Regular.ttf", None)?;
    return Ok(Self { latin, arabic });
  }
}

/// Labels retained between changes to the panel geometry and settings.
struct Panel {
  /// Font retained for the once-per-second counter.
  latin: FontFamily,
  /// Fixed screen content, including both rich text examples.
  labels: TextBatch,
  /// Current counter independent of all other content.
  counter: TextLayout,
  /// Mixed-direction paragraph used for measuring and picking.
  message: TextLayout,
  /// Exact placement used for both drawing and inverse mapping.
  placement: TextDraw,
  /// Name that stays upright when the map rotates.
  player: TextLayout,
  /// Street name that turns with its road.
  street: TextLayout,
  /// The full offscreen target in physical pixels.
  surface: Viewport,
  /// Camera bounds to the right of the fixed panel.
  map: Viewport,
  /// Visible portion of the message in physical pixels.
  clip: Viewport,
  /// Normalized inset origin and size shared with the composite shader.
  inset: [f32; 4],
  /// Physical pixels per layout pixel.
  scale: f32,
  /// Override applied to all three placements.
  technique: TextTechnique,
}

impl Panel {
  /// Spaces the header rows by their visible ink above the first rule.
  ///
  /// # Arguments
  /// - `family` - Selected Latin face and any matching bold face.
  /// - `name` - Family name displayed beside the shortcut.
  /// - `width` - Available logical width inside the sidebar margins.
  ///
  /// # Returns
  /// Three labels with their top origins in logical pixels.
  ///
  /// # Errors
  /// Propagates layout errors from any row.
  fn header(
    family: &FontFamily,
    name: &str,
    width: f32,
  ) -> Result<[(TextLayout, f32); 3], TextError> {
    let small = TextLayoutBuilder::new(family, 12.0);
    let title = TextLayoutBuilder::new(family, 24.0)
      .build_markup("[b]Hello World[/b]")?;
    // Both spans share the font's baseline, including at mixed sizes.
    let control = |hint, size| {
      return small.build_spans(&[
        TextSpan::new(hint).with_color(MUTED),
        TextSpan::new(name).with_size(size).with_color(GOLD),
      ]);
    };
    let mut selector = control("F  Next font    ", 16.0)?;
    if selector.size()[0] > width {
      selector = control("[F]  ", 12.0)?;
    }
    let mut rows = [
      (small.build("LAMBDA    /    TEXT RENDERING")?, 0.0),
      (title, 0.0),
      (selector, 0.0),
    ];
    let height: f32 = rows
      .iter()
      .filter_map(|(layout, _)| layout.ink_bounds())
      .map(|bounds| bounds.size[1])
      .sum();
    let gap = (HEADER_HEIGHT - height) / (rows.len() + 1) as f32;
    let mut next = gap;
    for (layout, top) in &mut rows {
      if let Some(bounds) = layout.ink_bounds() {
        *top = next - bounds.origin[1];
        next += bounds.size[1] + gap;
      }
    }
    return Ok(rows);
  }

  /// Shows the selected face at a size that reveals individual pixel shapes.
  ///
  /// # Arguments
  /// - `family` - Current Latin family.
  /// - `rows` - Header labels to keep clear of the sample.
  /// - `width` - Available logical width inside the sidebar margins.
  ///
  /// # Returns
  /// The right-aligned sample and its origin relative to the header, or
  /// `None` when the ink would crowd a label or cross the divider.
  ///
  /// # Errors
  /// Propagates layout errors for the sample.
  fn specimen(
    family: &FontFamily,
    rows: &[(TextLayout, f32)],
    width: f32,
  ) -> Result<Option<(TextLayout, [f32; 2])>, TextError> {
    let edge = rows
      .iter()
      .filter_map(|(layout, _)| layout.ink_bounds())
      .map(|ink| ink.origin[0] + ink.size[0])
      .fold(0.0, f32::max);
    let sample = TextLayoutBuilder::new(family, 72.0).build("Aa")?;
    let Some(ink) = sample.ink_bounds() else {
      return Ok(None);
    };
    let left = width - ink.size[0];
    let top = (HEADER_HEIGHT - ink.size[1]) / 2.0;
    if left < edge + 16.0 || top < 8.0 {
      return Ok(None);
    }
    return Ok(Some((sample, [left - ink.origin[0], top - ink.origin[1]])));
  }

  /// Compares literal tags with identical styles from spans and markup.
  ///
  /// Size and color work even for families with one text weight.
  /// The header and map labels separately request bold.
  ///
  /// # Arguments
  /// - `family` - Current Latin family for all three rows.
  ///
  /// # Returns
  /// The literal source, the typed example and its parsed equivalent.
  ///
  /// # Errors
  /// Propagates markup or layout failures.
  fn rich_text(family: &FontFamily) -> Result<[TextLayout; 3], TextError> {
    let source = "[size=22]Café[/size] [color=#00FFFF]7[/color]";
    let body = TextLayoutBuilder::new(family, 16.0);
    let typed = body.build_spans(&[
      TextSpan::new("Café").with_size(22.0),
      TextSpan::new(" "),
      TextSpan::new("7").with_color([0.0, 1.0, 1.0, 1.0]),
    ])?;
    return Ok([
      TextLayoutBuilder::new(family, 12.0).build(source)?,
      typed,
      body.build_markup(source)?,
    ]);
  }

  /// Lays out the scene for a usable surface.
  ///
  /// # Arguments
  /// - `families`: Shared fonts that survive reflow.
  /// - `width`, `height`: Physical surface extent, at least two by one.
  /// - `scale`: Positive display scale.
  /// - `technique`: Current renderer setting.
  /// - `seconds`: Value to restore after resizing.
  ///
  /// # Returns
  /// Retained text, transforms and clip rectangles ready for drawing.
  ///
  /// # Errors
  /// Propagates layout errors.
  fn new(
    families: &Families,
    width: u32,
    height: u32,
    scale: f32,
    technique: TextTechnique,
    seconds: u64,
  ) -> Result<Self, TextError> {
    let (font_name, latin) = &families.latin[0];
    let split = (width as f32 * 0.42).min(480.0 * scale).round() as u32;
    let surface = ViewportBuilder::new().build(width, height);
    let sidebar = ViewportBuilder::new().build(split, height);
    let map = ViewportBuilder::new()
      .with_coordinates(split as i32, 0)
      .build(width - split, height);
    let margin = (MARGIN * scale).round() as u32;
    let clip = ViewportBuilder::new()
      .with_coordinates(margin as i32, (MESSAGE_TOP * scale) as i32)
      .build(split.saturating_sub(2 * margin), (106.0 * scale) as u32);
    let message = TextLayoutBuilder::new(&families.arabic, 24.0)
      .with_language("ar")
      .with_fallback(latin)
      .with_align(TextAlign::Left)
      .with_width((clip.width as f32 / scale).max(1.0))
      .build_spans(&[
        TextSpan::new("سجّل "),
        TextSpan::new("Alex")
          .with_style(FaceStyle::Bold)
          .with_color(GOLD),
        TextSpan::new(" 42 نقطة في الميناء"),
      ])?;
    let placement = TextDraw::screen(&message, [clip.x as f32, clip.y as f32])
      .with_scale(scale)
      .with_clip(&clip)
      .with_technique(technique);

    let small = TextLayoutBuilder::new(latin, 12.0);
    let body = TextLayoutBuilder::new(latin, 16.0);
    let large = TextLayoutBuilder::new(latin, 24.0);
    let mut labels = TextBatch::new();
    let mut label = |layout: TextLayout, left: f32, top: f32, color| {
      labels.push(
        TextDraw::screen(&layout, [left * scale, top * scale])
          .with_scale(scale)
          .with_clip(&sidebar)
          .with_tint(color)
          .with_technique(technique),
      );
    };
    let width = clip.width as f32 / scale;
    let rows = Self::header(latin, font_name, width)?;
    if let Some((sample, [left, top])) = Self::specimen(latin, &rows, width)? {
      label(sample, MARGIN + left, top, MINT);
    }
    let [(heading, heading_top), (title, title_top), (selector, selector_top)] =
      rows;
    label(heading, MARGIN, heading_top, MINT);
    label(title, MARGIN, title_top, [1.0; 4]);
    label(selector, MARGIN, selector_top, [1.0; 4]);
    label(
      small.build("RADIO   /   DRAG TO SELECT")?,
      MARGIN,
      129.0,
      MINT,
    );
    let [literal, typed, parsed] = Self::rich_text(latin)?;
    label(
      small.build("RICH TEXT   /   LITERAL SOURCE")?,
      MARGIN,
      291.0,
      MINT,
    );
    label(literal, MARGIN, 318.0, MUTED);
    for (name, sample, top) in
      [("Spans", typed, 350.0), ("Markup", parsed, 388.0)]
    {
      let caption = body.build(name)?;
      let baseline = |layout: &TextLayout| {
        return layout.lines().first().map_or(0.0, |line| line.baseline);
      };
      let caption_top = top + baseline(&sample) - baseline(&caption);
      label(caption, MARGIN, caption_top, MUTED);
      label(sample, 132.0, top, [1.0; 4]);
    }

    let mode = match technique {
      TextTechnique::Auto => "Auto",
      TextTechnique::Bitmap => "Bitmap",
      TextTechnique::Sdf => "SDF",
    };
    label(small.build("RENDERING")?, MARGIN, 459.0, MINT);
    label(
      body.build(&format!("{mode}    /    {scale:.1}x"))?,
      MARGIN,
      486.0,
      GOLD,
    );
    label(
      small.build("1  Auto      2  Bitmap      3  SDF")?,
      MARGIN,
      527.0,
      MUTED,
    );
    label(
      small.build("S  Scale     Space  Pause     R  Reset")?,
      MARGIN,
      553.0,
      MUTED,
    );
    labels.push(
      TextDraw::screen(
        &large.build_markup("[b]North Harbor[/b]")?,
        [split as f32 + MARGIN * scale, 22.0 * scale],
      )
      .with_scale(scale)
      .with_technique(technique)
      .with_clip(&map),
    );

    return Ok(Self {
      counter: Self::clock(latin, seconds)?,
      message,
      placement,
      player: body.build_markup("[b]Mira[/b]")?,
      street: body.build_markup("[b]HARBOR AVENUE[/b]")?,
      labels,
      latin: latin.clone(),
      surface,
      map,
      clip,
      scale,
      technique,
      inset: [0.65, 0.64, 0.32, 0.32],
    });
  }

  /// Formats the elapsed play time independently of the rest of the panel.
  ///
  /// # Arguments
  /// - `latin`: Family covering the digits and caption.
  /// - `seconds`: Whole seconds since launch.
  ///
  /// # Returns
  /// A screen label for the current second.
  ///
  /// # Errors
  /// Propagates text layout errors.
  fn clock(latin: &FontFamily, seconds: u64) -> Result<TextLayout, TextError> {
    return TextLayoutBuilder::new(latin, 16.0)
      .build(&format!("Live   /   {seconds:04} s"));
  }

  /// Repeats a smooth camera orbit every 960 updates.
  ///
  /// # Arguments
  /// - `frame`: Current update index on the route.
  ///
  /// # Returns
  /// A camera with zoom between half and twice the display scale.
  ///
  /// # Errors
  /// Returns a description of invalid camera parameters.
  fn camera(&self, frame: u32) -> Result<Camera2D, String> {
    let phase = frame as f32 * std::f32::consts::TAU / 960.0;
    return Camera2DBuilder::new()
      .with_rotation_in_turns(phase.sin() * 0.085)
      .with_zoom(self.scale * 2.0_f32.powf((phase * 2.0).sin()))
      .build(&self.map)
      .map_err(|error| error.to_string());
  }

  /// Collects camera-relative draws in painter's order.
  ///
  /// # Arguments
  /// - `camera`: Current map view.
  ///
  /// # Returns
  /// The street centered on its road and the upright player label.
  fn map_labels(&self, camera: &Camera2D) -> TextBatch {
    let [width, height] = self.street.size();
    let mut batch = TextBatch::new();
    batch.push(
      TextDraw::world(&self.street, camera, [-width * 0.5, height * 0.5])
        .with_technique(self.technique),
    );
    batch.push(
      TextDraw::anchored(&self.player, camera, PLAYER)
        .with_scale(self.scale)
        .with_technique(self.technique)
        .with_tint(GOLD),
    );
    return batch;
  }

  /// Recovers a scene point from either copy of the offscreen image.
  ///
  /// # Arguments
  /// - `point`: Physical mouse coordinates.
  /// - `inset`: Whether the drag started on the smaller copy.
  ///
  /// # Returns
  /// Physical target pixels, extrapolated while dragging past the image.
  fn scene_point(&self, point: [f64; 2], inset: bool) -> [f64; 2] {
    if !inset {
      return point;
    }
    let [left, top, width, height] = self.inset.map(f64::from);
    return [
      (point[0] - left * f64::from(self.surface.width)) / width,
      (point[1] - top * f64::from(self.surface.height)) / height,
    ];
  }

  /// Locates a valid caret using the displayed text transform.
  ///
  /// # Arguments
  /// - `point`: Physical mouse coordinates.
  /// - `drag`: The original view for a drag or `None` on a new press.
  ///
  /// # Returns
  /// The caret and whether it belongs to the inset, or `None` for a press
  /// outside the visible message.
  ///
  /// # Errors
  /// Propagates invalid coordinate and hit test errors.
  fn pick(
    &self,
    point: [f64; 2],
    drag: Option<bool>,
  ) -> Result<Option<(TextPosition, bool)>, TextError> {
    let [left, top, width, height] = self.inset.map(f64::from);
    let horizontal = point[0] / f64::from(self.surface.width);
    let vertical = point[1] / f64::from(self.surface.height);
    let inset = drag.unwrap_or(
      (left..left + width).contains(&horizontal)
        && (top..top + height).contains(&vertical),
    );
    let target = self.scene_point(point, inset);
    let local = self.placement.to_local(target)?;
    if drag.is_none()
      && (!(0.0..self.clip.width as f32 / self.scale).contains(&local[0])
        || !(0.0
          ..self.message.size()[1].min(self.clip.height as f32 / self.scale))
          .contains(&local[1]))
    {
      return Ok(None);
    }
    return Ok(Some((self.message.hit_test(local)?, inset)));
  }
}

/// Keeps selection in logical text order across reflow.
struct Selection {
  /// Byte offset at the initial press.
  anchor: usize,
  /// Last caret including its wrap affinity.
  caret: TextPosition,
  /// View captured at press until release or cancellation.
  drag: Option<bool>,
}

/// Runs the harbor scene through normal application callbacks.
#[derive(Default)]
struct Harbor {
  /// Loaded faces retained even while the surface is suspended.
  families: Option<Families>,
  /// Scale and technique of the last successful layout, even when suspended.
  display: Option<(f32, TextTechnique)>,
  /// Current retained labels, absent while the window is minimized.
  panel: Option<Panel>,
  /// Attached resources shared by both passes.
  graphics: Option<Graphics>,
  /// Active selection, absent before a successful press.
  selection: Option<Selection>,
  /// Play clock independent of the camera.
  elapsed: Duration,
  /// Update index on the repeatable camera path.
  frame: u32,
  /// Whether camera motion is paused.
  paused: bool,
}

impl Harbor {
  /// Reflows the text and ends any drag that used the old geometry.
  ///
  /// # Arguments
  /// - `width`, `height`: Physical surface dimensions.
  /// - `scale`: Desired logical-to-physical scale.
  /// - `technique`: Image choice for every label.
  ///
  /// # Returns
  /// Success once the new labels are ready or rendering is suspended.
  ///
  /// # Errors
  /// Reports font loading and layout failures.
  fn rebuild(
    &mut self,
    width: u32,
    height: u32,
    scale: f32,
    technique: TextTechnique,
  ) -> Result<(), String> {
    if let Some(selection) = &mut self.selection {
      selection.drag = None;
    }
    if width < 2 || height == 0 {
      self.panel = None;
      return Ok(());
    }

    let families = match &self.families {
      Some(families) => families,
      None => self
        .families
        .insert(Families::load().map_err(|error| error.to_string())?),
    };
    let panel = Panel::new(
      families,
      width,
      height,
      scale,
      technique,
      self.elapsed.as_secs(),
    )
    .map_err(|error| error.to_string())?;

    self.panel = Some(panel);
    self.display = Some((scale, technique));
    return Ok(());
  }
}

impl Component<ComponentResult, String> for Harbor {
  /// Initializes the text and offscreen resources.
  ///
  /// # Arguments
  /// - `context`: Renderer supplying the initial physical surface size.
  ///
  /// # Returns
  /// Success once the scene can render.
  ///
  /// # Errors
  /// Reports layout or graphics setup failures.
  fn on_attach(
    &mut self,
    context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    let (width, height) = context.surface_size();
    self.on_window_event(&WindowEvent::Resize { width, height })?;
    self.graphics = Some(Graphics::new(context)?);
    return Ok(ComponentResult::Success);
  }

  /// Releases the scene when the component detaches.
  ///
  /// # Arguments
  /// - `_context`: Renderer that owns the attached resources.
  ///
  /// # Returns
  /// Success after releasing local handles.
  ///
  /// # Errors
  /// Detachment cannot fail.
  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    *self = Self::default();
    return Ok(ComponentResult::Success);
  }

  /// Requests input and resize events.
  ///
  /// # Returns
  /// All event classes used by the harbor.
  fn event_mask(&self) -> EventMask {
    return EventMask::MOUSE | EventMask::KEYBOARD | EventMask::WINDOW;
  }

  /// Matches the layout to the new surface size.
  ///
  /// # Arguments
  /// - `event`: Window notification with physical dimensions on resize.
  ///
  /// # Returns
  /// Success for ignored events, suspension or completed reflow.
  ///
  /// # Errors
  /// Reports font or layout failures.
  fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
    if let WindowEvent::Resize { width, height } = *event {
      let initial_scale = if width >= 1800 && height >= 1180 {
        2.0
      } else {
        1.0
      };
      let (scale, technique) =
        self.display.unwrap_or((initial_scale, TextTechnique::Auto));
      return self.rebuild(width, height, scale, technique);
    }
    return Ok(());
  }

  /// Changes the Latin typeface, camera route, display scale or technique.
  ///
  /// # Arguments
  /// - `event`: Physical key notification.
  ///
  /// # Returns
  /// Success when the command is applied or ignored.
  ///
  /// # Errors
  /// Returns failures rebuilding labels after a setting change.
  fn on_keyboard_event(&mut self, event: &Key) -> Result<(), String> {
    let (
      Some(panel),
      Some(families),
      Key::Pressed {
        virtual_key: Some(key),
        ..
      },
    ) = (&self.panel, &mut self.families, event)
    else {
      return Ok(());
    };
    let mut scale = panel.scale;
    let mut technique = panel.technique;
    let previous_font = families.latin[0].0;
    match key {
      VirtualKey::KeyF | VirtualKey::ArrowRight => {
        families.latin.rotate_left(1)
      }
      VirtualKey::ArrowLeft => families.latin.rotate_right(1),
      VirtualKey::Digit1 => technique = TextTechnique::Auto,
      VirtualKey::Digit2 => technique = TextTechnique::Bitmap,
      VirtualKey::Digit3 => technique = TextTechnique::Sdf,
      VirtualKey::KeyS => scale = if scale >= 2.0 { 1.0 } else { scale + 0.5 },
      VirtualKey::Space => self.paused = !self.paused,
      VirtualKey::KeyR => self.frame = 0,
      _ => {}
    }
    if previous_font != families.latin[0].0
      || scale != panel.scale
      || technique != panel.technique
    {
      return self.rebuild(
        panel.surface.width,
        panel.surface.height,
        scale,
        technique,
      );
    }
    return Ok(());
  }

  /// Starts a selection inside the message or extends a captured drag.
  ///
  /// # Arguments
  /// - `event`: Physical pointer event from the window.
  ///
  /// # Returns
  /// Success after updating or ignoring the pointer.
  ///
  /// # Errors
  /// Reports invalid coordinate or text geometry queries.
  fn on_mouse_event(&mut self, event: &Mouse) -> Result<(), String> {
    let Some(panel) = &self.panel else {
      return Ok(());
    };
    match *event {
      Mouse::Pressed {
        button: Button::Left,
        x,
        y,
        ..
      } => {
        self.selection = panel
          .pick([x, y], None)
          .map_err(|error| error.to_string())?
          .map(|(caret, inset)| Selection {
            anchor: caret.byte,
            caret,
            drag: Some(inset),
          });
      }
      Mouse::Moved { x, y, .. }
      | Mouse::Released {
        button: Button::Left,
        x,
        y,
        ..
      } => {
        if let Some(selection) = &mut self.selection {
          if selection.drag.is_some() {
            if let Some((caret, _)) = panel
              .pick([x, y], selection.drag)
              .map_err(|error| error.to_string())?
            {
              selection.caret = caret;
            }
            if matches!(event, Mouse::Released { .. }) {
              selection.drag = None;
            }
          }
        }
      }
      Mouse::LeftWindow { .. } => {
        if let Some(selection) = &mut self.selection {
          selection.drag = None;
        }
      }
      _ => {}
    }
    return Ok(());
  }

  /// Advances the route and changes just the elapsed label on a tick.
  ///
  /// # Arguments
  /// - `elapsed`: Time since the previous update.
  ///
  /// # Returns
  /// Success after updating the play clock and camera.
  ///
  /// # Errors
  /// Reports counter layout failures.
  fn on_update(
    &mut self,
    elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    if !self.paused {
      self.frame = (self.frame + 1) % 960;
    }
    let before = self.elapsed.as_secs();
    self.elapsed += *elapsed;
    if let Some(panel) = &mut self.panel {
      if self.elapsed.as_secs() != before {
        panel.counter = Panel::clock(&panel.latin, self.elapsed.as_secs())
          .map_err(|error| error.to_string())?;
      }
    }
    return Ok(ComponentResult::Success);
  }

  /// Records one offscreen scene and its two views.
  ///
  /// # Arguments
  /// - `context`: Active renderer used to resize the offscreen target.
  ///
  /// # Returns
  /// The complete command list, empty while suspended or on failure.
  fn on_render(&mut self, context: &mut RenderContext) -> Vec<RenderCommand> {
    let (Some(graphics), Some(panel)) = (&self.graphics, &self.panel) else {
      return Vec::new();
    };
    return graphics
      .draw(context, panel, self.frame, self.selection.as_ref())
      .unwrap_or_else(|error| {
        logging::error!("Cannot draw harbor: {}", error);
        return Vec::new();
      });
  }
}

/// Opens a resizable interactive text demonstration.
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("Lambda Text")
    .with_window_configured_as(|window| {
      return window
        .with_dimensions(1080, 690)
        .with_name("Lambda Text / North Harbor");
    })
    .with_component(|runtime, demo: Harbor| (runtime, demo))
    .build();
  start_runtime(runtime);
}

#[cfg(test)]
#[path = "text_rendering/tests.rs"]
mod tests;
