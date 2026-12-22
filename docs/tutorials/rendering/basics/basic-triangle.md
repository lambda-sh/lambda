---
title: "Basic Triangle: Vertex‑Only Draw"
document_id: "basic-triangle-tutorial-2025-12-16"
status: "draft"
created: "2025-12-16T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.3.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "triangle", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

A windowed graphics application needs a way to render geometry on screen.
A single triangle is enough to learn how Lambda moves from shader code to a
graphics processing unit (GPU) draw
without introducing the additional work of creating and uploading vertex
buffers.

Build a triangle whose vertex shader generates positions using
`gl_VertexIndex`. Give the scene an orthographic camera so the triangle stays
centered and proportional as the window changes size. This establishes the
render pass, pipeline, and camera setup used by later tutorials.

Reference implementation: `demos/render/src/bin/triangle.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Runtime and Component Skeleton](#step-1)
  - [Step 2 — Vertex and Fragment Shaders](#step-2)
  - [Step 3 — Compile Shaders with `ShaderBuilder`](#step-3)
  - [Step 4 — Build Render Pass and Pipeline](#step-4)
  - [Step 5 — Issue Render Commands](#step-5)
  - [Step 6 — Handle Window Resize](#step-6)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Render a triangle with a vertex shader driven by `gl_VertexIndex`.
- Learn the minimal `RenderCommand` sequence for a draw.
- Construct a `RenderPass` and `RenderPipeline` using builder APIs.
- Project world coordinates through a camera shared across the scene.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds: `cargo build --workspace`.
- The minimal demo runs: `cargo run -p lambda-demos-minimal --bin minimal`.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- Rendering commands MUST be issued inside an active render pass
  (`RenderCommand::BeginRenderPass` ... `RenderCommand::EndRenderPass`).
- The pipeline MUST be set before draw commands (`RenderCommand::SetPipeline`).
- The camera uniform at set 0, binding 0 MUST match the pipeline layout
  and be bound before drawing.
- The shader interface MUST match the pipeline configuration (no vertex buffers
  are declared for this example).
- Back-face culling MUST be disabled or the triangle winding MUST be adjusted.
  Rationale: the example’s vertex positions are defined in clockwise order.

## Data Flow <a name="data-flow"></a>

The triangle's shape is defined in the vertex shader, but the GPU still needs
to know where that shape should appear in the window. Prepare the shaders,
pipeline, and camera binding during attachment. Each frame, prepare the view
for the current physical viewport before issuing the draw. The vertex shader
uses the shared view-projection matrix to transform its world positions into
clip space.

```
Component::on_attach
  ShaderBuilder + SceneCamera::new → RenderPipelineBuilder

Component::on_render
  SceneCamera::prepare → BeginRenderPass → SetPipeline
    → SetBindGroup (camera) → Draw → EndRenderPass
```

This division allows the camera to respond to a change in window size while
the shaders and pipeline remain available for the next frame.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Runtime and Component Skeleton <a name="step-1"></a>

A component must retain enough state to render a frame whenever Lambda calls
it. Shaders and GPU resources can outlive an individual frame, while the
window dimensions can change with each resize.

Create a `DemoComponent` to hold the compiled shaders, render resource IDs,
the shared scene camera, and the physical surface dimensions. Register it
with an `ApplicationRuntime` so Lambda can drive its lifecycle.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    WindowEvent,
  },
  render::{
    command::RenderCommand,
    pipeline,
    render_pass,
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    viewport,
    RenderContext,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;

pub struct DemoComponent {
  fragment_shader: Shader,
  vertex_shader: Shader,
  render_pass_id: Option<lambda::render::ResourceId>,
  render_pipeline_id: Option<lambda::render::ResourceId>,
  /// Fitted view and its shared uniform, initialized on attachment.
  camera: Option<SceneCamera>,
  /// Current physical target width. Zero suspends the pass.
  width: u32,
  /// Current physical target height. Zero suspends the pass.
  height: u32,
}
```

At construction time, the runtime has yet to attach the component to the
renderer. Initialize `camera`, `render_pass_id`, and `render_pipeline_id` to
`None` and both dimensions to zero in `Default`. The `SceneCamera` import
provides the demo's reusable camera helper. Load the shaders in Step 3.

Configure the runtime next so it can create a window and invoke attachment,
update, and rendering callbacks.

```rust
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("2D Triangle Demo")
    .with_renderer_configured_as(move |render_context_builder| {
      return render_context_builder.with_render_timeout(1_000_000_000);
    })
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(1200, 600)
        .with_name("2D Triangle Window");
    })
    .with_component(move |runtime, demo: DemoComponent| {
      return (runtime, demo);
    })
    .build();

  start_runtime(runtime);
}
```

The requested 1200 × 600 window dimensions are logical dimensions. On a
high-density display the actual render target may have more pixels, so the
component will obtain its physical dimensions from the render context after
attachment.

### Step 2 — Vertex and Fragment Shaders <a name="step-2"></a>

A triangle requires three vertex positions. For this small example, the
vertex shader can generate all three using `gl_VertexIndex`, which identifies
the vertex within the draw. The coordinates define the shape in world space.
The shader must also project them into the coordinate system the GPU can
render.

Create `demos/render/src/shaders/triangle.vert`. Declare a camera uniform at
set 0, binding 0, and multiply each selected position by its view-projection
matrix.

```glsl
#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

vec2 positions[3];

void main() {
  positions[0] = vec2(0.0, -0.5);
  positions[1] = vec2(-0.5, 0.5);
  positions[2] = vec2(0.5, 0.5);

  vec2 pos = positions[gl_VertexIndex];
  gl_Position = camera.view_projection * vec4(pos, 0.0, 1.0);
}
```

With a draw of three vertices, the shader produces a triangle using the
positions array alone. The fragment shader in
`crates/lambda-rs/assets/shaders/triangle.frag` supplies its constant color.
The camera uniform is the only buffer this pipeline needs. Step 4 connects that uniform to the shader.

### Step 3 — Compile Shaders with `ShaderBuilder` <a name="step-3"></a>

The shader text defines how to compute vertices and fragments. The render
pipeline requires compiled shaders before it can execute those instructions.

Load the vertex shader relative to `demos/render/src/bin/triangle.rs` and the
shared fragment shader relative to the demo crate manifest. Compile both with
`ShaderBuilder` during component construction.

```rust
let triangle_vertex = VirtualShader::Source {
  source: include_str!("../shaders/triangle.vert").to_string(),
  kind: ShaderKind::Vertex,
  name: String::from("triangle"),
  entry_point: String::from("main"),
};

let triangle_fragment = VirtualShader::Source {
  source: include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/lambda-rs/assets/shaders/triangle.frag"
  ))
  .to_string(),
  kind: ShaderKind::Fragment,
  name: String::from("triangle"),
  entry_point: String::from("main"),
};

// Create a shader builder to compile the shaders.
let mut builder = ShaderBuilder::new();
let vs = builder.build(triangle_vertex);
let fs = builder.build(triangle_fragment);
```

Store `vs` and `fs` as `vertex_shader` and `fragment_shader` in `Default` so
`on_attach` can use them to construct a pipeline after the GPU is available.

### Step 4 — Build Render Pass and Pipeline <a name="step-4"></a>

Consider what happens when rendering our triangle in an 800 × 600 window.
If we pass the vertex positions directly into clip space, the horizontal and
vertical axes scale differently. Resizing the window can therefore distort
the triangle.

To solve this, we need to establish a consistent relationship between world
units and screen pixels. Use the public `Camera2DBuilder` to create an
orthographic camera whose zoom is determined by the shorter physical
dimension of the viewport. The calculation frames a two-unit square centered
at the world origin.

The demos share this calculation through `SceneCamera` in
`demos/shared/camera.rs`, exported by `lambda_demos_render::camera` and
`lambda_demos_physics::camera`.

```rust
pub fn fitted_camera(viewport: &Viewport) -> Result<Camera2D, Camera2DError> {
  let zoom = viewport.width.min(viewport.height) as f32 * 0.5;
  return Camera2DBuilder::new().with_zoom(zoom).build(viewport);
}
```

For an 800 × 600 viewport, this calculation produces a zoom of 300 physical
pixels per world unit. Resizing to 600 × 800 produces the same zoom, allowing
the triangle to maintain its proportions in either orientation. The longer
axis reveals more of the scene.

The vertex shader needs access to the resulting view-projection matrix. To
provide that access, `SceneCamera` owns a public `CameraBinding`. The binding
allocates a uniform buffer and bind group once, then uploads a different
matrix as the view changes. Its layout exposes a vertex-stage uniform at
binding 0, and the helper returns a bind command for the selected set index.
See the [camera specification](../../../specs/rendering/camera-2d.md) for the
public interface and matrix conventions.

Create the camera in `on_attach` after obtaining the physical dimensions with
`surface_size()`. Include its layout at set 0 when constructing the pipeline
so it matches the shader declaration. Disable back-face culling because the
triangle's vertices are clockwise.

```rust
fn on_attach(
  &mut self,
  render_context: &mut RenderContext,
) -> Result<ComponentResult, String> {
  logging::info!("Attached the demo component to the renderer");
  (self.width, self.height) = render_context.surface_size();
  let camera = SceneCamera::new(render_context)?;

  let render_pass = render_pass::RenderPassBuilder::new().build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
  );

  let pipeline = pipeline::RenderPipelineBuilder::new()
    .with_layouts(&[camera.layout()])
    .with_culling(pipeline::CullingMode::None)
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      &render_pass,
      &self.vertex_shader,
      Some(&self.fragment_shader),
    );

  // Attach the render pass and pipeline to the render context
  self.render_pass_id = Some(render_context.attach_render_pass(render_pass));
  self.render_pipeline_id = Some(render_context.attach_pipeline(pipeline));

  logging::info!("Attached the DemoComponent.");
  self.camera = Some(camera);
  return Ok(ComponentResult::Success);
}
```

Registering the render pass and pipeline gives the component resource IDs
with which to select them during a frame. Retain the camera alongside those
IDs so each subsequent draw can use the same uniform binding.

### Step 5 — Issue Render Commands <a name="step-5"></a>

The pipeline is ready to render, but the viewport and projection must agree
with the dimensions of the current surface. If the window changes size, the
camera may need to upload a new matrix before the triangle can be drawn.

Build a physical viewport and call `SceneCamera::prepare` before recording
the pass. It returns the viewport and camera bind command after a successful
preparation. An empty viewport or failed upload returns `None`, allowing the
next frame to retry without issuing an invalid draw. The helper caches the
last successfully uploaded viewport to avoid rewriting an unchanged matrix.

```rust
fn on_render(
  self: &mut DemoComponent,
  render_context: &mut lambda::render::RenderContext,
) -> Vec<RenderCommand> {
  let target =
    viewport::ViewportBuilder::new().build(self.width, self.height);
  let Some((viewport, bind_camera)) =
    self.camera.as_mut().and_then(|camera| {
      return camera.prepare(render_context, target, 0);
    })
  else {
    return Vec::new();
  };

  // Begin the pass first, then set pipeline/state inside
  return vec![
    RenderCommand::BeginRenderPass {
      render_pass: self
        .render_pass_id
        .expect("No render pass attached to the component"),
      viewport,
    },
    RenderCommand::SetPipeline {
      pipeline: self
        .render_pipeline_id
        .expect("No pipeline attached to the component"),
    },
    bind_camera,
    RenderCommand::Draw {
      vertices: 0..3,
      instances: 0..1,
    },
    RenderCommand::EndRenderPass,
  ];
}
```

The command order mirrors the data the draw needs. Begin the pass to
establish the viewport and scissor, select the pipeline, bind the camera
uniform, and request three vertices. Return an empty command list when
preparation fails so rendering can resume with a valid target.

### Step 6 — Handle Window Resize <a name="step-6"></a>

The previous step uses the stored dimensions to prepare the camera. When a
user resizes the window, those dimensions must follow the physical render
target. A minimized window can also temporarily report zero size.

Subscribe to window and keyboard events, and store the width and height from
`WindowEvent::Resize` directly, including zero. The reference component logs
keyboard events to make it easier to observe runtime input.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW | EventMask::KEYBOARD;
}

fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
  match event {
    WindowEvent::Resize { width, height } => {
      logging::info!("Window resized to {}x{}", width, height);
      self.width = *width;
      self.height = *height;
    }
    WindowEvent::Close => {
      logging::info!("Window closed");
    }
  }
  return Ok(());
}

fn on_keyboard_event(&mut self, event: &Key) -> Result<(), String> {
  match event {
    Key::Pressed {
      scan_code: _,
      virtual_key,
    } => {
      logging::debug!("Key pressed: {:?}", virtual_key);
    }
    Key::Released {
      scan_code: _,
      virtual_key,
    } => {
      logging::debug!("Key released: {:?}", virtual_key);
    }
    Key::ModifierPressed {
      modifier: _,
      virtual_key,
    } => {
      logging::debug!("Modifier pressed: {:?}", virtual_key);
    }
  }
  return Ok(());
}
```

On the next `on_render`, the new dimensions drive both the viewport and the
camera. The same three world-space vertices still define the triangle. When a
zero-sized target becomes usable again, preparation succeeds and drawing
resumes.

## Validation <a name="validation"></a>

To verify that the camera preserves the triangle's shape, compare the scene
in windows with different aspect ratios. The resize and restore checks also
exercise camera preparation when the surface changes size.

- Build: `cargo build -p lambda-demos-render --bin triangle`
- Run: `cargo run -p lambda-demos-render --bin triangle`
- Expect a centered, solid-color, downward-pointing triangle. Resize to a
  tall and a wide window, then minimize and restore. The triangle stays
  proportional and centered as the longer axis reveals more of the scene.

## Notes <a name="notes"></a>

- Culling and winding
  - This tutorial disables culling via `.with_culling(CullingMode::None)`.
  - If culling is enabled, the vertex order in
    `demos/render/src/shaders/triangle.vert` SHOULD be updated to
    counter-clockwise winding for a default `front_face = CCW` pipeline.
- Debugging
  - If the window is blank, verify that the pipeline is set inside the render
    pass, the camera group is bound at set 0, and the draw uses `0..3` vertices.

## Conclusion <a name="conclusion"></a>

A three-vertex draw now works in windows of different shapes and sizes. The
vertex shader defines the triangle in world space, the shared camera
maintains its proportions, and the render pass and pipeline provide the GPU
state needed to draw it. This separation is the starting point for rendering
multiple objects through the same camera in the next tutorial.

## Exercises <a name="exercises"></a>

- Exercise 1: Change the triangle color
  - Modify `crates/lambda-rs/assets/shaders/triangle.frag` to output a different
    constant color.
- Exercise 2: Enable back-face culling
  - Set `.with_culling(CullingMode::Back)` and update the vertex order in
    `demos/render/src/shaders/triangle.vert` to counter-clockwise.
- Exercise 3: Add a second triangle
  - Add per-draw position data and issue a second `Draw` using the same
    camera.
- Exercise 4: Introduce immediates
  - Add an immediate data block for color and position and port the shader interface to
    match `demos/render/src/bin/triangles.rs`.
- Exercise 5: Replace `gl_VertexIndex` with a vertex buffer
  - Create a vertex buffer for positions and update the pipeline and shader
    inputs accordingly.
- Exercise 6: Change the scene framing
  - Adjust the fitted zoom in `demos/shared/camera.rs` and compare visible
    world bounds across window sizes. The shared helper affects other demos.

## Changelog <a name="changelog"></a>

- 0.3.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.3.0 (2026-12-22): Project the demo through the shared orthographic camera and document physical viewport handling.
- 0.2.4 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.2.3 (2026-01-16): Normalize event handler terminology.
- 0.2.2 (2026-01-16): Add `event_mask()` and `on_window_event` resize example.
- 0.2.1 (2026-01-16): Replace deprecated `on_event` references with per-category handlers.
- 0.2.0 (2026-01-05): Update for wgpu v28; rename push constants to immediates in exercises.
- 0.1.0 (2025-12-16): Initial draft aligned with
  `demos/render/src/bin/triangle.rs`.
