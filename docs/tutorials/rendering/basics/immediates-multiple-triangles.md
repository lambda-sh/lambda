---
title: "Immediates: Draw Multiple 2D Triangles"
document_id: "immediates-multiple-triangles-tutorial-2025-12-16"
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
tags: ["tutorial", "graphics", "immediates", "triangle", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

Immediates (formerly push constants in wgpu < v28) provide a small block of
per-draw data that is cheap to update and does not require buffers or bind
groups. This tutorial draws multiple 2D triangles by looping over a set of
immediate values and issuing one draw per triangle. A shared camera projects
all four triangles while immediates control each object’s world transform
and color.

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

- The CPU constructs the pipeline, camera binding, and render pass in `on_attach`.
- The CPU prepares the camera for the current physical viewport in `on_render`.
- Bind the camera once, then issue an `Immediates` and `Draw` pair for each object.

```
SceneCamera::prepare → BeginRenderPass → SetPipeline → SetBindGroup
  → (Immediates → Draw) × 4 → EndRenderPass

Vertex shader: base vertex → scale + translation → camera → clip space
```

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Define the Immediate Data Layout <a name="step-1"></a>

Define the immediate data block in the vertex shader (using `push_constant`
syntax) and mirror it in Rust.

```glsl
layout(push_constant) uniform PushConstant {
  vec4 color;
  vec2 pos;
  vec2 scale;
} pcs;
```

```rust
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct ImmediateData {
  color: [f32; 4],
  pos: [f32; 2],
  scale: [f32; 2],
}
```

This layout provides per-draw color, translation, and scale.

### Step 2 — Shaders for Position, Scale, and Color <a name="step-2"></a>

Save the following shader in `demos/render/src/shaders/triangles.vert`.
The vertex shader selects a base position, applies the per-object scale and
world translation, and projects the result through the shared camera.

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
outputs the color received from the vertex shader. The camera and immediate
block supply scene-wide and object-specific data respectively.

### Step 3 — Build a Pipeline with Immediates <a name="step-3"></a>

Import `SceneCamera` from `lambda_demos_render::camera`. In
`TrianglesComponent` keep `camera: Option<SceneCamera>` and the surface
width and height (`u32`), initialized to `None` and zero in `Default`.
Use the following imports, component fields and default constructor.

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

The shaders are compiled from the files in Step 2. Create the camera binding
before pipeline construction and declare both its layout and the
immediate-data range.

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

The pipeline can now access the camera at set 0 and the per-triangle
immediate data. The camera is retained for subsequent frames.

### Step 4 — Set Immediates per Draw <a name="step-4"></a>

Prepare the camera from the current physical target. Create four immediate
records with individual colors, positions and scales. Bind the camera once
and emit the immediate/draw pair for each triangle.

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

Convert each `#[repr(C)]` record to the `u32` words consumed by
`RenderCommand::Immediates` using the demo’s helper.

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

The layout established in Step 1 makes the conversion possible. None of
the object-specific data requires an object buffer or bind group. The shared
camera uniform is reused by all four draws.

### Step 5 — Input and Resize Handling <a name="step-5"></a>

Subscribe to window and keyboard events. Record the actual surface size on
resize, and update the first triangle’s position when WASD keys are pressed.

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

The next frame refits the camera if the viewport changed and supplies the new
world position through the first triangle’s immediate data. The other three
triangles retain their transforms.

## Validation <a name="validation"></a>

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

This tutorial demonstrates per-draw customization using immediates (wgpu's v28
replacement for push constants) by looping over a set of immediate values and
issuing repeated draws within one render pass and through one shared camera.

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

- 0.3.0 (2026-12-22): Bind one fitted orthographic camera for the four world-space draws and update the shader and resize instructions.
- 0.2.4 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.2.3 (2026-01-16): Normalize event handler terminology.
- 0.2.2 (2026-01-16): Add `event_mask()` and `on_*_event` handler examples.
- 0.2.1 (2026-01-07): Remove stage usage from immediates API examples.
- 0.2.0 (2026-01-05): Updated to use wgpu v28 immediates terminology.
- 0.1.0 (2025-12-16): Initial draft aligned with
  `demos/render/src/bin/triangles.rs`.
