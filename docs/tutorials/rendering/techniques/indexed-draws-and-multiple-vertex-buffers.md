---
title: "Indexed Draws and Multiple Vertex Buffers"
document_id: "indexed-draws-multiple-vertex-buffers-tutorial-2025-11-22"
status: "draft"
created: "2025-11-22T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.4.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "indexed-draws", "vertex-buffers", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

Two triangles can describe a square by sharing their adjacent corners. If
each triangle carries a duplicate copy of those corners, the mesh consumes
additional vertex data. An index buffer allows both triangles to refer to the
same four vertices.

Build a colored square using separate position and color streams, an index
buffer, and a shared camera. The mesh introduces indexed draws and shows how
a pipeline reads related vertex attributes from different GPU buffers.

Reference implementation: `demos/render/src/bin/indexed_multi_vertex_buffers.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Shaders and Vertex Types](#step-1)
  - [Step 2 — Component State and Shader Construction](#step-2)
  - [Step 3 — Render Pass, Vertex Data, Buffers, and Pipeline](#step-3)
  - [Step 4 — Resize Handling and Updates](#step-4)
  - [Step 5 — Render Commands and Runtime Entry Point](#step-5)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Render indexed geometry using an index buffer and `DrawIndexed` commands.
- Demonstrate multiple vertex buffers bound to a single pipeline (for example, positions in one buffer and colors in another).
- Show how the engine associates vertex buffer slots with shader locations and how those slots are bound via render commands.
- Reinforce correct buffer usage flags and buffer types for vertex and index data.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds successfully: `cargo build --workspace`.
- Familiarity with the basics of the runtime and component model.
- Ability to run examples and tutorials:
  - `cargo run -p lambda-demos-minimal --bin minimal`
  - `cargo run -p lambda-demos-render --bin indexed_multi_vertex_buffers`
- Complete [Basic Triangle](../basics/basic-triangle.md) for the camera
  binding and physical viewport setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- Vertex buffer layouts in the pipeline MUST match shader attribute `location` and format declarations.
- Index data MUST be tightly packed in the chosen index format (`u16` or `u32`) and the `IndexFormat` passed to the command MUST correspond to the element width.
- Vertex buffers used for geometry MUST be created with `Usage::VERTEX` and an appropriate `BufferType` value; index buffers MUST use `Usage::INDEX` and `BufferType::Index`.
- Draw commands that rely on indexed geometry MUST bind a pipeline, vertex buffers, and an index buffer inside an active render pass before issuing `DrawIndexed`.
- The camera uniform at set 0, binding 0 MUST match the pipeline layout
  and be bound before the indexed draw.

## Data Flow <a name="data-flow"></a>

A vertex index identifies both a position and its corresponding color.
Separate vertex buffers provide those attributes, and six indices describe
the two triangles using four shared corners. The camera then maps the world
positions to the physical viewport.

```
CPU geometry and attribute data → vertex and index buffers
SceneCamera::prepare → BeginRenderPass → SetPipeline → SetBindGroup (0)
  → BindVertexBuffer (0, 1) → BindIndexBuffer → DrawIndexed → EndRenderPass
```

The pipeline associates the two vertex streams with their shader locations,
while one camera binding gives both triangles a consistent view.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Shaders and Vertex Types <a name="step-1"></a>

Each corner needs a geometric position and a color. Keeping these
attributes in separate streams allows either stream to be updated or shared
independently while the indices still identify matching vertices.

Define the shader interface in `indexed_multi_vertex_buffers.rs`. Project
the world position using the camera at set 0, binding 0, and pass the color
to the fragment shader for interpolation.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 vertex_color;

layout (location = 0) out vec3 frag_color;

void main() {
  gl_Position = camera.view_projection * vec4(vertex_position, 1.0);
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

// ------------------------------- VERTEX TYPES --------------------------------
```

The shader expects two three-component attributes at distinct locations.
Mirror those fields in Rust types so the buffer layout matches each shader
input.

```rust
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct PositionVertex {
  position: [f32; 3],
}

unsafe impl lambda::pod::PlainOldData for PositionVertex {}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ColorVertex {
  color: [f32; 3],
}

unsafe impl lambda::pod::PlainOldData for ColorVertex {}

// --------------------------------- COMPONENT ---------------------------------
```

Each record now represents one attribute. The pipeline can associate
position and color records with separate buffer slots while the index of a
vertex selects both.

### Step 2 — Component State and Shader Construction <a name="step-2"></a>

Creating vertex and index buffers every frame would repeat the same uploads
for a static square. Store the compiled shaders, registered resource IDs,
index count, and camera in the component so they can be reused by the draw.

Import `SceneCamera` from the demo crate and prepare the component state.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  logging,
  render::{
    buffer::{
      BufferBuilder,
      BufferType,
      Properties,
      Usage,
    },
    command::{
      IndexFormat,
      RenderCommand,
    },
    pipeline::{
      CullingMode,
      RenderPipelineBuilder,
    },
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
      VertexElement,
    },
    viewport,
    RenderContext,
    ResourceId,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;

pub struct IndexedMultiBufferExample {
  vertex_shader: Shader,
  fragment_shader: Shader,
  render_pass_id: Option<ResourceId>,
  render_pipeline_id: Option<ResourceId>,
  index_buffer_id: Option<ResourceId>,
  index_count: u32,
  /// Fitted view and its shared uniform, initialized on attachment.
  camera: Option<SceneCamera>,
  /// Current physical target width. Zero suspends the pass.
  width: u32,
  /// Current physical target height. Zero suspends the pass.
  height: u32,
}

impl Default for IndexedMultiBufferExample {
  fn default() -> Self {
    let vertex_virtual_shader = VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "indexed_multi_vertex_buffers".to_string(),
    };

    let fragment_virtual_shader = VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "indexed_multi_vertex_buffers".to_string(),
    };

    let mut builder = ShaderBuilder::new();
    let vertex_shader = builder.build(vertex_virtual_shader);
    let fragment_shader = builder.build(fragment_virtual_shader);

    return Self {
      vertex_shader,
      fragment_shader,
      render_pass_id: None,
      render_pipeline_id: None,
      index_buffer_id: None,
      index_count: 0,
      camera: None,
      width: 0,
      height: 0,
    };
  }
}
```

The dimensions begin at zero and the camera is initially `None`. Attachment
will obtain the physical surface size and create the camera and mesh
resources when the renderer is available.

### Step 3 — Render Pass, Vertex Data, Buffers, and Pipeline <a name="step-3"></a>

The square has four corners, but the two triangles require six vertex
references. Use an index buffer to describe those references and provide
matching position and color records in separate vertex buffers.

During `on_attach`, obtain the physical surface dimensions and create the
camera before building the pipeline. Configure the vertex attributes and
camera layout so the GPU can read each stream and project the vertices
through a single view.

```rust
fn on_attach(
  &mut self,
  render_context: &mut RenderContext,
) -> Result<ComponentResult, String> {
  (self.width, self.height) = render_context.surface_size();
  let camera = SceneCamera::new(render_context)?;

  let render_pass = RenderPassBuilder::new().build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
  );

  // Quad composed from two triangles in world space.
  let positions: Vec<PositionVertex> = vec![
    PositionVertex {
      position: [-0.5, -0.5, 0.0],
    },
    PositionVertex {
      position: [0.5, -0.5, 0.0],
    },
    PositionVertex {
      position: [0.5, 0.5, 0.0],
    },
    PositionVertex {
      position: [-0.5, 0.5, 0.0],
    },
  ];

  let colors: Vec<ColorVertex> = vec![
    ColorVertex {
      color: [1.0, 0.0, 0.0],
    },
    ColorVertex {
      color: [0.0, 1.0, 0.0],
    },
    ColorVertex {
      color: [0.0, 0.0, 1.0],
    },
    ColorVertex {
      color: [1.0, 1.0, 1.0],
    },
  ];

  let indices: Vec<u16> = vec![0, 1, 2, 2, 3, 0];
  let index_count = indices.len() as u32;

  // Build vertex buffers for positions and colors in separate slots.
  let position_buffer = BufferBuilder::new()
    .with_usage(Usage::VERTEX)
    .with_properties(Properties::DEVICE_LOCAL)
    .with_buffer_type(BufferType::Vertex)
    .with_label("indexed-positions")
    .build(render_context.gpu(), positions)
    .map_err(|e| e.to_string())?;

  let color_buffer = BufferBuilder::new()
    .with_usage(Usage::VERTEX)
    .with_properties(Properties::DEVICE_LOCAL)
    .with_buffer_type(BufferType::Vertex)
    .with_label("indexed-colors")
    .build(render_context.gpu(), colors)
    .map_err(|e| e.to_string())?;

  // Build a 16-bit index buffer.
  let index_buffer = BufferBuilder::new()
    .with_usage(Usage::INDEX)
    .with_properties(Properties::DEVICE_LOCAL)
    .with_buffer_type(BufferType::Index)
    .with_label("indexed-indices")
    .build(render_context.gpu(), indices)
    .map_err(|e| e.to_string())?;

  let pipeline = RenderPipelineBuilder::new()
    .with_layouts(&[camera.layout()])
    .with_culling(CullingMode::Back)
    .with_buffer(
      position_buffer,
      vec![VertexAttribute {
        location: 0,
        offset: 0,
        element: VertexElement {
          format: ColorFormat::Rgb32Sfloat,
          offset: 0,
        },
      }],
    )
    .with_buffer(
      color_buffer,
      vec![VertexAttribute {
        location: 1,
        offset: 0,
        element: VertexElement {
          format: ColorFormat::Rgb32Sfloat,
          offset: 0,
        },
      }],
    )
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      &render_pass,
      &self.vertex_shader,
      Some(&self.fragment_shader),
    );

  self.render_pass_id = Some(render_context.attach_render_pass(render_pass));
  self.render_pipeline_id = Some(render_context.attach_pipeline(pipeline));
  self.index_buffer_id = Some(render_context.attach_buffer(index_buffer));
  self.index_count = index_count;

  logging::info!("Indexed multi-vertex-buffer example attached");
  self.camera = Some(camera);
  return Ok(ComponentResult::Success);
}
```

The pipeline expects the camera in set 0 and the two vertex streams in
their configured slots. Retain the index buffer ID separately so
`DrawIndexed` can select vertices from those streams during a frame.

### Step 4 — Resize Handling and Updates <a name="step-4"></a>

Resizing changes the dimensions of the surface, which changes the camera's
projection. The positions, colors, and indices of the square describe a
world-space mesh that can be reused.

Subscribe to window events and store their physical dimensions, including
zero when drawing is suspended. Retain the frame update callback.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW;
}

fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
  if let WindowEvent::Resize { width, height } = event {
    self.width = *width;
    self.height = *height;
    logging::info!("Window resized to {}x{}", width, height);
  }
  return Ok(());
}

fn on_update(
  &mut self,
  _last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  return Ok(ComponentResult::Success);
}
```

When the dimensions change, the next render callback prepares a new camera
view. The existing vertex and index buffers still describe the same square.

### Step 5 — Render Commands and Runtime Entry Point <a name="step-5"></a>

An indexed draw depends on more state than the implicit-vertex triangle:
the GPU needs to identify both vertex streams and the sequence of indices.
It also needs a projection for the current surface.

Prepare the camera for the physical viewport, skipping the pass if
preparation fails. After selecting the pipeline, bind the camera, the two
vertex buffers, and the index buffer before issuing `DrawIndexed`.

```rust
fn on_render(
  &mut self,
  render_context: &mut RenderContext,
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

  let render_pass_id = self
    .render_pass_id
    .expect("Render pass must be attached before rendering");
  let pipeline_id = self
    .render_pipeline_id
    .expect("Pipeline must be attached before rendering");
  let index_buffer_id = self
    .index_buffer_id
    .expect("Index buffer must be attached before rendering");

  return vec![
    RenderCommand::BeginRenderPass {
      render_pass: render_pass_id,
      viewport,
    },
    RenderCommand::SetPipeline {
      pipeline: pipeline_id,
    },
    bind_camera,
    RenderCommand::BindVertexBuffer {
      pipeline: pipeline_id,
      buffer: 0,
    },
    RenderCommand::BindVertexBuffer {
      pipeline: pipeline_id,
      buffer: 1,
    },
    RenderCommand::BindIndexBuffer {
      buffer: index_buffer_id,
      format: IndexFormat::Uint16,
    },
    RenderCommand::DrawIndexed {
      indices: 0..self.index_count,
      base_vertex: 0,
      instances: 0..1,
    },
    RenderCommand::EndRenderPass,
  ];
}
```

The index range requests the six corner references that form the two
triangles. The instance range requests one copy of that mesh. Start the
application so the runtime can drive the component's lifecycle and execute
the commands.

```rust
fn main() {
  let runtime =
    ApplicationRuntimeBuilder::new("Indexed Multi-Vertex-Buffer Example")
      .with_window_configured_as(move |window_builder| {
        return window_builder
          .with_dimensions(800, 600)
          .with_name("Indexed Multi-Vertex-Buffer Example");
      })
      .with_renderer_configured_as(|renderer_builder| {
        return renderer_builder.with_render_timeout(1_000_000_000);
      })
      .with_component(move |runtime, example: IndexedMultiBufferExample| {
        return (runtime, example);
      })
      .build();

  start_runtime(runtime);
}
```

The runtime now supplies attachment, window events, updates, and draws for
the colored square.

## Validation <a name="validation"></a>

Confirm that the two indexed triangles form one square and their vertex
colors appear correctly across the shared corners. Resizing verifies that
the camera projects the same geometry and attributes into different
physical viewports.

- Build: `cargo build -p lambda-demos-render --bin indexed_multi_vertex_buffers`
- Run: `cargo run -p lambda-demos-render --bin indexed_multi_vertex_buffers`
- The colored square retains its proportions and indexing after wide and tall resizes.
  Minimize and restore to confirm rendering resumes.

## Notes <a name="notes"></a>

- Vertex buffer slot indices MUST remain consistent between pipeline construction and binding commands.
- Index ranges for `DrawIndexed` MUST remain within the logical count of indices provided when the index buffer is created.
- Validation features such as `render-validation-encoder` SHOULD be enabled when developing new render paths to catch ordering and binding issues early.

## Conclusion <a name="conclusion"></a>

An indexed mesh can reuse shared corners while its attributes come from
independent buffers. The pipeline resolves those streams and the shared
camera projects every vertex consistently. The same arrangement provides
the basis for instancing the mesh many times.

## Exercises <a name="exercises"></a>

- Extend the example to render multiple meshes that share the same index buffer but use different color data.
- Add a per-instance transform buffer and demonstrate instanced drawing by varying transforms while reusing positions and indices.
- Introduce a wireframe mode that uses the same vertex and index buffers but modifies pipeline state to emphasize edge connectivity.
- Experiment with `u16` versus `u32` indices and measure the effect on buffer size and performance for larger meshes.
- Add a debug mode that binds an incorrect index format intentionally and observe how validation features report the error.

## Changelog <a name="changelog"></a>

- 0.4.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.4.0 (2026-12-22): Use the shared camera layout and fitted physical viewport for indexed scene draws.
- 2026-02-05 (v0.3.4) — Update demo commands and reference paths for `demos/`.
- 2026-01-24 (v0.3.3) — Move `PlainOldData` to `lambda::pod::PlainOldData`.
- 2026-01-24 (v0.3.2) — Add `PlainOldData` requirements for typed buffer data.
- 2026-01-16 (v0.3.1) — Update resize handling examples to use `event_mask()` and `on_window_event`.
- 2025-12-15 (v0.3.0) — Update builder API calls to use `render_context.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 2025-11-23 (v0.2.0) — Filled in the implementation steps for the indexed draws and multiple vertex buffers tutorial and aligned the narrative with the `indexed_multi_vertex_buffers` example.
- 2025-11-22 (v0.1.0) — Initial skeleton for the indexed draws and multiple vertex buffers tutorial; content placeholders added for future implementation.
