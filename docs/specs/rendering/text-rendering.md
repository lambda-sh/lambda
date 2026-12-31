---
title: "GPU Text Rendering and Layout"
document_id: "rendering-text-2026-12-22"
status: "draft"
created: "2026-12-22T21:12:12Z"
last_updated: "2026-12-25T22:38:53Z"
version: "0.1.10"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "5fa12efbdb142d9d2fa2bb70abbfb30e3501c1e5"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["spec", "rendering", "text", "ui"]
---

# GPU Text Rendering and Layout

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
    - [Example](#example)
  - [Behavior](#behavior)
    - [Fonts and paragraph layout](#fonts-and-paragraph-layout)
    - [Spans and markup](#spans-and-markup)
    - [Carets and selection](#carets-and-selection)
    - [Placement and picking](#placement-and-picking)
    - [Glyphs and drawing](#glyphs-and-drawing)
  - [Validation and Errors](#validation-and-errors)
  - [Cargo Features](#cargo-features)
  - [Environment Variables](#environment-variables)
- [Constraints and Rules](#constraints-and-rules)
- [Performance Considerations](#performance-considerations)
  - [Efficiency gates](#efficiency-gates)
  - [Benchmark baselines](#benchmark-baselines)
- [Requirements Checklist](#requirements-checklist)
- [Verification and Testing](#verification-and-testing)
  - [Automated checks](#automated-checks)
  - [Benchmark checks](#benchmark-checks)
  - [Manual checks](#manual-checks)
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

Modern game engines use text to tell players what is happening and what
they can do next. A heads-up display shows health and ammunition, menus
explain controls, subtitles carry dialogue, and labels identify players
in the world. A renderer must keep those labels legible as the camera
moves and update a score without rebuilding the rest of the display.

With [Lambda's text API](../../rendering.md#text-in-a-color-pass),
developers can use their game's fonts to display scores, wrap translated
subtitles to fit the screen and keep player names readable as the camera
zooms. They can also make names in chat clickable. The same layout that
displays a message maps a click back to the text, so the game can identify
the selected name even after the message wraps.

## Scope

- Load TrueType and OpenType fonts and support multiple sizes and faces.
  Extend [#143](https://github.com/lambda-sh/lambda/issues/143) and
  [#145](https://github.com/lambda-sh/lambda/issues/145) to multilingual
  shaping, font fallback, mixed reading directions, styled spans, optional
  markup, wrapping, alignment, and selection geometry in the first release.
- Combine the [dynamic glyph atlas](https://github.com/lambda-sh/lambda/issues/144),
  [batched drawing](https://github.com/lambda-sh/lambda/issues/146), and
  [signed distance fields](https://github.com/lambda-sh/lambda/issues/147)
  behind one API. Support screen, world-anchored, and 2D world text.
- Enforce work and memory limits. Establish timing thresholds from
  repeatable measurements on reference hardware.

The [label](https://github.com/lambda-sh/lambda/issues/151) and
[text input](https://github.com/lambda-sh/lambda/issues/154) widgets own
focus, editing, selection state, keyboard and input method events, and
clipboard access. The renderer supplies geometry. Vertical writing, 3D
perspective text, inline images, color glyph layers, system font discovery,
and multichannel distance fields are outside this first contract.

## Terminology

- A **grapheme** is an extended grapheme cluster, a user-perceived
  character such as a letter with a combining accent. A **glyph** is a
  shape selected from a font. Shaping maps source ranges to positioned
  glyphs. Several characters may share a glyph, called a ligature.
- A **span** pairs a piece of text with style overrides. A **layout** owns
  the resulting lines, glyphs, and mapping to the visible UTF-8 string.
  **Affinity** selects a side of a text boundary with two visual positions.
- An **atlas** packs glyph images into texture pages so the graphics
  processing unit (GPU) can reuse them across frames. A bitmap records
  pixel coverage. A **signed distance field** (SDF) records distance from
  an edge so the shader can reconstruct coverage at different scales.
- A **warm** workload has reusable layouts, pipelines, and buffer capacity
  and all required glyph keys resident. A **cold** workload begins with
  empty caches. A changed font, image size, or technique can cause a miss.

## Architecture Overview

```text
literal text     typed spans     optional markup
     |                |                 |
     +----------------+-----------------+
                      v
          TextLayoutBuilder + fonts
                      |
         shared immutable TextLayout ---> measure, hit test, select
                      |
         TextDraw + placement + clip
                      |
           TextBatch in a color pass
                      |
          RenderContext preparation <--> per-device glyph atlas
                      |
          ordered instanced quads ---> surface or offscreen target
```

**Layout.** `lambda-rs` owns public Rust values, span and markup rules,
source indices, and interaction geometry. `lambda-rs-platform` wraps font
decoding, Unicode analysis, shaping, and glyph image generation. Return
Lambda-owned data across this boundary. A layout retains its fonts and
glyph IDs. Resolve texture coordinates during draw preparation so atlas
eviction cannot invalidate measurements or saved commands.

**Rendering.** The [runtime](../../../crates/lambda-rs/src/runtimes/application/mod.rs)
passes each component's command list to
[`RenderContext::try_render`](../../../crates/lambda-rs/src/render/mod.rs).
Record scene and overlay together for a single presentation. The context
owns lazy, device-local caches and reusable preparation storage. Under
the [winit 0.30 lifecycle](../../rendering.md#windowing-and-input), the
runtime creates its window and renderer on first resume. A later resume
with the same context MUST retain the atlas. Defer text resources on the
device until the first draw so applications that only measure text pay
no GPU storage cost for it.

The platform layer supplies checked single-channel texture writes. The
[texture builder](../../../crates/lambda-rs/src/render/texture.rs) takes
initial four-channel data. Keep the new atlas format internal.

**Design precedents.** Use [Bevy's spans](https://bevy.org/examples-webgpu/ui-user-interface/text/)
for independently styled content and [Godot's paragraph queries](https://docs.godotengine.org/en/stable/classes/class_textparagraph.html#class-textparagraph-method-hit-test)
for picking. [Unity's font atlas guidance](https://docs.unity.com/en-us/engine/6000.7/manual/best-practice-guides/bpg-uiad-index/text)
informs the choice to populate glyphs on demand. The hybrid policy follows
[Unreal's guidance on scale and fine detail](https://dev.epicgames.com/documentation/en-us/unreal-engine/using-signed-distance-field-text-rendering-in-unreal-engine).
Each precedent informs the Lambda API without requiring the other
engine's scene model or markup syntax.

## Design

### API Surface

The signatures below summarize the public API. Fields are private
unless shown. Builder setters consume and return `Self`. Repeated scalar
settings replace earlier values. Inputs passed by reference are copied or
retained through shared ownership before the call returns.

**Fonts and layout** live in `lambda::text` under `text-layout`.

```rust
impl Font {
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, TextError>;
  pub fn from_file(path: &std::path::Path) -> Result<Self, TextError>;
}

pub enum FaceStyle { Regular, Bold, Italic, BoldItalic }

impl FontFamily {
  pub fn new(regular: &Font) -> Self;
  pub fn with_face(self, style: FaceStyle, font: &Font) -> Self;
}

pub enum TextDirection { Auto, LeftToRight, RightToLeft }
pub enum TextWrap { None, Word, Grapheme }
pub enum TextAlign { Start, Center, End, Left, Right }
pub enum VerticalAlign { Top, Middle, Bottom }

impl TextSpan {
  pub fn new(text: &str) -> Self;
  pub fn with_family(self, family: &FontFamily) -> Self;
  pub fn with_style(self, style: FaceStyle) -> Self;
  pub fn with_size(self, size: f32) -> Self;
  pub fn with_color(self, color: [f32; 4]) -> Self;
}

impl TextLayoutBuilder {
  pub fn new(family: &FontFamily, size: f32) -> Self;
  pub fn with_fallback(self, family: &FontFamily) -> Self;
  pub fn with_language(self, language: &str) -> Self;
  pub fn with_direction(self, direction: TextDirection) -> Self;
  pub fn with_width(self, width: f32) -> Self;
  pub fn with_height(self, height: f32) -> Self;
  pub fn with_wrap(self, wrap: TextWrap) -> Self;
  pub fn with_align(self, align: TextAlign) -> Self;
  pub fn with_vertical_align(self, align: VerticalAlign) -> Self;
  pub fn build(&self, text: &str) -> Result<TextLayout, TextError>;
  pub fn build_spans(
    &self,
    spans: &[TextSpan],
  ) -> Result<TextLayout, TextError>;
  // Available with text-markup.
  pub fn build_markup(&self, source: &str) -> Result<TextLayout, TextError>;
}
```

**Geometry** also lives in `lambda::text`. Distances use logical layout
pixels. Rectangles use the top-left origin with positive X right and Y down.

```rust
pub enum Affinity { Upstream, Downstream }
pub struct TextPosition {
  pub byte: usize,
  pub affinity: Affinity,
}
pub struct TextRect {
  pub origin: [f32; 2],
  pub size: [f32; 2],
}
pub struct TextLine {
  pub bytes: std::ops::Range<usize>,
  pub bounds: TextRect,
  pub baseline: f32,
}

impl TextLayout {
  pub fn text(&self) -> &str;
  pub fn size(&self) -> [f32; 2];
  pub fn ink_bounds(&self) -> Option<TextRect>;
  pub fn lines(&self) -> &[TextLine];
  pub fn missing_ranges(&self) -> &[std::ops::Range<usize>];
  pub fn recolored(
    &self,
    bytes: std::ops::Range<usize>,
    color: [f32; 4],
  ) -> Result<Self, TextError>;
  pub fn hit_test(&self, point: [f32; 2]) -> Result<TextPosition, TextError>;
  pub fn caret(&self, position: TextPosition) -> Result<TextRect, TextError>;
  pub fn selection_rects(
    &self,
    bytes: std::ops::Range<usize>,
    output: &mut Vec<TextRect>,
  ) -> Result<(), TextError>;
}
```

**Drawing** lives in `lambda::render::text` under `text-rendering`.
`Camera2D` and `Viewport` come from the `camera` and `viewport` modules.
`RenderContextBuilder` sets storage limits and
[`RenderCommand::DrawText`](../../../crates/lambda-rs/src/render/command.rs)
submits a batch inside a color pass.

```rust
pub enum TextTechnique { Auto, Bitmap, Sdf }

impl TextDraw {
  pub fn screen(layout: &TextLayout, origin: [f32; 2]) -> Self;
  pub fn anchored(
    layout: &TextLayout,
    camera: &Camera2D,
    point: [f32; 2],
  ) -> Self;
  pub fn world(
    layout: &TextLayout,
    camera: &Camera2D,
    point: [f32; 2],
  ) -> Self;
  pub fn with_scale(self, scale: f32) -> Self;
  pub fn with_tint(self, tint: [f32; 4]) -> Self;
  pub fn with_clip(self, clip: &Viewport) -> Self;
  pub fn with_technique(self, technique: TextTechnique) -> Self;
  pub fn to_target(&self, local: [f32; 2]) -> Result<[f64; 2], TextError>;
  pub fn to_local(&self, target: [f64; 2]) -> Result<[f32; 2], TextError>;
}

impl TextBatch {
  pub fn new() -> Self;
  pub fn push(&mut self, draw: TextDraw);
  pub fn clear(&mut self);
}

impl RenderContextBuilder {
  pub fn with_text_limits(
    self,
    atlas_bytes: u64,
    max_instances: u32,
  ) -> Self;
}

// Variant of lambda::render::command::RenderCommand
DrawText { batch: TextBatch },
```

`Font`, `FontFamily`, `TextLayout`, `TextDraw`, and `TextBatch` MUST
support cheap `Clone`. Commands own snapshots. A changed camera or a
cleared batch cannot change an earlier command. Shared batch storage may
detach on mutation. `clear` retains capacity when uniquely owned. Keep
`RenderCommand` cloneable and debuggable, and omit font bytes and user
text from diagnostics.

**Window visibility.** The application runtime delivers native occlusion
notifications to [components](../../../crates/lambda-rs/src/component.rs)
subscribed to `EventMask::WINDOW` through a default method on
`Component<R, E>`.

```rust
fn on_window_occlusion_changed(&mut self, occluded: bool) -> Result<(), E> {
  return Ok(());
}
```

The runtime updates its presentation state first, then calls subscribers
in stack order. `true` means the window system reports the window hidden.
`false` clears that report. A handler error follows the ordinary event
error path and later listeners still receive the notification. Surface
acquisition errors remain independent. A successful submission alone
cannot establish visibility. The callback is available without text or
profiling features and adds no `WindowEvent` variant.

#### Example

Enable `text` on `lambda-rs`. Create the layout when content or constraints
change. This example takes font bytes from the application. Both faces
must cover the displayed Latin text.

```rust
use lambda::{
  render::{
    camera::Camera2D,
    command::RenderCommand,
    text::{TextBatch, TextDraw, TextTechnique},
    viewport::Viewport,
    ResourceId,
  },
  text::{
    FaceStyle, Font, FontFamily, TextError, TextLayout, TextLayoutBuilder,
    TextSpan,
  },
};

fn label(regular: &[u8], bold: &[u8]) -> Result<TextLayout, TextError> {
  let family = FontFamily::new(&Font::from_bytes(regular)?)
    .with_face(FaceStyle::Bold, &Font::from_bytes(bold)?);

  return TextLayoutBuilder::new(&family, 16.0)
    .with_width(240.0)
    .build_markup("[b]Alex[/b] earned [color=#FFFF00]42[/color] points");
}

fn message(
  arabic: &FontFamily,
  latin: &FontFamily,
) -> Result<TextLayout, TextError> {
  return TextLayoutBuilder::new(arabic, 18.0)
    .with_fallback(latin)
    .with_language("ar")
    .with_width(260.0)
    .build_spans(&[
      TextSpan::new("سجّل "),
      TextSpan::new("Alex").with_style(FaceStyle::Bold),
      TextSpan::new(" 42 نقطة"),
    ]);
}

fn frame(
  pass: ResourceId,
  viewport: &Viewport,
  camera: &Camera2D,
  layout: &TextLayout,
) -> Vec<RenderCommand> {
  let mut batch = TextBatch::new();
  batch.push(TextDraw::screen(layout, [12.0, 24.0]));
  batch.push(TextDraw::anchored(layout, camera, [2.0, 4.0]));
  batch.push(
    TextDraw::world(layout, camera, [0.0, 0.0])
      .with_scale(0.05)
      .with_technique(TextTechnique::Sdf),
  );

  return vec![
    RenderCommand::BeginRenderPass {
      render_pass: pass,
      viewport: viewport.clone(),
    },
    RenderCommand::DrawText { batch },
    RenderCommand::EndRenderPass,
  ];
}
```

For `message`, supply an Arabic family without Latin letters and a Latin
family with a bold face. The paragraph reads right to left while `Alex`
and `42` each read left to right. The widget can change the name's color
on hover by calling `recolored` with its visible byte range.

Pass an attached color pass and the camera's viewport. Return this list
from `Component::on_render` or call `context.try_render(frame(...))` in a
custom runtime. Reuse a cloned batch for static content. For a pointer
inside the effective clip, a widget can recover the caret with
`layout.caret(layout.hit_test(draw.to_local(pointer)?)?)?`. Project all
four corners of each local rectangle with `to_target` for a rotated label.

### Behavior

#### Fonts and paragraph layout

1. `Font` MUST accept a standalone TrueType or OpenType face with TrueType
   or Compact Font Format (CFF) outlines, from bytes or a file. Both
   rendering techniques can generate their images from the same outlines.
   - Read a file once per load and retain its bytes. A layout then keeps
     its metrics and shapes if the file changes or disappears. Never read
     files during draw preparation because storage latency can stall a frame.
   - Give each successful load a distinct immutable identity. Clones share
     it so they reuse cached glyphs. An allocator can reuse a freed address,
     a path can point to new bytes, and an in-memory font may have no path.
     Keying on either an address or a filename could return an old glyph
     for the same glyph ID in a different face.
   - Use the default instance of a variable font for both shaping and
     drawing. The API exposes no axis settings, and changing an axis can
     change advances as well as outlines. Reject font collections because
     the caller cannot select a face index. Reject bitmap-only faces
     because fixed-size images lack the outlines needed to generate both
     techniques at the requested resolutions.
2. `FontFamily::new` sets the regular face. The last assignment to a
   style wins. Check the span family (or the builder family), then
   fallback families in append order. Within each, try the requested face
   then regular. Use the first face that can shape the entire grapheme,
   preserving surrounding script context. A font can shape `e` plus
   U+0301 as a single `é` even when it lacks a separate accent glyph.
   Accept that result and retain all three original UTF-8 bytes. If the
   same face cannot shape `x` plus U+0301, retry the whole grapheme in
   the next face. For an uncovered grapheme, emit one visible replacement
   using U+FFFD in family order or a built-in missing-glyph box with a
   one-em advance. Record its original byte range in `missing_ranges`,
   in logical order. Treat an em as the requested font size. Formatting
   controls alone MUST NOT trigger replacement.
3. Work on the original visible string without normalization. Segment
   extended graphemes using [Unicode Annex 29](https://www.unicode.org/reports/tr29/).
   Resolve direction per paragraph using [Annex 9](https://www.unicode.org/reports/tr9/).
   `Auto` uses the first strong direction and defaults to left-to-right.
   An explicit direction sets the base level. Resolve embedded runs in
   both cases. Shape by script, language, direction, and actual font
   using contextual forms, mark positioning, kerning and standard
   ligatures. Retain logical source ranges through visual reordering.
4. Use [Annex 14](https://www.unicode.org/reports/tr14/) break opportunities
   tailored to the supplied BCP 47 language tag (default `und`). Include
   Japanese punctuation rules and dictionary segmentation for Thai.
   Version the Unicode tables and dictionary data with the implementation.
   A valid unknown language uses default rules. Reorder each final line
   and reshape affected edges when a break changes contextual forms.
5. Sizes are positive finite logical pixels per em. Width and height
   default to unconstrained. Hard breaks always start a new line, even
   with wrapping disabled or no width limit. Preserve consecutive and
   trailing empty lines. Distinguish line breaks from paragraph breaks
   so that a forced line can retain the surrounding reading direction.
   - Vertical tab (U+000B), form feed (U+000C) and line separator
     (U+2028) keep the current paragraph and its base direction.
   - CR, LF, next line (U+0085) and paragraph separator (U+2029) start a
     new paragraph. Treat CRLF as one break. Resolve `Auto` afresh for
     each paragraph. Explicit directions continue to apply.
   - Advance horizontal tabs to the next four-space stop from line start
     using the base regular font. Preserve spaces in advances.
6. By default `Word` takes the last legal break that fits the width.
   If a word cannot fit an empty line, break at a grapheme boundary.
   `Grapheme` permits each grapheme boundary. `None` allows only hard
   breaks. Without a width all three honor only hard breaks. Place a
   single overwide grapheme intact and advance. Height controls alignment,
   never truncation. Clip explicitly at draw time.
7. The first baseline is the maximum ascent of the line's faces below
   its top. Use the maximum descent and nonnegative line gap to complete
   its height. Include the base regular metrics as a minimum. Empty lines
   use those metrics. `size` returns the maximum line advance and sum of
   line heights before alignment. `ink_bounds` is the union of positioned
   outline bounds after alignment, or `None` without ink.
8. Default `Start` and `End` follow the paragraph direction. `Left` and
   `Right` are physical. Align within the supplied width or maximum line
   advance. Apply `Top` (default), `Middle` or `Bottom` within the supplied
   height or content height. Use zero, half, or all of the remaining
   space, including negative space for overflow. `TextLine` reports
   aligned bounds, baseline Y, and a half-open logical byte range excluding
   hard break bytes. Empty input has size zero, no lines, and one caret
   at the origin with base line height.

#### Spans and markup

`build` accepts plain text. For example, `build("[b]Alex[/b]")` displays
`[b]Alex[/b]`, including the brackets. `build_markup("[b]Alex[/b]")`
displays **Alex** when a bold face is available. With `build`, `[[` stays
two brackets and malformed tags cannot cause a markup error. Shaping,
bidirectional ordering, tabs and line breaks still apply.

`build_spans` concatenates spans in order without separators. Each
starts with the builder family, size, regular face and opaque white.
Explicit fields override these defaults. Empty spans contribute no text.
Resolve direction and wrapping over the whole paragraph. A boundary
inside a grapheme is invalid.

`recolored` replaces the color in a half-open visible byte range. It
returns a layout sharing the original text, shaped glyphs, lines, and
interaction geometry. Only the paint data may need new storage. Preserve
the original and all recorded draws. An empty range returns a clone.
Repeated calls use the last color in overlapping ranges. For a ligature
crossing a color boundary, paint the whole glyph with its first logical
grapheme's color. Use `with_tint` to multiply all colors at draw time.
Neither operation may trigger shaping, reflow, or a new glyph image key.

`build_markup` parses the following case-sensitive subset in one pass
before layout. Tags nest, closing tags restore the prior value, and
the innermost size or color wins. Bold and italic combine. Limit nesting
to 32 open tags. Literal `[[` emits one `[` and `]` is ordinary outside
tags. Reject any other unescaped opening bracket that fails the grammar.
Parse decimal numbers independent of the host locale.

| Opening tag       | Closing tag | Effect                                                       |
| ----------------- | ----------- | ------------------------------------------------------------ |
| `[b]`             | `[/b]`      | Select bold.                                                 |
| `[i]`             | `[/i]`      | Select italic.                                               |
| `[size=20.5]`     | `[/size]`   | Positive decimal, digits with an optional fractional part.   |
| `[color=#RRGGBB]` | `[/color]`  | Hexadecimal sRGB with optional trailing AA for linear alpha. |

Convert hexadecimal color to linear red, green, blue, and alpha (RGBA)
before creating spans. Passing these spans to the same builder MUST give
the same result as `label` in the [example](#example). In both cases,
selecting `0..4` highlights `Alex`.

```rust
use lambda::text::{FaceStyle, TextSpan};

let spans = [
  TextSpan::new("Alex").with_style(FaceStyle::Bold),
  TextSpan::new(" earned "),
  TextSpan::new("42").with_color([1.0, 1.0, 0.0, 1.0]),
  TextSpan::new(" points"),
];
```

Parser errors reference the original markup byte offset. All queries
and `recolored` use byte offsets into `layout.text()`, the visible UTF-8
after tag removal and escape expansion. Use `build` or `TextSpan::new`
for user-provided literal text.

#### Carets and selection

- Public offsets MUST fall on grapheme boundaries, including zero and the
  final byte length. Keep a distinct logical stop for each grapheme in
  a ligature. Prefer font caret data, otherwise subdivide the advance
  evenly in reading order. A combining accent never creates another stop.
- `Upstream` attaches to the preceding logical grapheme and `Downstream`
  to the following one. At a soft wrap these select the old line end and
  new line start. At a direction change they can select distinct X
  coordinates. At either end of the string use the available side.
  Immediately before and after a hard break use the old and new line,
  respectively. A caret rectangle has zero width and the line height.
  The widget chooses its visual thickness.
- `hit_test` chooses the nearest line by vertical bounds, then the
  nearest visual caret by X. Clamp outside points to the nearest edge.
  On an exact tie prefer the lower line, then the smaller X, downstream
  affinity, and smaller byte index, in that order. Empty input returns
  byte zero and `Downstream`. Test geometric round trips because distinct
  positions can share a point.
- `selection_rects` replaces the caller's output only after validating
  both ends and order. Return the visual advance intervals of `start..end`,
  merged where touching on one line and sorted top to bottom, then left
  to right. Include spaces. Break characters have zero width. Empty
  selections clear the output. A single logical range can yield several
  rectangles on one mixed-direction line. Reuse supplied vector capacity.

#### Placement and picking

Each draw snapshots its layout, origin and optional camera. Use the
layout box's top left as the anchor, including its alignment offsets in
the content. `with_scale` defaults to `1.0`. In the following formulas
`p = [x, y]` is local, `s` is scale, `a` is the supplied origin or point,
and `C` is [`Camera2D::world_to_screen`](camera-2d.md).

| Constructor | `to_target(p)` in physical target pixels | Units of `s`                 | `Auto`   |
| ----------- | ---------------------------------------- | ---------------------------- | -------- |
| `screen`    | `a + s * p`                              | Pixels per layout pixel      | `Bitmap` |
| `anchored`  | `C(a) + s * p`                           | Pixels per layout pixel      | `Bitmap` |
| `world`     | `C(a + s * [x, -y])`                     | World units per layout pixel | `Sdf`    |

`to_local` inverts the same transform. For world text, call
`screen_to_world`, subtract `a`, divide by `s` and reverse Y. Preserve
fractional coordinates. The camera already includes viewport origin and
physical zoom. Screen coordinates start at the target's top left.
Convert to viewport-relative coordinates exactly once during encoding.
For camera draws the snapshot viewport MUST match the active viewport.

The caller supplies display scale for screen and anchored draws and
rebuilds placement after a scale or viewport change. Mouse events are
already in [physical pixels](../runtime/input-mapping-and-mouse-coordinates.md).
The runtime currently discards display scale change events. No implicit
scale inference is required. To select through a composited offscreen
texture, first map the pointer into that texture's pixel coordinates.

`with_clip` supplies an axis-aligned physical target rectangle. Ignore
its depth fields. Intersect with the target, active viewport, and current
scissor using half-open bounds. Skip empty intersections. Coordinate
queries extrapolate outside the clip so a widget can continue a drag.
The widget checks the clip before starting a selection.

#### Glyphs and drawing

**Technique.** The default is `Auto`. The last setting wins. `Bitmap` or
`Sdf` overrides `Auto` for all spans in that draw. Switching techniques
MUST preserve layout and interaction geometry. Use font identity, glyph
ID, technique and generation parameters as the image key. Exclude color,
origin, rotation, clip and source bytes. Cache by shaped glyph ID because
one character can take several forms.

- **Bitmap.** Rasterize an eight-bit linear coverage mask. Multiply the
  span size by `s` and, for world text only, camera zoom to obtain the
  requested physical pixels per em. Round to the nearest integer, ties
  up, with a minimum of one pixel. Use this rounded size only for
  rasterization and the image key. A new size can miss the cache under
  forced bitmap zoom.

  To keep ink aligned with the layout at fractional scales, convert the
  mask's bearing and extent from texels to logical pixels by multiplying
  both by `span_size / rounded_size`. Add the bearing to the fractional
  glyph origin and apply the draw transform once. Culling and drawing
  MUST use the same resulting quad. Keep advances and caret positions
  unchanged. Fractional positions and scales add no phase keys.
- **SDF.** Generate a single-channel field on demand from the glyph
  mask at a fixed 64 pixels per em with an eight-texel spread. Store
  `clamp(0.5 + signed_distance / 16, 0, 1)`, positive inside. Include
  the spread in the quad and use screen-space derivatives to smooth the
  edge near 0.5 over approximately one physical pixel. The key includes
  generation scale and spread. Zoom and requested display size MUST
  reuse the field. Check thin strokes and tight corners against a
  coverage reference. These defaults are design choices for validation.

**Submission.** After any required surface acquisition, prepare all
`DrawText` commands in the list before encoding the first pass. Honor
the existing empty-list, zero-surface, and acquisition failure paths.
A command can appear inside a surface or [offscreen color pass](offscreen-render-targets-and-multipass.md).
Track viewport and scissor changes in command order.

1. Validate draws and transforms. Cull fully clipped ink including SDF
   padding before residency checks. Whitespace affects layout but
   consumes no instance. Count visible instances across the entire list.
2. Pin all current hits across all passes before reserving misses.
   Deduplicate missing keys. Simulate placements and limits before
   committing evictions. Use stable page coordinates, grow by adding
   pages within budget, then reclaim least recently used unpinned entries.
   Break ties by page and slot. Never move or overwrite a pinned image.
3. Upload only new or replaced image regions, including their gutters.
   Fill distinct instance ranges for every draw and keep all per-view
   data distinct. Save no texture coordinates in a replayable command.
   [Queue writes](https://docs.rs/wgpu/31.0.1/wgpu/struct.Queue.html#method.write_buffer)
   precede this submission's draws. Rewriting the same range for two
   views would make both observe the last write.
4. At each command, emit [instanced](instanced-rendering.md) quads in
   caller order, with glyphs in visual order within each line. Combine
   maximal adjacent runs sharing page, technique, pipeline, viewport,
   and effective clip within that batch. Put color and transform in
   instance data. Never sort transparent draws across runs, intervening
   commands, or passes.
5. Use the [encoder's submission result](../../../crates/lambda-rs/src/render/encoder.rs)
   to commit residency for uploaded glyphs. Release pins on acceptance
   or discard. Later writes on the same queue can reuse submitted ranges
   without a per-frame CPU wait. Present an acquired frame only after
   acceptance. A successful offscreen-only submission returns `Ok(false)`
   from `try_render` because it has no frame to present. Its uploads
   remain valid. Drop device resources with their context. Replaying a
   batch resolves its glyphs again after eviction or context replacement.

**Shaders.** Follow Lambda's [shader validation rules](../../rendering.md#shader-compilation)
for naga 31.0.1. Read coverage or distance from the red channel of the
linear single-channel view. Interpolate texture coordinates across the
quad. If an integer such as a technique selector crosses from the vertex
stage to the fragment stage, declare flat interpolation on both sides.
A vertex attribute consumed only in the vertex stage needs no qualifier.

**Compositing.** Multiply straight linear RGBA by the draw tint
(default opaque white). Multiply alpha by coverage, premultiply RGB
by the resulting alpha exactly once, then use
`BlendMode::PremultipliedAlpha`. Use linear sampling with clamped edges.
Match the target format, sample count, and any depth/stencil attachment.
Text uses painter's order with depth writes disabled, depth comparison
always passing, and stencil unchanged. Restore the prior scissor and
viewport. After a nonempty text command, callers MUST rebind pipeline,
buffers, bind groups and immediates before a conventional draw. Invalidate
the encoder's corresponding cached binding state. Preserve the
[immediate data rules](../../rendering.md#rendering-and-profiling) when
rebinding. Switching layouts resets the range to zero so partial writes
cannot read stale bytes. A batch with no visible ink emits no draws and
changes no graphics state.

### Validation and Errors

`TextError` MUST implement `Debug`, `Display`, and `std::error::Error`.
Use the named variants below with machine-readable field, index, or
offset context. Include the cause in the message. Validate in all builds
and return the first failure in input order within each stage. A failed
load or layout returns no partial object. Previously built values and the
builder remain usable. Queries MUST validate before changing output.

| Check and enforcing layer                                                | Failure and context                                                                                                                                             | Recovery                                                                     |
| ------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| Platform font read or parse at load                                      | `FontIo` with path and cause, or `InvalidFont` with source kind and parse reason                                                                                | Retry with readable, supported bytes.                                        |
| Layout builder at build or `recolored` at call                           | `InvalidStyle` with field, value, and applicable span index for nonfinite or nonpositive size or limits, invalid language tag, or color outside finite `[0, 1]` | Correct the named setting.                                                   |
| Markup parser before shaping                                             | `InvalidMarkup` with source byte and reason for unknown, malformed, unbalanced, excessive, or mismatched tags or bad values                                     | Fix the source or use literal text.                                          |
| Span join, `recolored`, or geometry query                                | `InvalidBoundary` with offending byte or `InvalidRange` with reversed endpoints or length overrun                                                               | Use grapheme boundaries within the visible string.                           |
| Platform analysis or shaping                                             | `LayoutFailed` with affected source range and cause, including unrepresentable metrics                                                                          | Change the font or constraints, or split the input.                          |
| Local hit test or placement transform                                    | `InvalidGeometry` with field and cause for nonfinite input, nonpositive scale, or arithmetic overflow                                                           | Correct the input or camera.                                                 |
| Context limit validation before first text allocation                    | `Configuration` with requested and supported limits                                                                                                             | Rebuild the context with valid limits.                                       |
| List preflight in `try_render`                                           | `Configuration` with command and draw index where applicable for invalid transform, tint, viewport, non-color pass or text outside a pass                       | Correct placement, use a matching color pass, or remove the invalid command. |
| Atlas and instance reservation                                           | `Configuration` with required and available page space, padded glyph dimensions or instance count                                                               | Reduce the submitted working set or raise limits within device capabilities. |
| Platform raster, pipeline, or upload failure reported during preparation | `Configuration` with command, operation, and underlying cause                                                                                                   | Retry after fixing resources or recreating the context.                      |

The last four rows use `RenderError::Configuration(String)`. The
[renderer](../../../crates/lambda-rs/src/render/mod.rs) keeps its
`RenderError::Surface` path and `render` logging behavior.

**Before uploads.** If validation or capacity checks fail, discard the
proposed placements and release temporary pins. The atlas MUST retain
its pixels, glyph mappings, free space and eviction order. A rejected
list must have no effect on the next draw. Partial changes can cause
three failures.

- If a slot changes while its old mapping survives, the next draw can
  show a different letter or a blank where the cached glyph belongs.
- If a failed request evicts a glyph or changes the eviction order,
  redrawing the same label can require extra rasterization and uploads.
- If a reservation or pin survives, a smaller retry can run out of space
  even though its glyphs would have fit before the failure.

**After uploads begin.** If the [platform queue](../../../crates/lambda-rs-platform/src/wgpu/gpu.rs)
rejects a native submission, propagate `RenderError::Configuration` with
the queue failure. Discard the failed list and its pending GPU timings.
Skip presentation. On any failure at this stage, invalidate uncertain
slots before retry, even if the error path flushes pending transfers.
A flush can complete a write without submitting the draw.
Release reservations on every exit. A later submission MUST regenerate
any missing images without a per-frame wait for device completion.

### Cargo Features

Enable `text-layout` for measurement and hit testing without a GPU.
Use `text-rendering` to draw typed spans with either technique, or
`text` to include markup. The existing renderer backend defaults apply.

| Crate                 | Feature              | Status       | Debug / release | Behavior and composition                                                              | Runtime cost                                     |
| --------------------- | -------------------- | ------------ | --------------- | ------------------------------------------------------------------------------------- | ------------------------------------------------ |
| `lambda-rs`           | `text`               | New umbrella | Off / off       | `text-layout`, `text-rendering`, `text-markup`                                        | Members only                                     |
| `lambda-rs`           | `text-layout`        | New          | Off / off       | Fonts, spans, layout, queries. Enables platform `text-shaping`                        | Font data, shaping and layout storage            |
| `lambda-rs`           | `text-rendering`     | New          | Off / off       | Draw API, command and caches. Enables `text-layout` and platform `text-rasterization` | Preparation, image generation, uploads and draws |
| `lambda-rs`           | `text-markup`        | New          | Off / off       | Explicit parser. Enables `text-layout`                                                | Parsing and span storage on request              |
| `lambda-rs-platform`  | `text`               | New umbrella | Off / off       | `text-shaping` and `text-rasterization`                                               | Members only                                     |
| `lambda-rs-platform`  | `text-shaping`       | New          | Off / off       | Face decoding, shaping, segmentation, language data                                   | Font and language data, CPU analysis             |
| `lambda-rs-platform`  | `text-rasterization` | New          | Off / off       | Masks, SDFs, atlas writes. Enables `text-shaping` and `wgpu`                          | Miss processing, staging and texture transfers   |
| `lambda-demos-render` | `text`               | New alias    | Off / off       | Forwards `lambda-rs/text` for the text demo                                           | Enabled members                                  |

Text features MUST NOT enable profiling. With `text-rendering` and
`profiling-render`, include text in the existing draw and instance
totals and expose the text phases and counters described under
[Benchmark baselines](#benchmark-baselines). The allocation check also
requires `profiling-allocation-scopes`. Select individual probes for
each benchmark so unrelated recording costs stay out of the results.

| Crate                | Feature                       | Status            | Debug / release | Role                                                                  | Runtime cost                            |
| -------------------- | ----------------------------- | ----------------- | --------------- | --------------------------------------------------------------------- | --------------------------------------- |
| `lambda-rs`          | `profiling-all`               | Existing umbrella | Off / off       | Includes `profiling`, allocator probes and detail probes              | Enabled members                         |
| `lambda-rs`          | `profiling`                   | Existing umbrella | Off / off       | Includes core, runtime, render and GPU probes                         | Enabled members                         |
| `lambda-rs`          | `profiling-core`              | Existing          | Off / off       | Recording, scopes and counters                                        | Recording buffers and event writes      |
| `lambda-rs`          | `profiling-runtime`           | Existing          | Off / off       | Frame correlation via `profiling-core`                                | Frame markers                           |
| `lambda-rs`          | `profiling-render`            | Extended          | Off / off       | Render timing and text work counts via `profiling-core`               | Per-list counts and timings             |
| `lambda-rs`          | `profiling-gpu`               | Existing          | Off / off       | Pass times via `profiling-core` and platform `profile-gpu-timestamps` | Timestamp queries and readback          |
| `lambda-rs`          | `profiling-allocator`         | Existing          | Off / off       | Allocator wrapper via `profiling-core`                                | Dispatch only when installed            |
| `lambda-rs`          | `profiling-allocation-scopes` | Existing          | Off / off       | Allocation attribution via `profiling-allocator`                      | Scope tracking and per-request counters |
| `lambda-rs-platform` | `profile-gpu-timestamps`      | Existing          | Off / off       | Pass timestamp support in `profile-probes`                            | Query resources when active             |

The feature catalog covers [engine text features](../../features.md#text-features)
and the [platform backend](../../features.md#text-backend). The
[`lambda-demos-render` alias `text`](../../../demos/README.md#gpu-text-and-picking)
forwards `lambda-rs/text`. Only the `text_rendering` binary requires it.

### Environment Variables

None.

## Constraints and Rules

- Default to 16 MiB of atlas storage and 65,536 visible glyph instances
  per submitted list. `with_text_limits` replaces both. Use 1,024 × 1,024
  linear eight-bit single-channel pages (1 MiB each). Allocate pages
  lazily across both techniques. Round the byte budget down to full
  pages. Require at least one page and one instance. Reject a device
  dimension below the page edge, unrepresentable limits, or a requested
  instance buffer larger than the device supports. Validate lazily on
  first text use, including limits set through
  `ApplicationRuntimeBuilder::with_renderer_configured_as`.
- Budget the entire page including padding. Reserve a clear one-texel
  gutter on each side beyond the bitmap or SDF spread. Sample only the
  interior with no mipmaps. Check padded extents, row strides, buffer
  offsets, and all size products before allocation. Validate format,
  destination bounds, usage, and byte count before each platform write.
  Use the queue's upload tracking. Under the [wgpu 31 row layout rules](https://docs.rs/wgpu/31.0.1/wgpu/struct.TexelCopyBufferLayout.html),
  direct texture writes can use tightly packed rows. Pad multirow buffer
  copies to a 256-byte row pitch for portability.
- Bound lookup and eviction metadata by page capacity. Bound instance
  and planning scratch by the configured instance limit and page count.
  Use replaceable private buffers and page bindings. Avoid accumulating
  public resource handles on growth. Reclaim stale entries even after
  repeated font replacement. Cache keys MUST NOT retain discarded fonts
  indefinitely. The caller owns retained layouts and original font data.
- Enable optional diagnostics only through the existing granular probes.
  Mandatory safety, input validation, and capacity checks always apply.
  Preserve the existing renderer's behavior for lists without text.

**Why 16 MiB.** Sixteen pages give a starting budget for a mixed scene
without allocating the full amount at startup. For example, eight pages
fit 8,192 padded 32 × 32 bitmap images. A 64 × 64 glyph mask with eight
texels of distance and one gutter texel on each side occupies 82 × 82
texels. Twelve fit along each page edge, so eight more pages fit 1,152
such fields. Both techniques share the budget. Repeated letters can
share one image across thousands of instances.

These are packing estimates for uniform squares. Real fonts, multiple
sizes and fragmentation change the working set. Compare 8, 16 and 32 MiB
on the same multilingual panel and moving map. Record resident bytes,
misses, evictions, upload volume and frame times. Prefer the smallest
budget that keeps the reference working sets resident after warmup and
meets their measured timing thresholds.

## Performance Considerations

Let `B` be visible UTF-8 bytes, `G` positioned glyphs, `L` lines, `F`
fallback faces, `V` visible instances, and `P` generated image texels
including padding. Parsing is linear in source bytes with a bounded
stack. Store `O(B + G + L)` layout data per distinct result. Analysis
and shaping depend on the script and font tables. A missing grapheme
can require checking all `F` faces. Reflow may reshape line edges.
Retaining a layout avoids repeating that work on unchanged frames.

Index lines and visual caret stops for `O(log L + log K)` hit testing
with `K` stops on the chosen line. Selection visits intersected runs and
writes one rectangle per disjoint interval. With cached layouts, a scan
of submitted glyphs costs `O(G)`. Target expected constant-time cache
lookup per visible glyph, `O(V)` instance assembly, and transfers
of `O(P)` bytes for glyph images. Measure rasterization, distance generation,
page placement, and eviction separately. Avoid scanning the full atlas
on every hit.

One 1,024² page uses 1 MiB compared with 4 MiB for four channels.
The [instance stride](../../../crates/lambda-rs/src/render/text/prepare/tests.rs)
is 60 bytes. A draw with 10,000 visible glyphs writes 600,000 instance
bytes. The default limit of 65,536 instances allows 3.75 MiB of instance
data per list. These figures exclude font storage, staging, driver
overhead and spare capacity. Record the stride, peak page bytes and
temporary memory in benchmarks.

### Efficiency gates

The following checks MUST pass independently of hardware speed. Use
fixed font bytes, count visible glyphs after shaping, and confirm rendered
output so missing draws cannot improve the counters.

| Workload                                                 | Required result                                                                                                                                                                                 |
| -------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1,000-glyph heads-up display with an independent counter | Change one digit. Only the counter layout may rebuild. Recolor one span or tint the label. Require zero shaping, reflow, glyph generation and glyph uploads with warm keys.                     |
| 10,000 visible multilingual glyphs                       | After warmup, unchanged redraws perform zero shaping, rasterizations, distance generation, or atlas writes. One compatible run in one page and buffer produces one instanced draw.              |
| 1,000 labels with a fixed visible set                    | Pan, rotate one eighth turn, and zoom from 0.5× to 4× with `Auto`. With all keys resident, require zero layout rebuilds, glyph generation, and glyph uploads. Count instance writes separately. |
| Forced bitmap size A, A, B, A                            | With A initially resident and both sizes fitting, generate each missing B key once. Prewarming both sizes yields zero misses throughout.                                                        |
| Unchanged warm preparation                               | Reuse the same layout, batch and capacities. Count zero heap allocations and reallocations in Lambda's text preparation, including cache lookup and instance assembly.                          |
| Successive sets exceeding a two-page budget              | Stay within two pages, evict only unpinned images, replay without stale coordinates, reject an oversized list, then successfully retry a smaller list.                                          |

### Benchmark baselines

The [efficiency gates](#efficiency-gates) bound the work per frame.
Baselines show whether that work delays the first visible text, makes
input feel sluggish or interrupts smooth animation. Measure time in
milliseconds per operation, work counts and transfer bytes per frame,
and peak storage in bytes. Compare each workload at the same visual
quality and visible glyph count on the same hardware.

| Workload                                       | What to measure                                                                                                              | Why it matters                                                                                                            |
| ---------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| First multilingual subtitle                    | Time to first presentation and separate times for font loading, layout, glyph generation and upload.                         | A cold atlas can delay dialogue even when later frames are fast. The stage times locate the delay.                        |
| Resize and select in a 10,000-glyph chat panel | Reflow time per width change, hit test time per click and selection time for a fixed drag.                                   | Long queries make highlights lag. Picking on an unchanged layout should never trigger reflow.                             |
| Edit a 1,000-glyph display                     | CPU time, layouts rebuilt, glyphs generated and upload bytes for one score change and one color change, measured separately. | A score update should affect only its counter. Reshaping on a color change makes hover effects unnecessarily expensive.   |
| Redraw 10,000 visible glyphs                   | CPU preparation and GPU pass times, heap requests and bytes, draws, instances and instance bytes.                            | Extra draws for identical runs reveal lost batching. Extra allocations add recurring cost to an idle menu.                |
| Scroll a multilingual panel                    | Frame time, newly visible keys, misses, rasterizations, distance fields generated and glyph upload bytes.                    | Bursts of uploads can stall scrolling. Misses for glyphs that should still be resident point to premature eviction.       |
| Move the camera over 1,000 labels              | Preparation and GPU pass times, instance bytes and glyph uploads by technique and zoom level.                                | Automatic placement should reuse images throughout a zoom. Forced bitmaps can miss once per new size while space permits. |
| Cycle glyphs through a two-page atlas          | Peak atlas and scratch bytes, evictions, placement time and redraw time after a rejected list.                               | Growth across identical cycles can reveal leaked storage. Extra misses on retry can expose lost resident glyphs.          |

**Regression criteria.** Compare the median, 95th and 99th percentiles
and worst observed time for each operation. The median tracks routine
cost. The upper percentiles reveal hitches during updates and camera
motion. Inspect the worst frame alongside its draw counts, cache misses
and upload bytes. For example, scrolling fails the timing check if its
99th percentile repeatedly exceeds tolerance, even with a stable median.

Enforce each work and memory limit independently of timing. Compare CPU
preparation, GPU pass and full-frame times against separate tolerances
for each workload, statistic and hardware profile. A faster startup
cannot offset slower steady redraws. Mark missing or incompatible
measurements inconclusive. The
[benchmark checks](#benchmark-checks) define how to collect and compare
the reference and candidate runs.

## Requirements Checklist

- [x] Applications can reuse [font families](../../../crates/lambda-rs/tests/text_public/font.rs)
  and [measure paragraphs](../../../crates/lambda-rs/tests/text_public/metrics.rs)
  without a window or GPU. [Shaping and fallback](../../../crates/lambda-rs/tests/text_public/shaping.rs)
  and [line wrapping](../../../crates/lambda-rs/tests/text_public/wrapping.rs)
  preserve the visible text and its reading order.
- [x] Plain strings preserve literal tags.
  Equivalent [typed spans and markup](../../../crates/lambda-rs/tests/text_public/markup.rs)
  produce the same display and selection geometry.
  [Recoloring](../../../crates/lambda-rs/tests/text_public/spans.rs)
  preserves layout and previously recorded draws.
- [x] Widgets can place [carets and highlights](../../../crates/lambda-rs/tests/text_public/geometry.rs)
  across wrapped lines and mixed reading directions.
  [Picking](../../../crates/lambda-rs/tests/text_public/placement.rs)
  follows screen, world-anchored and 2D world text.
- [x] [Automatic selection and explicit overrides](../../../crates/lambda-rs/src/render/text/submission/tests.rs)
  use one API and preserve layout across bitmap and distance field draws.
  [Batches](../../../crates/lambda-rs/src/render/text/batch/tests.rs)
  preserve clipping, blending and command order in surface and offscreen
  passes.
- [x] [Atlas pages](../../../crates/lambda-rs/src/render/text/atlas/tests.rs)
  and [instance storage](../../../crates/lambda-rs/src/render/text/prepare/tests.rs)
  stay within configured limits.
  [Recorded batches](../../../crates/lambda-rs/src/render/text/submission/tests.rs)
  survive eviction and context replacement. Callers can
  [retry after invalid input or a rejected submission](../../../crates/lambda-rs/src/render/text/recovery.rs).
- [ ] Warm redraws meet the [efficiency gates](#efficiency-gates).
  Reproducible [profiler baselines](#benchmark-checks) establish the cost
  of layout, draw preparation and rendering on each reference system.
- [ ] [Text remains opt-in](../../../crates/lambda-rs/tests/text_features/mod.rs).
  Existing applications work with it disabled on Linux, macOS and Windows.
  [Rustdoc](../../../crates/lambda-rs/src/render/text/mod.rs), the
  [demo](../../../demos/render/src/bin/text_rendering.rs) and the
  [migration guide](../../rendering.md#text-in-a-color-pass) show how to
  draw and pick text, choose features and update exhaustive command matches.

## Verification and Testing

**Verification status.** At `a9439b81`, all six efficiency checks passed
on macOS 27.0 with an Apple M4 Max and Metal. The control, timing and
allocation builds each ran all 12 [local workloads](../../../crates/lambda-rs/benches/text_rendering/workload.rs).
Each warm 10,000-glyph redraw used one instanced draw with no glyph
uploads or heap allocations in preparation. The
[pixel tests](../../../crates/lambda-rs/src/render/text/benchmark_tests.rs)
check the visible counts and rendered output. Full reference recordings
and timing tolerances remain open.

The text, camera and input demos ran on macOS at 2× display scale.
The [manual checks](#manual-checks) still require physical GPUs and
displays on Linux and Windows.

### Automated checks

Use redistributable TrueType and CFF OpenType fixtures with known
coverage, advances, kerning and ligatures. Pin their hashes and the
Unicode and dictionary data versions. Compare with independent reference
values and Unicode test cases.

- **Font lifetime.** Load both formats from bytes and a path. Drop the
  input and replace the file with a different face that reuses a glyph
  ID. A clone retains the original image and metrics. A fresh load draws
  the replacement. Compare printable ASCII and accented Latin at two
  sizes. Check the default variable font instance and the errors for
  missing files, invalid data, collections and bitmap-only faces.
- **Multilingual layout.** Exercise the [Arabic example](#example),
  Hebrew, an Indic conjunct and a base with a combining mark. Verify
  contextual forms, mark positions, fallback face and visual order.
  `Alex` and `42` each read left to right. An uncovered grapheme yields
  one replacement with the original byte range.
- **Measurement.** Run the public layout API without a device. Check
  Japanese punctuation, Thai without spaces, narrow words, tabs, CRLF,
  trailing breaks, empty input and all alignments. Match exact break
  offsets and compare advances, baselines and ink bounds within 0.01
  layout pixel of the fixture.
- **Rich text.** Compare `label` with its typed spans. Check that `build`
  preserves tags and `[[`, while markup expands escapes and restores
  nested styles. Accept 32 open tags. Reject the 33rd, invalid colors and
  unbalanced tags at their source offsets. Recolor overlapping ranges
  inside `ffi`. Check the first grapheme's final color, unchanged joins,
  stable line breaks and the original batch's pixels.
- **Hard breaks.** Follow Arabic text with each hard break and `42`.
  Use `Auto`, `Start` and a wide box with wrapping disabled. The digits
  remain in left-to-right order. They align right after vertical tab,
  form feed or U+2028 and left after CR, LF, CRLF, U+0085 or U+2029.
  Repeat without a width constraint and verify two lines with the same
  paragraph directions. Exclude break bytes from both line ranges.
- **Carets and selection.** Compare public queries with a reference list
  of visual stops on both sides of a wrap and a direction change. Check
  empty lines, ligatures, combining accents and disjoint highlights.
  Hit testing a caret returns the same visual position. Reject reversed
  ranges and offsets inside a code point or grapheme without changing
  the output or the original layout.
- **Placement.** Use a nonzero viewport origin, fractional positions,
  2× display scale, camera rotation and resize. Change the camera after
  recording. The map legend stays fixed, the player name remains upright
  and the street name follows the recorded view. Compare projected and
  inverse picks against reference pixels within 0.01 pixel.
- **Fractional bitmap scale.** Draw the Latin fixture's `A` at 20.5
  physical pixels per em with the pen at X = 0.25. Its 21-pixel raster
  has a 14-texel width and a zero left bearing. The quad ends at
  `0.25 + 14 × 20.5 / 21`, approximately 13.917. A clip starting at
  X = 14 MUST produce no instance or cache request. Move the clip to
  X = 13 and verify the same right edge in the submitted geometry.
  Repeat just below the rounding threshold with a 20-pixel raster.
- **Shader and pass integration.** Compile both shader stages through
  Lambda's shader builder. Read back all three placements with `Auto`
  and both overrides. Verify the chosen keys, edge coverage and identical
  positioning. Overlap translucent runs with different clips in two views.
  Compare single-sample and multisampled targets for correct color, order
  and scissor restoration. Rebind a conventional pipeline after text and
  check partial immediate writes after a layout change.
- **Atlas lifetime.** Write multiple 13-texel rows and check neighboring
  gutters. Grow and evict pages, pin a glyph referenced only by the last
  pass and replay old commands in two contexts. The pinned glyph keeps
  its pixels. Each replay resolves the current slots. Suspend and resume
  with the same context and verify that resident glyphs stay warm.
- **Preflight rejection.** Warm two identical atlases. Submit an invalid
  draw or an oversized batch to only one. Check that the mappings, free
  space, eviction order and pin counts still match. Replay the original
  label in both and require identical pixels with zero glyph uploads.
  Retry with a smaller batch that requires one eviction. Both atlases
  must evict the same glyph and release all pins.
- **Errors and retry.** Inject each [validation failure](#validation-and-errors).
  Check error context and retry after a failed second upload. Verify that
  the retry regenerates uncertain slots and reuses untouched glyphs.
  A zero-size surface or failed acquisition skips text preparation.
  A rejected queue submission must leave no presentation, GPU timing
  sample or stale glyph. An accepted offscreen-only list keeps its uploads.
- **Window visibility.** Deliver hide and restore notifications with
  and without profiling. Only window subscribers receive both values.
  Verify that failing subscribers leave later callbacks intact and
  that offscreen work can continue. A hide followed by a restore between
  two successful presentations must still invalidate a benchmark run.
- **Performance.** Run every [efficiency gate](#efficiency-gates) and
  verify the allocation control. During a fixed drag, require zero
  reflows after the final resize. Test the [baselines](#benchmark-baselines)
  with a repeatable delay on every 50th scroll frame. A 99th percentile
  above tolerance must fail even when the median is stable. Mismatched
  inputs or missing GPU samples must invalidate the affected comparison.
- **Feature coverage.** Compile the examples and a downstream consumer.
  Typed spans work without markup and `build_markup` is unavailable.
  Without text features, the text modules and command variant are absent.
  Verify existing camera and input demos still build and run.

Run these checks from the workspace root. Check the resolved feature tree
for accidental activation through workspace members.

```sh
cargo tree -p lambda-rs -e features
cargo test -p lambda-rs
cargo test -p lambda-rs --no-default-features --features text-layout
cargo test -p lambda-rs --features text-markup
cargo test -p lambda-rs --features text-rendering
cargo test -p lambda-rs --features text
cargo test -p lambda-rs --release --features text
cargo test -p lambda-rs-platform --features text-shaping
cargo test -p lambda-rs-platform --features text-rasterization
cargo test -p lambda-rs-platform --features text
cargo clippy -p lambda-rs --all-targets --features text -- -D warnings
cargo test --workspace
```

The [build matrix](../../../.github/workflows/compile_lambda_rs.yml)
runs the engine, platform, and demo tests together on Vulkan, DirectX 12,
and Metal. The backend-only jobs keep text disabled. To reproduce the
full workspace test on macOS, use the following command. Substitute
`with-vulkan` on Linux or `with-dx12` on Windows. Requiring an adapter
makes missing GPU support fail the readback tests.

```sh
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test --locked --workspace \
  --features lambda-rs/with-metal,lambda-rs/audio-output-device \
  --features lambda-rs/text,lambda-rs-platform/text,lambda-demos-render/text
```

Linux verifies the demo and fixture font checksums. The
[downstream feature test](../../../crates/lambda-rs/tests/text_features/mod.rs)
builds its sample application offline using the workspace lockfile.
The [coverage workflow](../../../.github/workflows/coverage.yml) enables
both text libraries in the standard workspace run.

### Benchmark checks

**Local iteration.** Run the affected workload during development.
Omit `--workload redraw` to run all 12 cases.

```sh
cargo bench -p lambda-rs --bench text_rendering --features text -- \
  --workload redraw
```

The default discards 32 warmup frames and measures 256 intervals,
enough to cover a full camera path. Resize discards 10 frames and
measures 32 intervals, rebuilding the 10,000-glyph panel 16 times at
each width. A cold subtitle always measures one first presentation.
Use `--warmup` and `--frames` to adjust local steady runs.

Check work counts and use local medians to identify changes worth
investigating. A short run provides few observations in the slowest
1% of frames. Its percentiles cannot establish a timing regression.
The driver labels these reports `local` and `--compare` rejects them.

**Reference measurements.** Pass `--baseline` to use the fixed sample
counts below. Run the control, timing and allocation builds separately
with the same fonts, content, visible counts, camera path, resolution,
scale and cache limits. Supply `--hardware`, `--driver` and `--backend`
after Cargo's `--` separator when saving recordings for comparison.

```sh
cargo bench -p lambda-rs --bench text_rendering --features text -- --baseline
cargo bench -p lambda-rs --bench text_rendering \
  --features text,profiling-runtime,profiling-render,profiling-gpu -- \
  --baseline
cargo bench -p lambda-rs --bench text_rendering \
  --features text,profiling-render,profiling-allocation-scopes -- --baseline
```

- **Visibility.** Subscribe to `EventMask::WINDOW` in every build. From
  warmup through the closing frame, reject a run on any reported
  occlusion, resize that changes the measured surface, missed presentation
  or acquisition failure. For cold runs start this check before first
  use. Restoration permits a fresh run. It cannot repair lost samples.
- **Timing.** Measure first use in fresh processes. For steady workloads,
  follow the [render benchmark](../../../crates/lambda-rs/benches/profiler_overhead/render.rs)
  with 256 warmup frames, 10,000 complete intervals and a closing frame.
  Use an independent frame clock in both control and instrumented builds.
  Record `text.layout`, `render.text.prepare` and transfers separately.
  Retain individual samples for percentiles. Time a named text-only GPU
  pass when supported. Mark unavailable timestamps as missing.
- **Work counts.** Compare [`render.encoded_draws` and `render.encoded_instances`](../../../crates/lambda-rs/src/profiling/active/render.rs)
  with the expected runs and visible glyphs. Reject runs with unexpected
  skips, rejected draws, failed lists, missed presentations or lost events.
  Sum work counters and uploaded bytes. Record peak storage separately.
- **Allocations.** Follow the [attribution test](../../../crates/lambda-rs/tests/profiling/attribution.rs).
  Install `ProfilingAllocator<System>` only in the allocation build.
  Select `ProfileStream::AllocationScopes` and start recording after
  warmup. Sum requests and bytes for preparation and its child scopes,
  including reallocations.
  Exclude caller commands, queue staging and driver work. Verify the
  scope runs every frame and a separate control records one 64-byte
  request. Only a complete [scope report](../../../crates/lambda-rs/src/profiling/snapshot.rs)
  with zero dropped observations can demonstrate zero allocations.
- **Comparisons.** Save a manual recording per workload with
  `ProfilerBuilder::with_session_context`. Record revision, compiler,
  driver, hardware, presentation mode, inputs and probes. Export the
  [profiler baseline](../runtime/profiler.md#recording-formats) and
  retain exact samples, allocation results and tolerances alongside it.
  Use `lambda-profile compare runs/candidate text-reference.json --strict`
  to check coverage and compatibility. Compare equal frame counts. For
  standalone loads, compare operation times across fresh processes.
- **Timing limits.** Repeat the reference build against itself to set
  tolerances above observed variation. Alternate at least five matched
  reference and candidate pairs. Fail a metric if the median paired
  slowdown exceeds its tolerance and a second set confirms it. Use
  absolute differences for a zero reference. Repeat inconclusive runs.
  The [efficiency gates](#efficiency-gates) always apply.

### Manual checks

Use a display and physical GPU on Linux, macOS, and Windows. Record the
adapter, driver, backend and actual display scale. Use the
[North Harbor demo](../../../demos/README.md#gpu-text-and-picking)
with its fixed fonts, label anchors and deterministic zoom path.

```sh
cargo run -p lambda-demos-render --features text --bin text_rendering
```

1. Show `Hello World`, a styled multilingual chat message, and a live
   counter. Compare 12, 16, and 24 pixel text at 1×, 1.5×, and 2× scale.
   Inspect small counters, accents, thin strokes, and clipped edges.
2. Resize across a line break and drag across the Arabic and Latin runs.
   Confirm the caret and highlights follow the displayed text. Compare
   literal brackets, markup, and the equivalent typed spans.
3. Zoom and rotate the map. The legend stays fixed, the name follows its
   point upright, and the street name scales and turns. Switch overrides.
   Compare SDF output at 1× against the bitmap reference and inspect
   transitions for flicker, missing shapes, and neighboring glyphs.
4. Capture the same scene offscreen and display it in an inset. Verify
   order, clipping, picking, and matching colors. Save reference captures
   with the benchmark configuration. Software readback alone cannot
   establish display quality or physical GPU performance.

Run the [camera](../../../demos/README.md#2d-camera) and
[input mapping](../../../demos/README.md#input-mapping) demos separately
with text disabled. Verify picking, movement and selection after resize.

## Compatibility and Migration

Applications opt in with `text-layout` for measurement, `text-rendering`
for drawing, or `text` for the complete API. Existing `on_render` and
`try_render` signatures stay intact. Enabling `text-rendering` adds
`RenderCommand::DrawText`. Exhaustive downstream matches MUST handle it,
including when another dependency enables the feature through Cargo
feature unification. Rebind ordinary graphics state after drawing text.

The [input mapping demo](../../../demos/render/src/bin/input_mapping/display.rs)
can replace its digit masks with a retained label. Rebuild just that
label when the count changes and apply a draw tint when the button state
changes. The [2D camera demo](../../../demos/render/src/bin/camera_2d.rs)
can supply the placement view directly. Neither requires a widget tree.

## Changelog

- 2026-12-25 (v0.1.10) — Document the single workspace coverage run and
  separate [package verification](https://github.com/lambda-sh/lambda/issues/262)
  from the text test matrix.
- 2026-12-25 (v0.1.9) — Run text verification in the workspace test
  matrix and document the consumer and package checks.
- 2026-12-25 (v0.1.8) — Link verified layout and drawing behavior to tests. Record
  local efficiency results and outstanding hardware checks.
- 2026-12-25 (v0.1.7) — Separate local benchmark runs from fixed-length
  references and describe workspace coverage.
- 2026-12-24 (v0.1.6) — Specify window occlusion delivery and reject hidden
  benchmark runs across build configurations.
- 2026-12-24 (v0.1.5) — Define fractional bitmap scale for both culling
  and drawing, including mask bearings and clipping at a rounding boundary.
- 2026-12-23 (v0.1.4) — Clarify successful composition and whole-grapheme
  fallback while preserving source bytes.
- 2026-12-23 (v0.1.3) — Define how vertical tab, form feed and next
  line affect wrapping and paragraph direction.
- 2026-12-23 (v0.1.2) — Describe developer use cases, explain the effects
  of partial atlas updates and tie benchmark results to gameplay costs.
- 2026-12-23 (v0.1.1) — Explain font and atlas choices, clarify literal
  text, align rendering with the graphics upgrade, and define profiler
  baselines and observable completion criteria.
- 2026-12-22 (v0.1.0) — Specify multilingual text layout, interaction
  geometry, rich text, hybrid GPU drawing, and performance verification.
