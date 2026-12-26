---
title: "Lambda RS Rendering Guide"
document_id: "rendering-guide-2025-09-24"
status: "living"
created: "2025-09-24T00:00:00Z"
last_updated: "2026-12-26T18:12:39Z"
version: "0.6.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "ce665a73d35cf34c8b255c7326f2b329307f53a8"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["guide", "rendering", "wgpu", "shaders", "pipelines"]
---

# Lambda RS Rendering Guide (wgpu backend)

Start with the [minimal application][minimal] to let Lambda manage a window,
or use the [direct example][direct] to control redraw and shutdown yourself.
The [render demos][demos] show how to draw, resize and handle input.

## Dependency migration

The [platform manifest][manifest] and [lockfile][lock] pin the following
stable releases. The [workspace toolchain](../rust-toolchain.toml) stays on
Rust 1.100.1 with the 2021 edition.

| Dependency | Previous | Current | Upstream changes                   |
| ---------- | -------- | ------- | ---------------------------------- |
| `winit`    | 0.29.15  | 0.30.13 | [Windowing release notes][winit]   |
| `wgpu`     | 29.0.0   | 31.0.1  | [Graphics release notes][graphics] |
| `naga`     | 29.0.0   | 31.0.1  | [Shader release notes][graphics]   |

### Windowing and input

- **winit 0.30** dispatches events through `ApplicationHandler`. Lambda
  creates the window and renderer on the [first resume][resume]. Further
  resumes reuse both and preserve component state. Applications using
  `ApplicationRuntimeBuilder` keep their existing setup.
- **Direct callers** must [move window creation into the loop](#direct-windows)
  and handle its result. The surface holds a shared window reference until
  the surface is released.
- **Keyboard input** still uses `lambda::events::VirtualKey` and physical
  keys such as `VirtualKey::KeyD`. Raw `KeyCode` values from winit 0.29
  have a different Rust type. Use Lambda's alias throughout the application
  or update a separate winit integration to the same version.
- **X11** now resolves `x11-dl` 2.21.0. The older 2.19.1 loader aborted
  during window startup under the Linux virtual display used for testing.

### Rendering and profiling

- **wgpu 29 patches** fixed binding updates and builds with individual
  backends. Lambda still binds buffers by slot. **wgpu 30** makes vertex
  buffer layouts optional per slot. Lambda fills each declared slot without
  changing attribute offsets or vertex and instance step modes.
- **wgpu 30** adds surface color space selection and moves presentation
  [onto the queue][present]. Lambda keeps automatic color space selection,
  prefers sRGB formats, and retains the queue used to configure the surface.
  `Frame::present()` still consumes the frame. Patches address Vulkan
  presentation, acquisition leaks, device loss and Metal sRGB output.
- **wgpu 31** adds default queue settings, limit buckets, texture binding
  view dimensions and channel swizzles. Lambda requests the adapter's
  limits, uses its default queue, keeps automatic view selection and
  leaves channels in their original order. The new sRGB predicate stays
  behind `TextureFormat::is_srgb`. Automatic alpha selection accommodates
  Metal's premultiplied alpha support.
- **Immediate data** must cover the shader's required region before a draw.
  Lambda preserves the old zero initialization when a pass first binds
  a layout or changes layouts. Rebinding the same layout preserves writes.
- **Submission** can return no index in wgpu 31. Lambda reports native
  rejection through `try_render`, skips presentation and discards pending
  timing samples for that submission. Browser WebGPU normally omits the
  index. The 31.0.1 patch corrects dependency bounds in `wgpu-sync`.
- **Readback** uses [fallible mapped ranges][mapping] with the requested
  access mode. Lambda drops views before unmapping and returns failed
  leases to the timestamp pool. Pass and draw timings remain optional.
  An unavailable measurement has no duration.

### Shader compilation

- **naga 30** moves shared types into `naga-types` and tightens integer
  interpolation checks. Use explicit flat interpolation on both sides of
  a stage boundary. An ordinary integer vertex attribute is a separate
  input and needs no edit for this change.
- **naga 31** boxes validation errors, checks a capability for linear
  interpolation and requires an explicit extension for WGSL double
  precision. Lambda keeps GLSL validation and SPIR-V 1.5 generation for
  vertex, fragment and compute shaders. The platform retains WGSL support.
  Both processing paths use the same naga version.

For example, replace these implicit integer varyings in the respective
shader files.

```glsl
// Vertex shader
layout(location = 0) out int index;
// Fragment shader
layout(location = 0) in int index;
```

Keep the location and type identical across the two stages.

```glsl
// Vertex shader
layout(location = 0) flat out int index;
// Fragment shader
layout(location = 0) flat in int index;
```

In WGSL, specify `@interpolate(flat)` on the matching integer varyings.

## Prerequisites

Run `scripts/setup.sh` once for the hooks and Git LFS. From the workspace
root, build the examples and run one application at a time on a desktop.

```sh
cargo build --locked -p lambda-rs --examples
cargo run --locked -p lambda-rs --example minimal
cargo run --locked -p lambda-rs --example direct_window
```

## Features and Backends

`with-wgpu` is enabled by default. Backend features add support to the
build. At runtime the default desktop instance considers Vulkan, Metal
and DirectX 12 according to the host. See the [feature catalog][features]
for aliases and the [backend checks](WGPU.md) for explicit GL selection.
Lambda uses naga for shaders. The migration adds no Cargo features.

## Runtime and window

Configure the window before running the application. The runtime creates
the native resources on the main thread when the display becomes active.

```rust,no_run
use lambda::{runtime::start_runtime, runtimes::ApplicationRuntimeBuilder};

fn main() {
  let application = ApplicationRuntimeBuilder::new("Minimal App")
    .with_window_configured_as(|window| {
      return window.with_dimensions(800, 600).with_name("Window");
    })
    .build();

  start_runtime(application);
}
```

`start_runtime` logs the result. To handle failures directly, import
`lambda::runtime::Runtime` and call `application.run()?` instead.

### Direct windows

Previously, `WindowBuilder::new().build(&mut event_loop)` returned a
window before the loop started. Now, call `build(context)` inside
`run_window_loop`. The initializer returns owned state once. The event
handler borrows that state and can request shutdown through `context.exit()`.

```rust,no_run
use lambda::render::window::{
  run_window_loop, WindowBuilder, WindowLoopEvent,
};

fn main() -> Result<(), String> {
  return run_window_loop(
    |context| {
      return WindowBuilder::new()
        .with_name("Direct window")
        .with_dimensions(640, 480)
        .build(context);
    },
    |window, context, event| {
      match event {
        WindowLoopEvent::Resumed => window.redraw(),
        WindowLoopEvent::RedrawRequested | WindowLoopEvent::CloseRequested => {
          context.exit();
        }
        _ => {}
      }
      return Ok(());
    },
  );
}
```

This example closes after its first redraw. For continuous rendering,
create a `RenderContext` after the window in the initializer, retain both
in the returned state and draw on `RedrawRequested`. Request another redraw
as needed. Pause presentation on `Suspended` and resume on `Resumed`.
The borrowed `WindowContext` is valid only during its callback. The loop
returns setup, callback or event loop errors to the caller.

### Components and events

Use `with_component` for applications with automatic dispatch. Set the
component's event mask and implement the matching callbacks. The
[triangle component][triangle] demonstrates window and keyboard events.
Components attach once after renderer creation. A startup failure prevents
updates and draws. Shutdown detaches each successfully attached component
once and retains the first error.

The runtime preserves `Poll`, `Wait` and `WaitUntil`. It paces continuous
polling at 60 Hz while presentation is unavailable. Independent offscreen
work and frame limits can continue while a window is hidden.

## Shaders

Choose `VirtualShader::File` for a path or `VirtualShader::Source` for
inline GLSL. `ShaderBuilder::try_build` returns a diagnostic containing
the name, stage and entry point. `build` remains available for trusted
shaders and panics on compilation failure.

```rust
use lambda::render::shader::{ShaderBuilder, ShaderKind, VirtualShader};

fn main() -> Result<(), String> {
  let shader = ShaderBuilder::new().try_build(VirtualShader::Source {
    name: "solid".into(),
    kind: ShaderKind::Fragment,
    entry_point: "main".into(),
    source: r#"#version 450
      layout(location = 0) out vec4 color;
      void main() { color = vec4(1.0); }"#.into(),
  })?;

  assert!(!shader.binary().is_empty());
  return Ok(());
}
```

## Render passes and vertex data

Build attachments against the same context as the pipeline. Supply clear
colors as normalized red, green, blue and alpha values.

```rust
use lambda::render::{render_pass::RenderPassBuilder, RenderContext, ResourceId};

fn attach_pass(context: &mut RenderContext) -> ResourceId {
  let pass = RenderPassBuilder::new()
    .with_clear_color([0.02, 0.02, 0.06, 1.0])
    .build(
      context.gpu(),
      context.surface_format(),
      context.depth_format(),
    );
  return context.attach_render_pass(pass);
}
```

The [immediates demo][immediates] builds a mesh with positions, normals
and colors. Each vertex attribute identifies a shader location, storage
format and byte offset. Use `BufferBuilder::build_from_mesh(mesh, gpu)`
to upload the mesh and `with_buffer` to add its layout to the pipeline.
The [indexed example][indexed] binds multiple buffers in declaration order.
The [instancing example][instances] advances an instance buffer once per
instance.

## Pipelines and immediate data

Use `RenderPipelineBuilder::with_immediate_data` to declare the size in
bytes. A four-component float vector followed by a four-by-four float
matrix occupies 80 bytes. Bind the pipeline and supply
`RenderCommand::Immediates` with a four-byte aligned byte offset and
a vector of 32-bit words. Pass all 20 words to initialize this example
in one command. See the [uniform buffer demo][uniforms] for the same
transform in a bind group.

## Viewport and Scissor

The viewport maps the scene to physical pixels. The scissor clips draws
without rescaling the scene. Measure both from the top left of the active
destination. A pass starts with a scissor matching its viewport, so most
draws need only the viewport on `BeginRenderPass` or `BeginRenderPassTo`.

- Use `SetViewport` to move or resize the mapping while keeping a fixed clip.
- Use `SetScissor` to replace just the clip. Its origin stays relative to
  the destination even when the viewport moves.
- Use `SetViewportAndScissor` to reset both, for example when returning
  from a map inset to the full window.

Both rectangles must be nonempty and fit the current destination. Viewport
depths must be finite and satisfy `0 <= min_depth <= max_depth <= 1`.
Omit draws for invisible panels. If a resize makes a command invalid,
`try_render` returns `RenderError::Configuration` without submitting or
presenting the list. Rebuild the list using the current dimensions.

The [migration guide](specs/rendering/viewport-and-scissor.md#compatibility-and-migration)
covers exhaustive matches and direct encoder calls. Handle setter errors
with `?`. For multiple views, record an update and a draw for each.

To migrate from the removed plural commands, replace `SetViewports`
with `SetViewportAndScissor { viewport }` and `SetScissors` with
`SetScissor { rect: ScissorRect::from(&viewport) }`.

## Submitting draw commands

Record pipeline, viewport, scissor, buffer and immediate state inside
the pass. A component returns the list from `on_render`. A direct caller
submits the list through `RenderContext::try_render`.

```rust
use lambda::render::{
  command::RenderCommand, viewport::ViewportBuilder, ResourceId,
};

fn triangle(
  pass: ResourceId,
  pipeline: ResourceId,
  size: (u32, u32),
) -> Vec<RenderCommand> {
  let viewport = ViewportBuilder::new().build(size.0, size.1);
  return vec![
    RenderCommand::BeginRenderPass { render_pass: pass, viewport },
    RenderCommand::SetPipeline { pipeline },
    RenderCommand::BindVertexBuffer { pipeline, buffer: 0 },
    RenderCommand::Draw { vertices: 0..3, instances: 0..1 },
    RenderCommand::EndRenderPass,
  ];
}
```

This list assumes a pipeline with one vertex buffer and no required bind
groups. A successful `true` result means Lambda called present. Empty
lists and offscreen-only passes return `false`. An offscreen-only list
skips surface acquisition and presentation. The [multipass demo][offscreen]
samples the offscreen texture in a subsequent surface pass.

The next example clips a triangle to the left half of the surface. Its size
and position stay the same as in an unclipped draw. It assumes an attached
pass and a pipeline using the [triangle vertex shader](../crates/lambda-rs/assets/shaders/triangle.vert),
which generates positions from vertex indices without a vertex buffer.

```rust
use lambda::render::{
  command::RenderCommand,
  viewport::{ScissorRect, ViewportBuilder},
  RenderContext,
  ResourceId,
};

fn clipped_triangle(
  context: &RenderContext,
  render_pass: ResourceId,
  pipeline: ResourceId,
) -> Vec<RenderCommand> {
  let (width, height) = context.surface_size();
  if width == 0 || height == 0 {
    return Vec::new();
  }

  let viewport = ViewportBuilder::new().build(width, height);
  let left = ScissorRect { x: 0, y: 0, width: width.div_ceil(2), height };

  return vec![
    RenderCommand::BeginRenderPass { render_pass, viewport },
    RenderCommand::SetPipeline { pipeline },
    RenderCommand::SetScissor { rect: left },
    RenderCommand::Draw { vertices: 0..3, instances: 0..1 },
    RenderCommand::EndRenderPass,
  ];
}
```

Return the list from the component's `on_render` callback. For direct
submission, pass it to `RenderContext::try_render` and handle the result.
Remove `SetScissor` to draw the entire triangle.

## Text in a color pass

Enable [`text-layout`](features.md#text-features) to measure text before
creating a window. Enable `text-rendering` for typed spans and drawing.
Add `text-markup` for trusted style tags, or use `text` for all three.
The [overlay example](../crates/lambda-rs/examples/text_overlay.rs)
shows how to draw a label and scene in one submission. It accepts a
font path as its first argument and defaults to a demo face in a source
checkout.

The `lambda-rs` package contains no font files. Choose a family for each
layout. [North Harbor](../demos/README.md#gpu-text-and-picking) loads
its own fonts from disk once and reuses them when the window resizes.
Applications that previously used `lambda::text::bundled` can supply
their own assets to `Font::from_bytes` or load them with `Font::from_file`.
For example, embed the two weights used by a score label.

```rust
use lambda::text::{FaceStyle, Font, FontFamily, TextLayoutBuilder};

let regular = Font::from_bytes(include_bytes!("../assets/Regular.ttf"))?;
let bold = Font::from_bytes(include_bytes!("../assets/Bold.ttf"))?;
let family = FontFamily::new(&regular).with_face(FaceStyle::Bold, &bold);
let score = TextLayoutBuilder::new(&family, 16.0)
  .build_markup("Score [b]42[/b]")?;
```

This example requires `text-markup`. Both `[b]` and a typed bold span
select the family's bold face. If the requested weight is missing, Lambda
tries the regular face. Size and color tags work with a single face.

1. Load each font once with `Font::from_bytes` or `Font::from_file`.
   Use `FontFamily` to associate the regular face with bold and italic
   faces. Add fallback families in priority order. Use `build` for
   literal player input and `build_spans` for styled runs. Retain the
   layout until the content, fonts or layout constraints change.
   `missing_ranges()` identifies visible UTF-8 ranges that needed a
   replacement. Add a covering font and rebuild to resolve them.
2. Position the layout with `TextDraw`. Add draws to a `TextBatch` in
   paint order. Insert `RenderCommand::DrawText { batch }` between the
   start and end of a surface or offscreen color pass. Before drawing
   more geometry, rebind the pipeline, vertex and index buffers, bind
   groups and immediates used by that geometry.
3. Handle `RenderCommand::DrawText { batch }` in exhaustive matches.
   Cargo can enable the variant through another dependency. Check the
   resolved features with `cargo tree -e features -i lambda-rs`. The
   [consumer example](../crates/lambda-rs/tests/text_features/consumer.rs)
   covers an application that enables markup while an overlay enables
   rendering.

### Placement and picking

The application chooses the number of physical pixels per layout pixel.
For example, at a scale of 1.5, a logical margin of 8 becomes a physical
origin of 12. Pass `[12.0, 12.0]` to `TextDraw::screen` and `1.5` to
`with_scale`. An anchored label uses the same scale but takes its origin
in world coordinates. A world label takes world units per layout pixel
and turns and zooms with the camera. Recreate draws when their scale or
camera changes. Match the camera viewport to the active pass.

Pointer events and clip rectangles already use physical target pixels.
For an inset, first map the pointer into the source texture. Check the
clip before starting a drag, then pass `draw.to_local(pointer)?` to
`layout.hit_test`. Use the resulting position with `layout.caret`.
Selections and colors refer to visible byte ranges on grapheme boundaries.
The [specification example](specs/rendering/text-rendering.md#example)
combines multilingual spans with all three placements.

### Sizing the cache and recovering from errors

The default context allocates 1 MiB atlas pages on demand up to 16 MiB
and accepts 65,536 visible glyph instances across all passes in one list.
Size the atlas for distinct glyph images visible together. Repeating a
letter at one bitmap size reuses its image but still needs one instance
per visible occurrence. World text uses distance fields by default so
zooming can reuse the same images. Use `with_text_limits` on the context
builder to set a byte budget and instance limit. Only full pages count.

Handle `TextError` when loading fonts, building layouts and querying
positions. Use `try_render` to distinguish a surface error from
`RenderError::Configuration`. If a list exceeds capacity, submit fewer
visible glyphs or rebuild the context with suitable limits. A glyph
larger than a single 1,024 × 1,024 page including padding requires a
smaller bitmap or a different technique. A rejected preflight preserves
the cache. After an interrupted upload, retry the corrected list and
let Lambda regenerate affected images. Retained layouts remain valid.

## Resizing

`Window::dimensions()` reports the original logical request. Use
`RenderContext::surface_size()` for physical pixels. The runtime handles
surface resize before notifying components. Rebuild viewports from the
current drawable size and skip presentation while either dimension is zero.
Direct loops receive physical dimensions in `WindowLoopEvent::Resized`.
For [offscreen passes](specs/rendering/offscreen-render-targets-and-multipass.md),
use `OffscreenTarget::size()` even after a window resize. The target
retains its dimensions until the application replaces it.

Lambda retries acquisition once after an outdated configuration or lost
surface. It recreates a lost surface using the existing window. Suboptimal
frames remain usable. Timeouts, occlusion and validation failures remain
distinct so applications can handle them separately.

## Changelog

- 2026-12-26 (v0.6.0) — Document the replacement for the removed `SetScissors`.
- 2026-12-26 (v0.5.0) — Update migration guidance after removing `SetViewports`.
- 2026-12-25 (v0.4.0) — Show independent clipping, paired resets and retry.
- 2026-12-25 (v0.3.5) — Show clipping with the current commands, explain
  destination sizing, and link the proposed migration.
- 2026-12-25 (v0.3.4) — Explain font ownership and the overlay font argument.
- 2026-12-25 (v0.3.3) — Show how to supply font assets and register bold.
- 2026-12-25 (v0.3.2) — Explain how to load the four bundled fonts.
- 2026-12-25 (v0.3.1) — Explain text layout, placement, picking, cache
  sizing, command state and retries.
- 2026-12-22 (v0.3.0) — Document the active window lifecycle, graphics
  and shader upgrades, caller changes and tested examples.
- 2026-12-21 (v0.2.1) — Update the compiler prerequisite and link the
  pinned workspace toolchain.

[minimal]: ../crates/lambda-rs/examples/minimal.rs
[direct]: ../crates/lambda-rs/examples/direct_window.rs
[demos]: ../demos/README.md
[manifest]: ../crates/lambda-rs-platform/Cargo.toml
[lock]: ../Cargo.lock
[features]: features.md#lambda-rs
[triangle]: ../demos/render/src/bin/triangle.rs
[immediates]: ../demos/render/src/bin/immediates.rs
[indexed]: ../demos/render/src/bin/indexed_multi_vertex_buffers.rs
[instances]: ../demos/render/src/bin/instanced_quads.rs
[uniforms]: ../demos/render/src/bin/uniform_buffer_triangle.rs
[offscreen]: ../demos/render/src/bin/offscreen_post.rs
[winit]: https://docs.rs/winit/0.30.13/winit/changelog/v0_30/index.html
[resume]: https://docs.rs/winit/0.30.13/winit/application/trait.ApplicationHandler.html#tymethod.resumed
[graphics]: https://github.com/gfx-rs/wgpu/blob/v31.0.1/CHANGELOG.md
[present]: https://docs.rs/wgpu/31.0.1/wgpu/struct.Queue.html#method.present
[mapping]: https://github.com/gfx-rs/wgpu/blob/v31.0.1/wgpu/src/api/buffer.rs
