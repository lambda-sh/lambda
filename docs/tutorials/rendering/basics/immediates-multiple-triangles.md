---
title: "Immediates: Draw Multiple 2D Triangles"
document_id: "immediates-multiple-triangles-tutorial-2025-12-16"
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
tags: ["tutorial", "graphics", "immediates", "triangle", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

The Basic Triangle tutorial renders a single shape from three implicit
vertices. Drawing several triangles introduces another problem: each triangle
needs its own position, scale, and color while sharing the same geometry and
view.

Immediates (formerly push constants in wgpu < v28) let a draw supply a small
block of object-specific data without creating a separate buffer and bind
group for each object. Use an immediate block for each of four triangles and
one shared camera to project the resulting world positions.

> **Note:** In wgpu v28, push constants were renamed to "immediates" and gated
> behind the `Features::IMMEDIATES` feature flag. The GLSL shaders still use
> `layout(push_constant)` syntax.

Reference implementation: `demos/render/src/bin/triangles.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Define the Immediate Data Layout](#step-1)
  - [Step 2 — Shaders for Position, Scale, and Color](#step-2)
  - [Step 3 — Build a Pipeline with Immediates](#step-3)
  - [Step 4 — Immediates per Draw](#step-4)
  - [Step 5 — Input and Resize Handling](#step-5)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Define an immediate data block in GLSL (using `push_constant`) and mirror it in Rust.
- Build a pipeline that declares an immediate data range.
- Draw multiple triangles by setting per-draw immediates and issuing draws.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds: `cargo build --workspace`.
- The minimal demo runs: `cargo run -p lambda-demos-minimal --bin minimal`.
- Complete the [Basic Triangle](basic-triangle.md) tutorial for the shared
  orthographic camera setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- Immediate data layout MUST match between shader and Rust in size, alignment,
  and field order (`#[repr(C)]` is required on the Rust struct).
- The pipeline MUST declare an immediate data range that matches the shader
  immediate block size.
- The immediate byte slice length MUST match the pipeline's declared size.
- The camera uniform MUST be bound at set 0, binding 0 before scene draws.
- Back-face culling MUST be disabled or the triangle winding MUST be adjusted.
  Rationale: the example’s vertex positions are defined in clockwise order.

## Data Flow <a name="data-flow"></a>

All four triangles use the same render pass, pipeline, and physical
viewport. Prepare the camera in `on_render` so their positions share one
view of the scene. Each draw then requires its own immediate block containing
the values that distinguish one triangle from the next.

```
SceneCamera::prepare → BeginRenderPass → SetPipeline → SetBindGroup
  → (Immediates → Draw) × 4 → EndRenderPass

Vertex shader: base vertex → scale + translation → camera → clip space
```

Binding the camera once keeps the shared projection available while pairs of
`Immediates` and `Draw` commands select individual objects.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Define the Immediate Data Layout <a name="step-1"></a>

To give each triangle a different appearance, the CPU must supply the shader
with a color, a translation, and a scale for the current draw. Immediates
provide a compact way to send these values alongside the draw commands.

Define a GLSL immediate block using `push_constant` syntax.

```glsl
layout(push_constant) uniform PushConstant {
  vec4 color;
  vec2 pos;
  vec2 scale;
} pcs;
```

The shader consumes a sequence of bytes. Define `ImmediateData` in Rust with
the corresponding field order and representation so the CPU can construct
those bytes consistently.

```rust
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct ImmediateData {
  color: [f32; 4],
  pos: [f32; 2],
  scale: [f32; 2],
}
```

This layout gives each draw its own color and transform. A later step will
convert each record to the words required by the immediate command.

### Step 2 — Shaders for Position, Scale, and Color <a name="step-2"></a>

Reusing the base triangle's vertices makes it possible to draw many copies,
but each copy must occupy its own place in the world. Apply the object's
scale and translation before projection so every triangle shares the
camera's coordinate system.

Save the vertex shader in `demos/render/src/shaders/triangles.vert`.

```glsl
#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout(push_constant) uniform PushConstant {
  vec4 color;
  vec2 pos;
  vec2 scale;
} pcs;

layout(location = 0) out vec4 vertex_color;

vec2 positions[3] = vec2[](
  vec2(0.0, -0.5),
  vec2(-0.5, 0.5),
  vec2(0.5, 0.5)
);

void main() {
  vec2 position = positions[gl_VertexIndex] * pcs.scale;
  vertex_color = pcs.color;
  gl_Position = camera.view_projection * vec4(position + pcs.pos, 0.0, 1.0);
}
```

The fragment shader at `crates/lambda-rs/assets/shaders/triangles.frag`
outputs the interpolated color supplied by the vertex shader. Each draw can
therefore change the triangle's appearance and world transform through
immediates while continuing to use the same camera matrix.

### Step 3 — Build a Pipeline with Immediates <a name="step-3"></a>

All four triangle draws require the same shaders and camera, so construct
their shared render resources once during attachment. The runtime will
initialize the camera when it has access to the render context and the actual
surface dimensions.

Import `SceneCamera` from `lambda_demos_render::camera`. Add the optional
camera and physical width and height (`u32`) to `TrianglesComponent`,
initializing them to `None` and zero in `Default`.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    VirtualKey,
    WindowEvent,
  },
  render::{
    command::RenderCommand,
    pipeline::{
      self,
    },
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

pub struct TrianglesComponent {
  triangle_vertex: Shader,
  vertex_shader: Shader,
  render_pass: Option<lambda::render::ResourceId>,
  render_pipeline: Option<lambda::render::ResourceId>,
  /// Fitted view and its shared uniform, initialized on attachment.
  camera: Option<SceneCamera>,
  /// Current physical target width. Zero suspends the pass.
  width: u32,
  /// Current physical target height. Zero suspends the pass.
  height: u32,
  animation_scalar: f32,
  position: (f32, f32),
}

impl Default for TrianglesComponent {
  /// Load in shaders upon creation.
  fn default() -> Self {
    // Specify virtual shaders to use for rendering
    let triangle_vertex = VirtualShader::Source {
      source: include_str!("../shaders/triangles.vert").to_string(),
      kind: ShaderKind::Vertex,
      name: String::from("triangles"),
      entry_point: String::from("main"),
    };

    let triangle_fragment = VirtualShader::Source {
      source: include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/lambda-rs/assets/shaders/triangles.frag"
      ))
      .to_string(),
      kind: ShaderKind::Fragment,
      name: String::from("triangles"),
      entry_point: String::from("main"),
    };

    // Create a shader builder to compile the shaders.
    let mut builder = ShaderBuilder::new();
    let vs = builder.build(triangle_vertex);
    let fs = builder.build(triangle_fragment);

    return TrianglesComponent {
      vertex_shader: vs,
      triangle_vertex: fs,
      render_pass: None,
      render_pipeline: None,
      camera: None,
      width: 0,
      height: 0,
      animation_scalar: 0.0,
      position: (0.0, 0.0),
    };
  }
}
```

The shader from Step 2 expects both immediate data and a camera uniform. The
pipeline must declare the size of that immediate block and the camera's bind
group layout before it can execute a draw.

Create the camera during `on_attach`, include its layout at set 0, and
declare the immediate-data range.

```rust
fn on_attach(
  &mut self,
  render_context: &mut RenderContext,
) -> Result<ComponentResult, String> {
  (self.width, self.height) = render_context.surface_size();
  let camera = SceneCamera::new(render_context)?;

  let render_pass = render_pass::RenderPassBuilder::new().build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
  );

  let immediate_data_size = std::mem::size_of::<ImmediateData>() as u32;
  let pipeline = pipeline::RenderPipelineBuilder::new()
    .with_layouts(&[camera.layout()])
    .with_culling(pipeline::CullingMode::None)
    .with_immediate_data(immediate_data_size)
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      &render_pass,
      &self.vertex_shader,
      Some(&self.triangle_vertex),
    );

  // Attach the render pass and pipeline to the render context
  self.render_pass = Some(render_context.attach_render_pass(render_pass));
  self.render_pipeline = Some(render_context.attach_pipeline(pipeline));

  logging::info!("Attached the DemoComponent.");
  self.camera = Some(camera);
  return Ok(ComponentResult::Success);
}
```

The resulting pipeline can use a single camera at set 0 while accepting new
object values before each draw. Retain the camera in the component for later
frames.

### Step 4 — Set Immediates per Draw <a name="step-4"></a>

The four triangles now share a pipeline. To distinguish them during a frame,
supply four records with different colors, positions, and scales. Since the
camera describes the entire scene, prepare and bind it once for the physical
target.

Record one immediate command followed by one draw for each object. This
ordering ensures each draw consumes the values intended for that triangle.

```rust
fn on_render(
  &mut self,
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

  let (x, y) = self.position;

  let triangle_data = &[
    ImmediateData {
      color: [
        1.0,
        1.0 * self.animation_scalar,
        0.5 * self.animation_scalar,
        1.0,
      ],
      pos: [x, y],
      scale: [0.3, 0.3],
    },
    ImmediateData {
      color: [0.0, 1.0, 0.0, 1.0],
      pos: [0.5, 0.0],
      scale: [0.4, 0.4],
    },
    ImmediateData {
      color: [0.0, 0.0, 1.0, 1.0],
      pos: [0.25, 0.5],
      scale: [0.5, 0.5],
    },
    ImmediateData {
      color: [1.0, 1.0, 1.0, 1.0],
      pos: [0.0, 0.0],
      scale: [0.5, 0.5],
    },
  ];

  let render_pipeline = self
    .render_pipeline
    .expect("No render pipeline actively set for rendering.");

  // All state setting must be inside the render pass
  let mut commands = vec![RenderCommand::BeginRenderPass {
    render_pass: self
      .render_pass
      .expect("Cannot begin the render pass when it doesn't exist."),
    viewport,
  }];

  commands.push(RenderCommand::SetPipeline {
    pipeline: render_pipeline,
  });
  commands.push(bind_camera);

  // Upload triangle data into the GPU at the vertex stage of the
  // pipeline before requesting to draw each triangle.
  for triangle in triangle_data {
    commands.push(RenderCommand::Immediates {
      pipeline: render_pipeline,
      offset: 0,
      bytes: Vec::from(immediate_data_to_bytes(triangle)),
    });
    commands.push(RenderCommand::Draw {
      vertices: 0..3,
      instances: 0..1,
    });
  }

  commands.push(RenderCommand::EndRenderPass);

  return commands;
}
```

`RenderCommand::Immediates` accepts a slice of `u32` words. Convert the
`#[repr(C)]` records from Step 1 using the demo's helper so the command can
carry the same field representation described by the shader.

```rust
pub fn immediate_data_to_bytes(immediate_data: &ImmediateData) -> &[u32] {
  let bytes = unsafe {
    let size_in_bytes = std::mem::size_of::<ImmediateData>();
    let size_in_u32 = size_in_bytes / std::mem::size_of::<u32>();
    let ptr = immediate_data as *const ImmediateData as *const u32;
    std::slice::from_raw_parts(ptr, size_in_u32)
  };

  return bytes;
}
```

Each draw now consumes an object-specific block while the camera uniform
remains shared across all four triangles. This provides multiple appearances
and positions with one reusable scene pipeline.

### Step 5 — Input and Resize Handling <a name="step-5"></a>

Moving a triangle changes its world position, while resizing the window
changes how the camera maps that world onto the render target. Handle the
two events independently so resizing preserves the layout of the objects.

Subscribe to window and keyboard events. Store the physical dimensions from
each resize and change the first triangle's position when WASD keys are
pressed.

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
  if let Key::Pressed {
    scan_code: _,
    virtual_key,
  } = event
  {
    match virtual_key {
      Some(VirtualKey::KeyW) => {
        self.position.1 -= 0.01;
      }
      Some(VirtualKey::KeyS) => {
        self.position.1 += 0.01;
      }
      Some(VirtualKey::KeyA) => {
        self.position.0 -= 0.01;
      }
      Some(VirtualKey::KeyD) => {
        self.position.0 += 0.01;
      }
      _ => {}
    }
  }
  return Ok(());
}
```

At the next draw, the camera refits a changed viewport and the first
triangle's immediate block contains the updated world position. The other
three immediate records keep their existing transforms.

## Validation <a name="validation"></a>

Use keyboard input to distinguish object-specific immediate data from the
shared projection. Moving one triangle should affect its position alone,
while changing the window shape should preserve the relationships between
all four triangles.

- Build: `cargo build -p lambda-demos-render --bin triangles`
- Run: `cargo run -p lambda-demos-render --bin triangles`
- Press A repeatedly to move the small red triangle out from behind the white triangle.
  Verify WASD moves the red triangle only. Resize to wide and tall windows
  and minimize/restore. The four triangles retain their colors, relative
  scales and world positions.

## Notes <a name="notes"></a>

- Immediate data limits
  - Immediate data is device-limited; the declared size MUST remain within the
    GPU's supported immediate data range. wgpu v28 requires the `Features::IMMEDIATES`
    feature to be enabled.
- Layout correctness
  - The Rust `ImmediateData` type MUST remain `#[repr(C)]` and must not include
    padding-sensitive fields without validating the matching GLSL layout.
- Naming
  - The reference implementation stores the fragment shader in the field named
    `triangle_vertex`; treat it as the fragment shader when extending the code.

## Conclusion <a name="conclusion"></a>

The four draws reuse one pipeline and one camera. Immediates supply the
small values that vary between objects, so moving or recoloring a triangle
requires changing only its draw data. The same pattern applies to scenes
with several independently controlled objects.

## Exercises <a name="exercises"></a>

- Exercise 1: Animate color or scale
  - Update `animation_scalar` each frame and modulate one triangle’s color or
    scale over time.
- Exercise 2: Add per-triangle rotation
  - Extend the immediate data block with an angle and rotate positions in the
    vertex shader.
- Exercise 3: Enable back-face culling
  - Set `.with_culling(CullingMode::Back)` and update
    `demos/render/src/shaders/triangles.vert` to counter-clockwise
    winding.
- Exercise 4: Consolidate into instancing
  - Convert the per-triangle loop into one instanced draw and provide per-
    instance data via a vertex buffer.
- Exercise 5: Add a UI-controlled triangle count
  - Generate `triangle_data` dynamically from runtime state and draw an
    arbitrary number of triangles.

## Changelog <a name="changelog"></a>

- 0.3.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.3.0 (2026-12-22): Bind one fitted orthographic camera for the four world-space draws and update the shader and resize instructions.
- 0.2.4 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.2.3 (2026-01-16): Normalize event handler terminology.
- 0.2.2 (2026-01-16): Add `event_mask()` and `on_*_event` handler examples.
- 0.2.1 (2026-01-07): Remove stage usage from immediates API examples.
- 0.2.0 (2026-01-05): Updated to use wgpu v28 immediates terminology.
- 0.1.0 (2025-12-16): Initial draft aligned with
  `demos/render/src/bin/triangles.rs`.
