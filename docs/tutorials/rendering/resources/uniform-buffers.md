---
title: "Uniform Buffers: Build a Spinning Triangle"
document_id: "uniform-buffers-tutorial-2025-10-17"
status: "draft"
created: "2025-10-17T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.6.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "uniform-buffers", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

A spinning triangle requires a new transformation each frame. Hard-coding
positions in a shader makes it difficult to change that transformation from
application state. A uniform buffer object (UBO) gives the CPU a reusable
way to send the current transformation to the shader.

Build a 3D triangle that rotates about its center and uses a perspective
camera to determine how it appears on screen. Store the model-view-projection
matrix in a uniform buffer and update its contents as the animation advances.

Reference implementation: `demos/render/src/bin/uniform_buffer_triangle.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Runtime and Component Skeleton](#step-1)
  - [Step 2 — Vertex and Fragment Shaders](#step-2)
  - [Step 3 — Mesh Data and Vertex Layout](#step-3)
  - [Step 4 — Uniform Data Layout in Rust](#step-4)
  - [Step 5 — Bind Group Layout at Set 0](#step-5)
  - [Step 6 — Create the Uniform Buffer and Bind Group](#step-6)
  - [Step 7 — Build the Render Pipeline](#step-7)
  - [Step 8 — Per‑Frame Update and Write](#step-8)
  - [Step 9 — Issue Draw Commands](#step-9)
  - [Step 10 — Handle Window Resize](#step-10)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Build a spinning triangle that reads a model‑view‑projection matrix from a uniform buffer.
- Learn how to define a uniform block in shaders and mirror it in Rust.
- Learn how to create a bind group layout, allocate a uniform buffer, and write per‑frame data.
- Learn how to construct a render pipeline and issue draw commands using Lambda’s builders.

## Prerequisites <a name="prerequisites"></a>

- Rust toolchain installed and the workspace builds: `cargo build --workspace`.
- Familiarity with basic Rust and the repository’s example layout.
- Ability to run demos: `cargo run -p lambda-demos-minimal --bin minimal`
  verifies setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- The uniform block layout in the shader and the Rust structure MUST match in size, alignment, and field order.
- The bind group layout in Rust MUST match the shader `set` and `binding` indices.
- Matrices MUST be provided in the order expected by the shader (column‑major in this example). Rationale: prevents implicit driver conversions and avoids incorrect transforms.
- Acronyms MUST be defined on first use (e.g., uniform buffer object (UBO)).

## Data Flow <a name="data-flow"></a>

Each frame needs a transform that combines the object's rotation and the
camera's perspective. The CPU obtains a viewport and column-major
model-view-projection matrix from `triangle_frame` and writes the matrix to
the uniform buffer. The vertex shader reads that buffer when it transforms
the mesh.

```
PerspectiveView + model → model-to-clip columns → try_write_value
  → Uniform Buffer (set 0, binding 0) → BindGroup → vertex shader
```

The changing matrix can be uploaded to the same buffer and bind group on
subsequent frames.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Runtime and Component Skeleton <a name="step-1"></a>

A rotating object needs to retain elapsed time and GPU resources across
frames so its animation can advance while reusing its mesh and uniform
buffer. The surface dimensions must also be available when the perspective
camera is computed.

Define `UniformBufferExample` with the required state and import
`triangle_frame` from the demo's perspective module.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  logging,
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayoutBuilder,
      BindingVisibility,
    },
    buffer::{
      BufferBuilder,
      Properties,
      Usage,
    },
    command::RenderCommand,
    mesh::{
      Mesh,
      MeshBuilder,
    },
    pipeline::RenderPipelineBuilder,
    render_pass::RenderPassBuilder,
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    vertex::{
      ColorFormat,
      VertexAttribute,
      VertexBuilder,
      VertexElement,
    },
    ResourceId,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::perspective::triangle_frame;

pub struct UniformBufferExample {
  elapsed_seconds: f32,
  shader: Shader,
  fragment_shader: Shader,
  mesh: Option<Mesh>,
  render_pipeline: Option<ResourceId>,
  render_pass: Option<ResourceId>,
  uniform_buffer: Option<lambda::render::buffer::Buffer>,
  bind_group: Option<ResourceId>,
  width: u32,
  height: u32,
}

impl Default for UniformBufferExample {
  fn default() -> Self {
    let triangle_vertex = VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      name: String::from("uniform-buffer"),
      entry_point: String::from("main"),
    };

    let triangle_fragment = VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      name: String::from("uniform-buffer"),
      entry_point: String::from("main"),
    };

    // Create a shader builder to compile the shaders.
    let mut builder = ShaderBuilder::new();
    let vs = builder.build(triangle_vertex);
    let fs = builder.build(triangle_fragment);

    return UniformBufferExample {
      elapsed_seconds: 0.0,
      shader: vs,
      fragment_shader: fs,
      mesh: None,
      render_pipeline: None,
      render_pass: None,
      uniform_buffer: None,
      bind_group: None,
      width: 0,
      height: 0,
    };
  }
}
```

The default constructor compiles the shaders described in Step 2. Create a
runtime and register the component so attachment can initialize the
physical dimensions and allocate the GPU resources.

```rust
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("Uniform Buffer Triangle Demo")
    .with_renderer_configured_as(move |render_context_builder| {
      return render_context_builder.with_render_timeout(1_000_000_000);
    })
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(1200, 600)
        .with_name("Uniform Buffer Triangle");
    })
    .with_component(move |runtime, demo: UniformBufferExample| {
      return (runtime, demo);
    })
    .build();

  start_runtime(runtime);
}
```

The runtime then supplies update and render callbacks so the same component
state can advance the animation and draw each frame.

### Step 2 — Vertex and Fragment Shaders <a name="step-2"></a>

The vertex shader receives positions in the triangle's local coordinate
system. For a spinning object viewed through a perspective camera, those
positions must undergo a model, view, and projection transformation before
the GPU renders them.

Define the shaders in `uniform_buffer_triangle.rs`. Use the uniform block
at set 0, binding 0 for the combined model-to-clip matrix.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 vertex_normal;
layout (location = 2) in vec3 vertex_color;

layout (location = 0) out vec3 frag_color;

layout (set = 0, binding = 0) uniform Globals {
  mat4 render_matrix;
} globals;

void main() {
  gl_Position = globals.render_matrix * vec4(vertex_position, 1.0);
  frag_color = vertex_color;
}

"#;

const FRAGMENT_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 frag_color;
layout (location = 0) out vec4 fragment_color;

void main() {
  fragment_color = vec4(frag_color, 1.0);
}

"#;

// ---------------------------- UNIFORM STRUCTURE ------------------------------

/// Combined transform consumed by the vertex shader.
```

The shader now needs only one matrix to project the object's vertices, and
the fragment shader outputs the interpolated vertex color. The following
steps connect the shader's uniform to data computed by the application.

### Step 3 — Mesh Data and Vertex Layout <a name="step-3"></a>

The triangle's local geometry remains fixed as the object rotates, so the
same vertex buffer can be used throughout the animation. The mesh must
provide the position, normal, and color attributes at the locations
expected by the shader.

Start `on_attach` by creating a render pass and a mesh of three vertices.

```rust
let render_pass = RenderPassBuilder::new().build(
  render_context.gpu(),
  render_context.surface_format(),
  render_context.depth_format(),
);

// Create triangle mesh.
let vertices = [
  VertexBuilder::new()
    .with_position([1.0, 1.0, 0.0])
    .with_normal([0.0, 0.0, 0.0])
    .with_color([1.0, 0.0, 0.0])
    .build(),
  VertexBuilder::new()
    .with_position([-1.0, 1.0, 0.0])
    .with_normal([0.0, 0.0, 0.0])
    .with_color([0.0, 1.0, 0.0])
    .build(),
  VertexBuilder::new()
    .with_position([0.0, -1.0, 0.0])
    .with_normal([0.0, 0.0, 0.0])
    .with_color([0.0, 0.0, 1.0])
    .build(),
];

let mesh = vertices
  .iter()
  .copied()
  .fold(MeshBuilder::new(), |builder, vertex| {
    return builder.with_vertex(vertex);
  })
  .with_attributes(vec![
    VertexAttribute {
      location: 0,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 0,
      },
    },
    VertexAttribute {
      location: 1,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 12,
      },
    },
    VertexAttribute {
      location: 2,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 24,
      },
    },
  ])
  .build();

logging::trace!("mesh: {:?}", mesh);
```

Keep the render pass and mesh available for the pipeline in Step 7. The
uniform matrix will transform these same local positions during every draw.

### Step 4 — Uniform Data Layout in Rust <a name="step-4"></a>

A uniform buffer stores the bytes the vertex shader reads as its matrix. If
Rust arranges the matrix differently from GLSL, a valid upload can still
produce an incorrect transform.

Mirror the shader block with a `#[repr(C)]` type containing four matrix
columns.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GlobalsUniform {
  /// Column-major model-to-clip matrix.
  pub render_matrix: [[f32; 4]; 4],
}

unsafe impl lambda::pod::PlainOldData for GlobalsUniform {}
```

Implementing `PlainOldData` lets the typed upload place the fixed-size
matrix in the buffer using the layout the shader expects.

### Step 5 — Bind Group Layout at Set 0 <a name="step-5"></a>

Creating a uniform buffer alone does not tell the GPU which shader
resource should read it. A bind group layout describes the binding
locations and shader stages allowed to access each resource.

In `on_attach`, declare a vertex-stage uniform at binding 0. Put this
layout first when constructing the pipeline to select set 0.

```rust
// Create a bind group layout with a single uniform buffer at binding 0.
let layout = BindGroupLayoutBuilder::new()
  .with_uniform(0, BindingVisibility::Vertex)
  .build(render_context.gpu());
```

This matches the shader's `Globals` block from Step 2. The bind group in the
next step will supply an actual buffer for that declaration.

### Step 6 — Create the Uniform Buffer and Bind Group <a name="step-6"></a>

The uniform buffer needs an initial matrix before it can be attached to a
bind group. The camera's perspective depends on the physical aspect ratio,
so read the render context's surface dimensions before computing it.

Use the shared `triangle_frame` helper to compute the initial model-to-clip
matrix by the same route as the animated frames. Seed the buffer with a
zero matrix when the target is empty. The first usable frame will replace
that placeholder before a draw.

```rust
(self.width, self.height) = render_context.surface_size();
// An empty surface has no draw. The first usable frame replaces
// the placeholder before the shader reads the uniform.
let initial_uniform = GlobalsUniform {
  render_matrix: triangle_frame(self.width, self.height, 0.0)
    .map(|(_, columns)| columns)
    .unwrap_or_default(),
};

let uniform_buffer = BufferBuilder::new()
  .with_length(std::mem::size_of::<GlobalsUniform>())
  .with_usage(Usage::UNIFORM)
  .with_properties(Properties::CPU_VISIBLE)
  .with_label("globals-uniform")
  .build(render_context.gpu(), vec![initial_uniform])?;

let bind_group = BindGroupBuilder::new()
  .with_layout(&layout)
  .with_uniform(0, &uniform_buffer, 0, None)
  .build(render_context.gpu());
```

The resulting uniform buffer supports CPU-visible updates, and the group
makes it accessible at binding 0. Because the object matrix includes its
camera transform, this example's shader obtains the complete projection
from that single uniform.

### Step 7 — Build the Render Pipeline <a name="step-7"></a>

The mesh and uniform buffer are ready, but the GPU needs a pipeline that
connects their layouts to the shaders. The triangle also rotates far enough
to reveal its back face, so configure culling to keep both sides visible.

Build the pipeline from the vertex buffer and uniform layout, register the
resources, and finish `on_attach`.

```rust
let pipeline = RenderPipelineBuilder::new()
  .with_culling(lambda::render::pipeline::CullingMode::None)
  .with_layouts(&[&layout])
  .with_buffer(
    BufferBuilder::build_from_mesh(&mesh, render_context.gpu())
      .expect("Failed to create buffer"),
    mesh.attributes().to_vec(),
  )
  .build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
    &render_pass,
    &self.shader,
    Some(&self.fragment_shader),
  );

self.render_pass = Some(render_context.attach_render_pass(render_pass));
self.render_pipeline = Some(render_context.attach_pipeline(pipeline));
self.mesh = Some(mesh);
self.uniform_buffer = Some(uniform_buffer);
self.bind_group = Some(render_context.attach_bind_group(bind_group));
return Ok(ComponentResult::Success);
```

The component retains the mesh, uniform buffer, and resource IDs for each
animation frame, enabling updates to the matrix without rebuilding the
pipeline.

### Step 8 — Per‑Frame Update and Write <a name="step-8"></a>

As the triangle turns, its model transform changes. The camera must also
account for depth, field of view, and the window's aspect ratio to produce
a consistent perspective. A camera computed for an old surface size could
distort the next frame.

The shared `PerspectiveView` in `demos/render/src/perspective.rs` adapts
`SimpleCamera` and scene-math functions to the public `Camera` interface.
Its `new` method returns `None` for a zero-sized physical target, and
`Camera::view_projection_matrix()` combines the projection and view matrices.

Use the shared `triangle_frame` helper to place the rotation around the
triangle's centroid. It scales the triangle by 0.5, rotates it about Y,
combines the model with the camera, and transposes the matrix once into
GLSL's column-major form for upload.

```rust
const TRIANGLE_CAMERA: SimpleCamera = SimpleCamera {
  position: [0.0, 0.0, 3.0],
  field_of_view_in_turns: 0.25,
  near_clipping_plane: 0.1,
  far_clipping_plane: 100.0,
};

pub fn triangle_frame(
  width: u32,
  height: u32,
  turns: f32,
) -> Option<(Viewport, [[f32; 4]; 4])> {
  let camera = PerspectiveView::new(TRIANGLE_CAMERA, width, height)?;
  let model = compute_model_matrix_about_pivot(
    [0.0, -1.0 / 3.0, 0.0],
    [0.0, 1.0, 0.0],
    turns,
    0.5,
    [0.0, 1.0 / 3.0, 0.0],
  );
  let columns = camera.view_projection_matrix().multiply(&model).transpose();
  return Some((camera.viewport().clone(), columns));
}
```

The helper returns both the correct viewport and an upload-ready matrix.
This keeps the projection tied to the render target. Advance the elapsed
time in the update callback to drive the next model transform.

```rust
fn on_update(
  &mut self,
  last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  self.elapsed_seconds += last_frame.as_secs_f32();
  return Ok(ComponentResult::Success);
}
```

At 0.12 turns per second, `on_render` can compute a new rotation from
elapsed time. Initial attachment and later frames use the same transformation
helper, which keeps the object pivot and framing consistent.

### Step 9 — Issue Draw Commands <a name="step-9"></a>

The camera helper computes the matrix on the CPU, but the GPU will continue
reading the existing uniform until its contents are updated. Write the
new matrix before submitting the draw so the vertex shader sees the current
animation state and perspective.

Request the viewport and matrix from `triangle_frame`. Skip the frame if the
surface is empty, the uniform is missing, or an upload fails.

```rust
fn on_render(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Vec<RenderCommand> {
  let turns = (self.elapsed_seconds * 0.12) % 1.0;
  let Some((viewport, render_matrix)) =
    triangle_frame(self.width, self.height, turns)
  else {
    return Vec::new();
  };

  let render_pass = self
    .render_pass
    .expect("Cannot begin the render pass when it doesn't exist.");
  let render_pipeline = self
    .render_pipeline
    .expect("No render pipeline actively set for rendering.");

  let bind_group = self.bind_group.expect("Bind group missing");

  let Some(uniform) = &self.uniform_buffer else {
    return Vec::new();
  };
  let value = GlobalsUniform { render_matrix };
  if let Err(error) = uniform.try_write_value(render_context.gpu(), 0, &value)
  {
    logging::error!("Skipping triangle after upload failure: {}", error);
    return Vec::new();
  }

  // All state setting must be inside the render pass.
  let mut commands = vec![RenderCommand::BeginRenderPass {
    render_pass,
    viewport,
  }];

  commands.push(RenderCommand::SetPipeline {
    pipeline: render_pipeline,
  });

  commands.push(RenderCommand::SetBindGroup {
    set: 0,
    group: bind_group,
    dynamic_offsets: Vec::new(),
  });

  commands.push(RenderCommand::BindVertexBuffer {
    pipeline: render_pipeline,
    buffer: 0,
  });

  commands.push(RenderCommand::Draw {
    vertices: 0..self.mesh.as_ref().unwrap().vertices().len() as u32,
    instances: 0..1,
  });
  commands.push(RenderCommand::EndRenderPass);

  return commands;
}
```

The pass establishes its viewport and scissor, and the following commands
bind the object uniform at set 0 and the vertex buffer. The draw then
uses the updated model-to-clip matrix while the mesh retains its vertex
colors.

### Step 10 — Handle Window Resize <a name="step-10"></a>

Perspective depends on the ratio between the width and height of the
physical target. When the user changes the window shape, the next frame
needs the current ratio to project the triangle correctly.

Subscribe to resize events and keep their physical dimensions, including
zero while the target is unavailable.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW;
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
```

The next call to `triangle_frame` computes a projection for those dimensions.
The object keeps the same world pivot and animation state through a resize.

## Validation <a name="validation"></a>

Compare the uniform-buffer demo with the immediates example using the
shared transformation helper. Matching rotation and framing demonstrate
that both paths deliver the same model-to-clip matrix to the vertex shader.

- Build: `cargo build -p lambda-demos-render --bin uniform_buffer_triangle`
- Run: `cargo run -p lambda-demos-render --bin uniform_buffer_triangle`
- Compare with `cargo run -p lambda-demos-render --bin immediates`. Both
  triangles rotate about their centers using identical perspective settings.
- Resize into landscape and portrait, then minimize and restore. Verify the
  pivot stays fixed and the rotation resumes when the surface is available.

## Notes <a name="notes"></a>

- Layout matching: The Rust `GlobalsUniform` MUST match the shader block layout. Keep `#[repr(C)]` and follow alignment rules.
- Matrix order: The shader expects column-major matrices. `triangle_frame` transposes the
  row-indexed matrix once, so its return value MUST be uploaded directly.
- Binding indices: The Rust bind group layout and `.with_uniform(0, ...)`, plus the shader `set = 0, binding = 0`, MUST be consistent.
- Update strategy: `CPU_VISIBLE` buffers SHOULD be used for per‑frame updates; device‑local memory MAY be preferred for static data.
- Pipeline layout: All bind group layouts used by the pipeline MUST be included via `.with_layouts(...)`.

## Conclusion <a name="conclusion"></a>

The spinning triangle now obtains its model-to-clip transform from a
reusable uniform buffer. Each frame updates the buffer with the latest
rotation and perspective, while the mesh, pipeline, and bind group remain
available. The same technique can send larger or additional shader data as
a scene grows.

## Exercises <a name="exercises"></a>

- Exercise 1: Time‑based fragment color
  - Implement a second UBO at set 0, binding 1 with a `float time_seconds`.
  - Modify the fragment shader to modulate color with a sine of time.
  - Hint: add `.with_uniform(1, BindingVisibility::Fragment)` and a second binding.

- Exercise 2: Camera orbit control
  - Implement an orbiting camera around the origin and update the uniform each frame.
  - Add input to adjust orbit speed.

- Exercise 3: Two objects with dynamic offsets
  - Pack two `GlobalsUniform` matrices into one UBO and issue two draws with
  different dynamic offsets.
  - Use `dynamic_offsets` in `RenderCommand::SetBindGroup`.

- Exercise 4: Basic Lambert lighting
  - Extend shaders to compute diffuse lighting.
  - Provide a lighting UBO at binding 2 with light position and color.

- Exercise 5: Immediates comparison
  - Port to immediates (see `demos/render/src/bin/immediates.rs`)
  and compare trade‑offs.

- Exercise 6: Per‑material uniforms
  - Split per‑frame and per‑material data; use a shared frame UBO and a
  per‑material UBO (e.g., tint color).

- Exercise 7: Shader hot‑reload (stretch)
  - Rebuild shaders on file changes and re‑create the pipeline while preserving
  UBOs and bind groups.

## Changelog <a name="changelog"></a>

- 0.6.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.6.0 (2026-12-22): Use the perspective adapter and shared triangle frame for initial and animated uniform uploads.
- 0.5.4 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.5.3 (2026-01-24): Move `PlainOldData` to `lambda::pod::PlainOldData`.
- 0.5.2 (2026-01-24): Add `PlainOldData` requirements for uniform buffer data.
- 0.5.1 (2026-01-16): Replace `on_event` resize handling with `event_mask()` and `on_window_event`.
- 0.5.0 (2025-12-15): Update builder API calls to use `render_context.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 0.4.1 (2025‑11‑10): Add Conclusion section summarizing accomplishments; update
metadata and commit.
- 0.4.0 (2025‑10‑30): Added table of contents with links; converted sections to anchored headings; added ASCII data flow diagram; metadata updated.
- 0.2.0 (2025‑10‑17): Added goals and book‑style step explanations; expanded
rationale before code blocks; refined validation and notes.
- 0.1.0 (2025‑10‑17): Initial draft aligned with `demos/render/src/bin/uniform_buffer_triangle.rs`.
