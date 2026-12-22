---
title: "Instanced Rendering: Grid of Colored Quads"
document_id: "instanced-quads-tutorial-2025-11-25"
status: "draft"
created: "2025-11-25T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.3.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "instancing", "vertex-buffers", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

Rendering a grid of 100 quads with individual draw commands would repeat
the same corner geometry and require one command per quad. Each copy differs
only in its world offset and color.

Instancing allows the GPU to draw the shared mesh repeatedly using one
instance record per copy. Build a 10 × 10 grid with a vertex buffer for the
quad, an index buffer for its two triangles, an instance buffer for the
offsets and colors, and one camera for the entire grid.

Reference implementation: `demos/render/src/bin/instanced_quads.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Shaders and Attribute Layout](#step-1)
  - [Step 2 — Vertex and Instance Types and Component State](#step-2)
  - [Step 3 — Render Pass, Geometry, Instances, and Buffers](#step-3)
  - [Step 4 — Resize Handling and Updates](#step-4)
  - [Step 5 — Render Commands and Runtime Entry Point](#step-5)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Build an instanced rendering example that draws a grid of quads using shared geometry and per-instance data.
- Understand how per-vertex and per-instance attributes are described on `RenderPipelineBuilder`.
- Learn how `RenderCommand::DrawIndexed` uses an instance range to control how many instances are rendered.
- Reinforce correct usage flags and buffer types for vertex and index data.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds successfully: `cargo build --workspace`.
- Familiarity with the `lambda-rs` runtime and component model, for example from the indexed draws and uniform buffer tutorials.
- Ability to run examples:
  - `cargo run -p lambda-demos-minimal --bin minimal`
  - `cargo run -p lambda-demos-render --bin instanced_quads`
- Complete [Basic Triangle](../basics/basic-triangle.md) for the camera
  binding and physical viewport setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- Per-vertex and per-instance vertex attribute layouts on the pipeline MUST match shader `location` qualifiers and data formats.
- The instance buffer MUST be bound to the same slot that `with_instance_buffer` configures on the pipeline before issuing draw commands that rely on per-instance data.
- Draw calls that use instancing MUST provide an `instances` range where `start` is less than or equal to `end`. Rationale: `RenderContext` validation rejects inverted ranges.
- The instance buffer MAY be updated over time to animate positions or colors; this tutorial uses a static grid for clarity.
- The camera uniform at set 0, binding 0 MUST match the pipeline layout
  and be bound before the indexed draw.

## Data Flow <a name="data-flow"></a>

A single quad describes the corner positions and two triangles shared by
all 100 copies. The instance buffer supplies the different world offsets
and colors. Adding the offset to the local vertex places each quad in the
grid before the camera projects it into the physical viewport.

```
CPU geometry and attribute data → vertex and index buffers
SceneCamera::prepare → BeginRenderPass → SetPipeline → SetBindGroup (0)
  → BindVertexBuffer (0, 1) → BindIndexBuffer → DrawIndexed → EndRenderPass
```

The vertex and index buffers are reused as the GPU advances through the
instance records, so the whole grid requires a single indexed draw.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Shaders and Attribute Layout <a name="step-1"></a>

All quads need the same corner positions, but each instance must supply
its own location and color. The shader must distinguish the data that
changes per vertex from the data that changes per instance.

Define the interface in `instanced_quads.rs`. Add the instance's offset to
the local corner, project the result through the shared camera at set 0,
binding 0, and pass the instance color to the fragment shader.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 instance_offset;
layout (location = 2) in vec3 instance_color;

layout (location = 0) out vec3 frag_color;

void main() {
  vec3 position = vertex_position + instance_offset;
  gl_Position = camera.view_projection * vec4(position, 1.0);
  frag_color = instance_color;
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

Location 0 receives a corner position. Locations 1 and 2 receive the
offset and color for the current instance. These locations guide the vertex
and instance buffer layouts in the pipeline.

### Step 2 — Vertex and Instance Types and Component State <a name="step-2"></a>

The GPU needs to interpret two kinds of records from Rust: positions for
the shared quad and the offset and color for every copy. Define types with
matching shader attributes and implement `PlainOldData` to support typed
uploads through `BufferBuilder`.

Store the camera, render resource IDs, and instance count alongside the
compiled shaders for reuse between frames.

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
    ApplicationRuntime,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct QuadVertex {
  position: [f32; 3],
}

unsafe impl lambda::pod::PlainOldData for QuadVertex {}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct InstanceData {
  offset: [f32; 3],
  color: [f32; 3],
}

unsafe impl lambda::pod::PlainOldData for InstanceData {}

// --------------------------------- COMPONENT ---------------------------------

/// Component that renders a grid of instanced quads.

pub struct InstancedQuadsExample {
  vertex_shader: Shader,
  fragment_shader: Shader,
  render_pass_id: Option<ResourceId>,
  render_pipeline_id: Option<ResourceId>,
  index_buffer_id: Option<ResourceId>,
  index_count: u32,
  instance_count: u32,
  /// Fitted view and its shared uniform, initialized on attachment.
  camera: Option<SceneCamera>,
  /// Current physical target width. Zero suspends the pass.
  width: u32,
  /// Current physical target height. Zero suspends the pass.
  height: u32,
}

impl Default for InstancedQuadsExample {
  fn default() -> Self {
    let vertex_virtual_shader = VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "instanced_quads".to_string(),
    };

    let fragment_virtual_shader = VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "instanced_quads".to_string(),
    };

    let mut shader_builder = ShaderBuilder::new();
    let vertex_shader = shader_builder.build(vertex_virtual_shader);
    let fragment_shader = shader_builder.build(fragment_virtual_shader);

    return Self {
      vertex_shader,
      fragment_shader,
      render_pass_id: None,
      render_pipeline_id: None,
      index_buffer_id: None,
      index_count: 0,
      instance_count: 0,
      camera: None,
      width: 0,
      height: 0,
    };
  }
}
```

The camera begins as `None` and the dimensions as zero because attachment
is responsible for initializing them from the actual render target. The
component can then use the retained resources for every frame of the grid.

### Step 3 — Render Pass, Geometry, Instances, and Buffers <a name="step-3"></a>

To place 100 quads, the application needs 100 offsets and colors, but all
100 can share four corners and six indices. Create the quad geometry once
and generate the 10 × 10 grid of instance records.

In `on_attach`, read the physical surface dimensions, create the camera,
and configure the pipeline with a per-vertex layout and a per-instance
layout. This tells the GPU when to advance each stream.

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

  // Quad geometry in local space centered at the origin.
  let quad_vertices: Vec<QuadVertex> = vec![
    QuadVertex {
      position: [-0.05, -0.05, 0.0],
    },
    QuadVertex {
      position: [0.05, -0.05, 0.0],
    },
    QuadVertex {
      position: [0.05, 0.05, 0.0],
    },
    QuadVertex {
      position: [-0.05, 0.05, 0.0],
    },
  ];

  // Two triangles forming a quad.
  let indices: Vec<u16> = vec![0, 1, 2, 2, 3, 0];
  let index_count = indices.len() as u32;

  // Build a grid of instance offsets and colors.
  let grid_size: u32 = 10;
  let spacing: f32 = 0.2;
  let start: f32 = -0.9;

  let mut instances: Vec<InstanceData> = Vec::new();
  for y in 0..grid_size {
    for x in 0..grid_size {
      let offset_x = start + (x as f32) * spacing;
      let offset_y = start + (y as f32) * spacing;

      // Simple color gradient across the grid.
      let color_r = (x as f32) / ((grid_size - 1) as f32);
      let color_g = (y as f32) / ((grid_size - 1) as f32);
      let color_b = 0.5;

      instances.push(InstanceData {
        offset: [offset_x, offset_y, 0.0],
        color: [color_r, color_g, color_b],
      });
    }
  }
  let instance_count = instances.len() as u32;

  // Build vertex, instance, and index buffers.
  let vertex_buffer = BufferBuilder::new()
    .with_usage(Usage::VERTEX)
    .with_properties(Properties::DEVICE_LOCAL)
    .with_buffer_type(BufferType::Vertex)
    .with_label("instanced-quads-vertices")
    .build(render_context.gpu(), quad_vertices)
    .map_err(|error| error.to_string())?;

  let instance_buffer = BufferBuilder::new()
    .with_usage(Usage::VERTEX)
    .with_properties(Properties::DEVICE_LOCAL)
    .with_buffer_type(BufferType::Vertex)
    .with_label("instanced-quads-instances")
    .build(render_context.gpu(), instances)
    .map_err(|error| error.to_string())?;

  let index_buffer = BufferBuilder::new()
    .with_usage(Usage::INDEX)
    .with_properties(Properties::DEVICE_LOCAL)
    .with_buffer_type(BufferType::Index)
    .with_label("instanced-quads-indices")
    .build(render_context.gpu(), indices)
    .map_err(|error| error.to_string())?;

  // Vertex attributes for per-vertex positions in slot 0.
  let vertex_attributes = vec![VertexAttribute {
    location: 0,
    offset: 0,
    element: VertexElement {
      format: ColorFormat::Rgb32Sfloat,
      offset: 0,
    },
  }];

  // Instance attributes in slot 1: offset and color.
  let instance_attributes = vec![
    VertexAttribute {
      location: 1,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 0,
      },
    },
    VertexAttribute {
      location: 2,
      offset: 0,
      element: VertexElement {
        format: ColorFormat::Rgb32Sfloat,
        offset: 12,
      },
    },
  ];

  let pipeline = RenderPipelineBuilder::new()
    .with_layouts(&[camera.layout()])
    .with_culling(CullingMode::Back)
    .with_buffer(vertex_buffer, vertex_attributes)
    .with_instance_buffer(instance_buffer, instance_attributes)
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
  self.instance_count = instance_count;

  logging::info!(
    "Instanced quads example attached with {} instances",
    self.instance_count
  );
  self.camera = Some(camera);
  return Ok(ComponentResult::Success);
}
```

The pipeline now describes the shared camera at set 0, the local vertex
stream, and the instance stream. Retain the index buffer and the instance
count so the draw can request all copies of the same quad.

### Step 4 — Resize Handling and Updates <a name="step-4"></a>

A differently shaped window should change the view of the grid while
keeping the individual quads square and evenly spaced. The camera can
provide the new projection without rebuilding the static mesh or its
instance data.

Subscribe to window events and store the physical dimensions from each
resize, including zero. Retain the frame update callback for future changes
to the instance data.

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
  // This example uses static instance data; no per-frame updates required.
  return Ok(ComponentResult::Success);
}
```

During the next frame, the camera prepares the projection for the new
viewport. The offsets still identify the same positions in the world.

### Step 5 — Render Commands and Runtime Entry Point <a name="step-5"></a>

The grid's buffers define the data, but the draw must specify how much
geometry to reuse and how many copies to render. Prepare a camera for the
physical viewport, then bind the pipeline, camera, vertex and instance
streams, and index buffer. Skip the pass if the viewport or camera is
unavailable.

Request the indices of one quad and the full range of the instance records.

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
      instances: 0..self.instance_count,
    },
    RenderCommand::EndRenderPass,
  ];
}
```

The GPU uses the same index range for every instance, advancing through the
offset and color records for each copy. Start the runtime to render the grid
and respond to window events.

```rust
fn main() {
  let runtime: ApplicationRuntime =
    ApplicationRuntimeBuilder::new("Instanced Quads Example")
      .with_window_configured_as(|window_builder| {
        return window_builder
          .with_dimensions(800, 600)
          .with_name("Instanced Quads Example");
      })
      .with_renderer_configured_as(|render_builder| {
        return render_builder.with_render_timeout(1_000_000_000);
      })
      .with_component(|runtime, example: InstancedQuadsExample| {
        return (runtime, example);
      })
      .build();

  start_runtime(runtime);
}
```

The application can now render all 100 quads with a single draw command
per frame through one shared camera.

## Validation <a name="validation"></a>

Inspect the grid to verify that the instance ranges and attribute layouts
produce all 100 copies with their expected offsets and colors. Change the
window shape to check that the shared camera keeps the grid proportional.

- Build: `cargo build -p lambda-demos-render --bin instanced_quads`
- Run: `cargo run -p lambda-demos-render --bin instanced_quads`
- The 100 quads remain square, evenly spaced and consistently colored after wide and tall resizes.
  Minimize and restore to confirm rendering resumes.

## Notes <a name="notes"></a>

- Vertex attribute locations in the shaders MUST match the `VertexAttribute` configuration for both the per-vertex and per-instance buffers.
- The instance buffer MUST be bound on the same slot that `with_instance_buffer` uses; binding a different slot will lead to incorrect or undefined attribute data during rendering.
- Instance ranges for `DrawIndexed` MUST remain within the logical count of instances created for the instance buffer; validation features such as `render-validation-instancing` SHOULD be enabled when developing new instanced render paths.
- Per-instance data MAY be updated each frame to animate offsets or colors; static data is sufficient for verifying buffer layouts and instance ranges.

## Conclusion <a name="conclusion"></a>

The grid shares a quad mesh and supplies only its varying data per
instance. This reduces repeated geometry and draw commands while allowing
each copy to have its own position and color. Resizing remains a camera
operation for the whole grid.

## Exercises <a name="exercises"></a>

- Modify the grid dimensions and spacing to explore different layouts and densities of quads.
- Animate instance offsets over time in `on_update` to create a simple wave pattern across the grid.
- Adjust the camera zoom while keeping the instance offsets unchanged and
  compare the visible world region.
- Extend the shaders to include per-instance scale or rotation and add fields to `InstanceData` to drive those transforms.
- Add a second instanced draw call that uses the same geometry but a different instance buffer to render a second grid with an alternate color pattern.
- Experiment with validation features, such as `render-validation-instancing`, by intentionally omitting the instance buffer binding and observing how configuration errors are reported.

## Changelog <a name="changelog"></a>

- 0.3.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.3.0 (2026-12-22): Use the shared camera layout and fitted physical viewport for indexed scene draws.
- 2026-02-05 (v0.2.4) — Update reference paths for `demos/`.
- 2026-01-24 (v0.2.3) — Move `PlainOldData` to `lambda::pod::PlainOldData`.
- 2026-01-24 (v0.2.2) — Add `PlainOldData` requirements for typed buffer data.
- 2026-01-16 (v0.2.1) — Update resize handling examples to use `event_mask()` and `on_window_event`.
- 2025-12-15 (v0.2.0) — Update builder API calls to use `render_context.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 2025-11-25 (v0.1.1) — Align feature naming with `render-validation-instancing` and update metadata.
- 2025-11-25 (v0.1.0) — Initial instanced quads tutorial describing per-vertex and per-instance buffers and the `instanced_quads` example.
