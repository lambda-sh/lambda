---
title: "Indexed Draws and Multiple Vertex Buffers"
document_id: "indexed-draws-multiple-vertex-buffers-tutorial-2025-11-22"
status: "draft"
created: "2025-11-22T00:00:00Z"
last_updated: "2026-12-22T04:24:51Z"
version: "0.4.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "c4985cb0dcc0956078463b22a65db87aaecbe347"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "indexed-draws", "vertex-buffers", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

This tutorial constructs a small scene rendered with indexed geometry and multiple vertex buffers. The example separates per-vertex positions from per-vertex colors and draws the result using the engine’s high-level buffer and command builders.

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

The two vertex streams provide world positions and colors. Indices reuse the four vertices to form two triangles.

The shared orthographic camera fits the scene to the physical target. One
camera bind group projects all vertices through the same view.

```
CPU geometry and attribute data → vertex and index buffers
SceneCamera::prepare → BeginRenderPass → SetPipeline → SetBindGroup (0)
  → BindVertexBuffer (0, 1) → BindIndexBuffer → DrawIndexed → EndRenderPass
```

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Shaders and Vertex Types <a name="step-1"></a>

Define the position and color vertex attributes in `indexed_multi_vertex_buffers.rs`.
The vertex shader projects each world position using the camera at set 0,
binding 0. The fragment shader receives the interpolated color.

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

Mirror the shader’s position and color attributes in distinct Rust types.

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

Each buffer holds a single three-component attribute, allowing positions and
colors to be reused or changed independently.

### Step 2 — Component State and Shader Construction <a name="step-2"></a>

Store the compiled shaders, registered render resources, index count and
shared camera in the component. Import `SceneCamera` from the demo crate.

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

The dimensions begin at zero and the camera is `None`. Attachment discovers
the actual physical target size before creating the render resources.

### Step 3 — Render Pass, Vertex Data, Buffers, and Pipeline <a name="step-3"></a>

Implement `on_attach` to initialize physical dimensions and create the camera
before pipeline construction. The two vertex streams provide world positions and colors. Indices reuse the four vertices to form two triangles.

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

The pipeline includes the camera layout at set 0 and vertex buffer layouts.
The index buffer is attached separately. Keep the camera and resource identifiers
for use during drawing.

### Step 4 — Resize Handling and Updates <a name="step-4"></a>

Subscribe to window events, write the physical dimensions received from a
resize (including zero), and retain the callback for frame updates.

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

When the target changes, the next frame prepares the corresponding camera.
The mesh data is independent of the window size.

### Step 5 — Render Commands and Runtime Entry Point <a name="step-5"></a>

Prepare a camera for the physical viewport and bind it once before binding
the two vertex streams and index buffer. If the viewport is empty or camera
preparation fails, skip the pass.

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

The selected pipeline and camera are shared by the indexed draw. The index
range selects the mesh; the instance range determines how many copies to
render. Start the reference application with its runtime entry point.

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

The runtime drives component attachment, window events, updates and draws.

## Validation <a name="validation"></a>

- Build: `cargo build -p lambda-demos-render --bin indexed_multi_vertex_buffers`
- Run: `cargo run -p lambda-demos-render --bin indexed_multi_vertex_buffers`
- The colored square retains its proportions and indexing after wide and tall resizes.
  Minimize and restore to confirm rendering resumes.

## Notes <a name="notes"></a>

- Vertex buffer slot indices MUST remain consistent between pipeline construction and binding commands.
- Index ranges for `DrawIndexed` MUST remain within the logical count of indices provided when the index buffer is created.
- Validation features such as `render-validation-encoder` SHOULD be enabled when developing new render paths to catch ordering and binding issues early.

## Conclusion <a name="conclusion"></a>

This tutorial demonstrates how indexed draws and multiple vertex buffers combine to render geometry efficiently while keeping the engine’s high-level abstractions simple. The example in `demos/render/src/bin/indexed_multi_vertex_buffers.rs` provides a concrete reference for applications that require indexed meshes or split vertex streams.

## Exercises <a name="exercises"></a>

- Extend the example to render multiple meshes that share the same index buffer but use different color data.
- Add a per-instance transform buffer and demonstrate instanced drawing by varying transforms while reusing positions and indices.
- Introduce a wireframe mode that uses the same vertex and index buffers but modifies pipeline state to emphasize edge connectivity.
- Experiment with `u16` versus `u32` indices and measure the effect on buffer size and performance for larger meshes.
- Add a debug mode that binds an incorrect index format intentionally and observe how validation features report the error.

## Changelog <a name="changelog"></a>

- 0.4.0 (2026-12-22): Use the shared camera layout and fitted physical viewport for indexed scene draws.
- 2026-02-05 (v0.3.4) — Update demo commands and reference paths for `demos/`.
- 2026-01-24 (v0.3.3) — Move `PlainOldData` to `lambda::pod::PlainOldData`.
- 2026-01-24 (v0.3.2) — Add `PlainOldData` requirements for typed buffer data.
- 2026-01-16 (v0.3.1) — Update resize handling examples to use `event_mask()` and `on_window_event`.
- 2025-12-15 (v0.3.0) — Update builder API calls to use `render_context.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 2025-11-23 (v0.2.0) — Filled in the implementation steps for the indexed draws and multiple vertex buffers tutorial and aligned the narrative with the `indexed_multi_vertex_buffers` example.
- 2025-11-22 (v0.1.0) — Initial skeleton for the indexed draws and multiple vertex buffers tutorial; content placeholders added for future implementation.
