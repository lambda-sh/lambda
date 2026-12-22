---
title: "Basic Triangle: Vertex‑Only Draw"
document_id: "basic-triangle-tutorial-2025-12-16"
status: "draft"
created: "2025-12-16T00:00:00Z"
last_updated: "2026-12-22T03:59:22Z"
version: "0.3.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "6b25b115e3182a7c34653503904fce153cea27c8"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "triangle", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

This tutorial renders a single 2D triangle using a vertex shader that derives
positions from `gl_VertexIndex`. The implementation uses no vertex buffers and
demonstrates a render pass, pipeline, and shared orthographic camera in
`lambda-rs`. The camera uniform preserves the triangle’s proportions when
the physical surface changes size.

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

- The CPU builds shaders, camera binding, and pipeline once in `on_attach`.
- `on_render` prepares a physical viewport and issues the camera bind command.
- The GPU generates world positions from `gl_VertexIndex` and projects them
  into clip space using the camera uniform.

```
Component::on_attach
  ShaderBuilder + SceneCamera::new → RenderPipelineBuilder

Component::on_render
  SceneCamera::prepare → BeginRenderPass → SetPipeline
    → SetBindGroup (camera) → Draw → EndRenderPass
```

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Runtime and Component Skeleton <a name="step-1"></a>

Create an `ApplicationRuntime` and register `DemoComponent`. The component
owns its shader objects, render resource IDs, a scene camera, and physical
surface dimensions.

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

The `SceneCamera` import refers to the demo helper. Initialize `camera`, `render_pass_id`, and `render_pipeline_id` to `None` and
both dimensions to zero in `Default`. Load the shaders in Step 3. The runtime
creates the window and invokes the component’s lifecycle methods.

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

The requested window dimensions describe the logical window. The render
context supplies the actual physical pixel dimensions once attached.

### Step 2 — Vertex and Fragment Shaders <a name="step-2"></a>

Create `demos/render/src/shaders/triangle.vert`. The vertex shader derives
world coordinates from `gl_VertexIndex` and uses the view-projection matrix
at set 0, binding 0 to place them in clip space.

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

The draw still needs only three implicit vertices. The fragment shader in
`crates/lambda-rs/assets/shaders/triangle.frag` supplies a constant color.
The camera uses a uniform buffer, even though the pipeline has no vertex
buffers.

### Step 3 — Compile Shaders with `ShaderBuilder` <a name="step-3"></a>

Load the demo’s vertex shader relative to `demos/render/src/bin/triangle.rs`
and the shared fragment shader relative to the demo crate manifest.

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

Store the resulting `vs` and `fs` shaders as `vertex_shader` and
`fragment_shader` in `Default`. They will be passed to the pipeline builder
when the runtime calls `on_attach`.

### Step 4 — Build Render Pass and Pipeline <a name="step-4"></a>

World coordinates describe the scene independently of the window. Clip
coordinates describe the region the GPU can render. The orthographic camera
projects the first into the second while maintaining equal pixel scale on
both axes.

The demos share `SceneCamera` from `demos/shared/camera.rs`, exported by
`lambda_demos_render::camera` and `lambda_demos_physics::camera`. It uses the
public `Camera2DBuilder` to frame a two-unit square centered at the world
origin. Zoom is half the shorter viewport dimension, measured in physical
pixels per world unit. For example, in an 800 × 600 viewport one world unit
spans 300 pixels; in a 600 × 800 viewport it also spans 300 pixels. The
longer axis reveals more of the scene.

```rust
pub fn fitted_camera(viewport: &Viewport) -> Result<Camera2D, Camera2DError> {
  let zoom = viewport.width.min(viewport.height) as f32 * 0.5;
  return Camera2DBuilder::new().with_zoom(zoom).build(viewport);
}
```

`SceneCamera` owns a public `CameraBinding`. The binding supplies a single
vertex-stage uniform at binding 0. It allocates the buffer and bind group
once, uploads a camera’s view-projection matrix when the view changes, and
returns the bind command for the chosen set index. See the
[camera specification](../../../specs/rendering/camera-2d.md) for the public
interface and matrix conventions.

Create the binding before building the pipeline in `on_attach`. Initialize
the physical dimensions from `surface_size()` and include the new layout at
set 0, which matches the shader. Disable culling for consistent visibility.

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

Resource IDs identify the registered pass and pipeline. The component
retains the camera so all subsequent draws can reuse its binding.

### Step 5 — Issue Render Commands <a name="step-5"></a>

Build a viewport from the stored physical dimensions and prepare the
camera before beginning the pass. `prepare` returns the viewport and a bind
command, or `None` for an empty viewport or failed upload. The helper caches
the last successfully uploaded viewport and retries failed uploads on later
frames.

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

`BeginRenderPass` establishes the viewport and scissor. Select the pipeline,
bind its camera group, and issue the three-vertex draw. If drawing is
suspended, return an empty command list.

### Step 6 — Handle Window Resize <a name="step-6"></a>

Subscribe to window and keyboard events. Use the physical dimensions in
`WindowEvent::Resize` directly, including zero when the target is suspended.
The reference component also logs keyboard events for debugging.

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

The next `on_render` prepares a camera for the resized target without
changing geometry. When usable dimensions return, the draw resumes.

## Validation <a name="validation"></a>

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

This tutorial demonstrates how to draw implicit vertices through a shared
orthographic camera. The pipeline and camera binding remain reusable while
the physical viewport and projection change with the window.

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

- 0.3.0 (2026-12-22): Project the demo through the shared orthographic camera and document physical viewport handling.
- 0.2.4 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.2.3 (2026-01-16): Normalize event handler terminology.
- 0.2.2 (2026-01-16): Add `event_mask()` and `on_window_event` resize example.
- 0.2.1 (2026-01-16): Replace deprecated `on_event` references with per-category handlers.
- 0.2.0 (2026-01-05): Update for wgpu v28; rename push constants to immediates in exercises.
- 0.1.0 (2025-12-16): Initial draft aligned with
  `demos/render/src/bin/triangle.rs`.
