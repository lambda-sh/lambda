---
title: "Textured Cube: 3D Immediates + 2D Sampling"
document_id: "textured-cube-tutorial-2025-11-10"
status: "draft"
created: "2025-11-10T00:00:00Z"
last_updated: "2026-12-22T04:14:17Z"
version: "0.4.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "c56419b606e7e831b21d880786d31dff642b414c"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "3d", "immediates", "textures", "samplers", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

This tutorial builds a spinning 3D cube that uses immediates to provide model‑view‑projection (MVP) and model matrices to the vertex shader, and samples a 2D checkerboard texture in the fragment shader. Depth testing and back‑face culling are enabled so hidden faces do not render.

Reference implementation: `demos/render/src/bin/textured_cube.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Runtime and Component Skeleton](#step-1)
  - [Step 2 — Shaders with Immediates](#step-2)
  - [Step 3 — Cube Mesh and Vertex Layout](#step-3)
  - [Step 4 — Build a 2D Checkerboard Texture](#step-4)
  - [Step 5 — Create a Sampler](#step-5)
  - [Step 6 — Bind Group Layout and Bind Group](#step-6)
  - [Step 7 — Render Pipeline with Depth and Culling](#step-7)
  - [Step 8 — Per‑Frame Camera and Transforms](#step-8)
  - [Step 9 — Record Draw Commands with Immediates](#step-9)
  - [Step 10 — Handle Window Resize](#step-10)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Putting It Together](#putting-it-together)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Render a rotating cube with correct occlusion using depth testing and back‑face culling.
- Pass model‑view‑projection (MVP) and model matrices via immediates to the vertex stage.
- Sample a 2D texture in the fragment stage using a separate sampler, and apply simple Lambert lighting to emphasize shape.

## Prerequisites <a name="prerequisites"></a>

- Workspace builds: `cargo build --workspace`.
- Run the minimal demo: `cargo run -p lambda-demos-minimal --bin minimal`.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- Immediate data size MUST match the shader declaration. This example sends 128 bytes (two `mat4`).
- The immediate data byte order MUST match the shader's expected matrix layout. This example transposes matrices before upload to match column‑major multiplication in GLSL.
- Face winding MUST be counter‑clockwise (CCW) for back‑face culling to work with `CullingMode::Back`.
- The model matrix MUST NOT include non‑uniform scale if normals are transformed with `mat3(model)`. Rationale: non‑uniform scale skews normals; either avoid it or compute a proper normal matrix.
- Binding indices MUST match between Rust and shaders: set 0, binding 1 is the 2D texture; set 0, binding 2 is the sampler.
- Acronyms: central processing unit (CPU), graphics processing unit (GPU), model‑view‑projection (MVP).

## Data Flow <a name="data-flow"></a>

```
CPU (mesh + pixels, elapsed time)
   │ build cube, checkerboard
   ▼
TextureBuilder (2D sRGB) + SamplerBuilder (linear clamp)
   │
   ▼
BindGroup(set0): binding1=texture2D, binding2=sampler
   │                                 ▲
   ▼                                 │
Render Pipeline (vertex: immediates, fragment: sampling)
   │  MVP + model (immediates)       │
   ▼                                 │
Render Pass (depth enabled, back‑face culling) → Draw 36 vertices
```

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Runtime and Component Skeleton <a name="step-1"></a>

Create `TexturedCubeExample` with the shader handles, mesh, registered
resources and elapsed time. Import the shared demo `PerspectiveView` adapter
and public `Camera` trait. Physical dimensions start at zero and are supplied
by `RenderContext` during attachment.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  logging,
  math::matrix::Matrix,
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayoutBuilder,
    },
    buffer::BufferBuilder,
    camera::Camera,
    command::RenderCommand,
    mesh::{
      Mesh,
      MeshBuilder,
    },
    pipeline::RenderPipelineBuilder,
    render_pass::RenderPassBuilder,
    scene_math::SimpleCamera,
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    texture::{
      SamplerBuilder,
      TextureBuilder,
      TextureFormat,
    },
    vertex::{
      ColorFormat,
      Vertex,
      VertexAttribute,
      VertexBuilder,
      VertexElement,
    },
    ResourceId,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntime,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::perspective::PerspectiveView;

pub struct TexturedCubeExample {
  shader_vs: Shader,
  shader_fs: Shader,
  mesh: Option<Mesh>,
  render_pipeline: Option<ResourceId>,
  render_pass: Option<ResourceId>,
  bind_group: Option<ResourceId>,
  width: u32,
  height: u32,
  elapsed: f32,
}

impl Default for TexturedCubeExample {
  fn default() -> Self {
    let mut shader_builder = ShaderBuilder::new();
    let shader_vs = shader_builder.build(VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "textured-cube".to_string(),
    });
    let shader_fs = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "textured-cube".to_string(),
    });

    return Self {
      shader_vs,
      shader_fs,
      mesh: None,
      render_pipeline: None,
      render_pass: None,
      bind_group: None,
      width: 0,
      height: 0,
      elapsed: 0.0,
    };
  }
}
```

The default constructor creates the shader objects described in Step 2.
Register the component with the runtime.

```rust
fn main() {
  let runtime: ApplicationRuntime =
    ApplicationRuntimeBuilder::new("Textured Cube Example")
      .with_window_configured_as(|builder| {
        builder.with_dimensions(800, 600).with_name("Textured Cube")
      })
      .with_component(|runtime, example: TexturedCubeExample| {
        (runtime, example)
      })
      .build();

  start_runtime(runtime);
}
```

The runtime dispatches lifecycle and resize callbacks and records commands
from the component each frame.

### Step 2 — Shaders with Immediates <a name="step-2"></a>

Define the GLSL shaders in `textured_cube.rs`. The vertex stage consumes
two immediate matrices: the model-to-clip transform and the model matrix.
The fragment shader projects texture coordinates from the model-space normal
and position and samples the texture at set 0.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 vertex_normal;
layout (location = 2) in vec3 vertex_color; // unused

layout (location = 0) out vec3 v_model_pos;
layout (location = 1) out vec3 v_model_normal;
layout (location = 2) out vec3 v_world_normal;

layout ( push_constant ) uniform Push {
  mat4 mvp;
  mat4 model;
} pc;

void main() {
  gl_Position = pc.mvp * vec4(vertex_position, 1.0);
  v_model_pos = vertex_position;
  v_model_normal = vertex_normal;
  // Rotate normals into world space using the model matrix (no scale/shear).
  v_world_normal = mat3(pc.model) * vertex_normal;
}

"#;

const FRAGMENT_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 v_model_pos;
layout (location = 1) in vec3 v_model_normal;
layout (location = 2) in vec3 v_world_normal;

layout (location = 0) out vec4 fragment_color;

layout (set = 0, binding = 1) uniform texture2D tex;
layout (set = 0, binding = 2) uniform sampler samp;

// Project model-space position to 2D UVs based on the dominant normal axis.
vec2 project_uv(vec3 p, vec3 n) {
  vec3 a = abs(n);
  if (a.x > a.y && a.x > a.z) {
    // +/-X faces: map Z,Y
    return p.zy * 0.5 + 0.5;
  } else if (a.y > a.z) {
    // +/-Y faces: map X,Z
    return p.xz * 0.5 + 0.5;
  } else {
    // +/-Z faces: map X,Y
    return p.xy * 0.5 + 0.5;
  }
}

void main() {
  // Sample color from 2D checkerboard using projected UVs in [0,1]
  vec3 N_model = normalize(v_model_normal);
  vec2 uv = clamp(project_uv(v_model_pos, N_model), 0.0, 1.0);
  vec3 base = texture(sampler2D(tex, samp), uv).rgb;

  // Simple lambert lighting to emphasize shape
  vec3 N = normalize(v_world_normal);
  vec3 L = normalize(vec3(0.4, 0.7, 1.0));
  float diff = max(dot(N, L), 0.0);
  vec3 color = base * (0.25 + 0.75 * diff);
  fragment_color = vec4(color, 1.0);
}

"#;
```

Define the matching immediate-data block and conversion helper.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ImmediateData {
  mvp: [[f32; 4]; 4],
  model: [[f32; 4]; 4],
}

pub fn immediate_data_to_bytes(immediate_data: &ImmediateData) -> &[u32] {
  unsafe {
    let size_in_bytes = std::mem::size_of::<ImmediateData>();
    let size_in_u32 = size_in_bytes / std::mem::size_of::<u32>();
    let ptr = immediate_data as *const ImmediateData as *const u32;
    std::slice::from_raw_parts(ptr, size_in_u32)
  }
}
```

The matrices occupy 128 bytes of immediate data. The model transforms normals,
while the combined transform places vertices in clip space.

### Step 3 — Cube Mesh and Vertex Layout <a name="step-3"></a>

In `on_attach`, record the physical dimensions and create a depth-enabled
render pass and the shader objects. Build a unit cube with six faces and
outward normals, using two triangles per face.

```rust
(self.width, self.height) = render_context.surface_size();
logging::info!("Attaching TexturedCubeExample");
// Render pass and shaders
let render_pass = RenderPassBuilder::new()
  .with_label("textured-cube-pass")
  .with_depth()
  .build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
  );

let mut shader_builder = ShaderBuilder::new();
let shader_vs = shader_builder.build(VirtualShader::Source {
  source: VERTEX_SHADER_SOURCE.to_string(),
  kind: ShaderKind::Vertex,
  entry_point: "main".to_string(),
  name: "textured-cube".to_string(),
});
let shader_fs = shader_builder.build(VirtualShader::Source {
  source: FRAGMENT_SHADER_SOURCE.to_string(),
  kind: ShaderKind::Fragment,
  entry_point: "main".to_string(),
  name: "textured-cube".to_string(),
});

// Build a unit cube centered at origin (6 faces × 2 tris × 3 verts)
let mut verts: Vec<Vertex> = Vec::new();
let mut add_face =
  |nx: f32, ny: f32, nz: f32, corners: [(f32, f32, f32); 4]| {
    // corners are 4 corners in CCW order on that face, coords in [-0.5,0.5]
    let n = [nx, ny, nz];
    let v = |p: (f32, f32, f32)| {
      VertexBuilder::new()
        .with_position([p.0, p.1, p.2])
        .with_normal(n)
        .with_color([0.0, 0.0, 0.0])
        .build()
    };
    // Two triangles: (0,1,2) and (0,2,3)
    let p0 = v(corners[0]);
    let p1 = v(corners[1]);
    let p2 = v(corners[2]);
    let p3 = v(corners[3]);
    verts.push(p0);
    verts.push(p1);
    verts.push(p2);
    verts.push(p0);
    verts.push(p2);
    verts.push(p3);
  };
let h = 0.5f32;
// +X (corrected CCW winding)
add_face(
  1.0,
  0.0,
  0.0,
  [(h, -h, -h), (h, h, -h), (h, h, h), (h, -h, h)],
);
// -X (corrected CCW winding)
add_face(
  -1.0,
  0.0,
  0.0,
  [(-h, -h, -h), (-h, -h, h), (-h, h, h), (-h, h, -h)],
);
// +Y (top) — CCW when viewed from +Y
add_face(
  0.0,
  1.0,
  0.0,
  [(-h, h, h), (h, h, h), (h, h, -h), (-h, h, -h)],
);
// -Y (bottom) — CCW when viewed from -Y
add_face(
  0.0,
  -1.0,
  0.0,
  [(-h, -h, -h), (h, -h, -h), (h, -h, h), (-h, -h, h)],
);
// +Z
add_face(
  0.0,
  0.0,
  1.0,
  [(-h, -h, h), (h, -h, h), (h, h, h), (-h, h, h)],
);
// -Z
add_face(
  0.0,
  0.0,
  -1.0,
  [(h, -h, -h), (-h, -h, -h), (-h, h, -h), (h, h, -h)],
);

let mesh = verts
  .into_iter()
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
```

The mesh has 36 vertices. Its location 0 supplies position, location 1 supplies
normal, and location 2 carries an unused color attribute. Retain the local
mesh, render pass and shaders until Step 7.

### Step 4 — Build a 2D Checkerboard Texture <a name="step-4"></a>

Generate a checkerboard and create the texture in `on_attach`.

```rust
// 2D checkerboard texture used on all faces
let tex_w = 64u32;
let tex_h = 64u32;
let mut pixels = vec![0u8; (tex_w * tex_h * 4) as usize];
for y in 0..tex_h {
  for x in 0..tex_w {
    let i = ((y * tex_w + x) * 4) as usize;
    let checker = ((x / 8) % 2) ^ ((y / 8) % 2);
    let c: u8 = if checker == 0 { 40 } else { 220 };
    pixels[i] = c;
    pixels[i + 1] = c;
    pixels[i + 2] = c;
    pixels[i + 3] = 255;
  }
}

let texture2d = TextureBuilder::new_2d(TextureFormat::Rgba8UnormSrgb)
  .with_size(tex_w, tex_h)
  .with_data(&pixels)
  .with_label("checkerboard")
  .build(render_context.gpu())
  .expect("Failed to create 2D texture");
```

The sRGB texture stores the checkerboard pattern used by all cube faces.

### Step 5 — Create a Sampler <a name="step-5"></a>

Create a sampler that uses linear filtering and clamps at texture edges.

```rust
let sampler = SamplerBuilder::new()
  .linear_clamp()
  .build(render_context.gpu());
```

This provides consistent edge behavior and filtering for the projected UVs.

### Step 6 — Bind Group Layout and Bind Group <a name="step-6"></a>

Create the texture and sampler layout and its group. Preserve set 0,
bindings 1 and 2, independently of the camera transformation in immediates.

```rust
let layout = BindGroupLayoutBuilder::new()
  .with_sampled_texture(1)
  .with_sampler(2)
  .build(render_context.gpu());
let bind_group = BindGroupBuilder::new()
  .with_layout(&layout)
  .with_texture(1, &texture2d)
  .with_sampler(2, &sampler)
  .build(render_context.gpu());
```

The texture group matches the fragment shader and is bound before drawing.

### Step 7 — Render Pipeline with Depth and Culling <a name="step-7"></a>

Build the pipeline for the mesh, declare the immediate range and texture
layout, and enable depth and back-face culling. The pass from Step 3 supplies
the depth attachment. Attach the resources to complete `on_attach`.

```rust
let immediate_data_size = std::mem::size_of::<ImmediateData>() as u32;
let pipeline = RenderPipelineBuilder::new()
  .with_culling(lambda::render::pipeline::CullingMode::Back)
  .with_depth()
  .with_immediate_data(immediate_data_size)
  .with_buffer(
    BufferBuilder::build_from_mesh(&mesh, render_context.gpu())
      .expect("Failed to create vertex buffer"),
    mesh.attributes().to_vec(),
  )
  .with_layouts(&[&layout])
  .build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
    &render_pass,
    &shader_vs,
    Some(&shader_fs),
  );

self.render_pass = Some(render_context.attach_render_pass(render_pass));
self.render_pipeline = Some(render_context.attach_pipeline(pipeline));
self.bind_group = Some(render_context.attach_bind_group(bind_group));
self.mesh = Some(mesh);
self.shader_vs = shader_vs;
self.shader_fs = shader_fs;
return Ok(ComponentResult::Success);
```

Both the shader layout and immediate-data size are now declared. The depth
test allows nearer faces to hide farther faces.

### Step 8 — Per‑Frame Camera and Transforms <a name="step-8"></a>

Use `PerspectiveView` from `demos/render/src/perspective.rs` to adapt a
`SimpleCamera` to the public `Camera` interface. The adapter creates a view
and a projection from the physical surface size. It returns `None` when either
dimension is zero. The [Uniform Buffers](uniform-buffers.md#step-8) tutorial
introduces the same perspective adapter.

Inside `on_render`, construct the perspective camera, use elapsed time to
compose yaw and pitch, and multiply the view-projection by the model matrix.

```rust
// Camera and rotation
let parameters = SimpleCamera {
  position: [0.0, 0.0, 2.2],
  field_of_view_in_turns: 0.24,
  near_clipping_plane: 0.1,
  far_clipping_plane: 100.0,
};
let Some(camera) =
  PerspectiveView::new(parameters, self.width, self.height)
else {
  return Vec::new();
};
// Rotate around both X and Y over time so top/bottom/side faces become visible.
let angle_y_turns = 0.15 * self.elapsed; // yaw
let angle_x_turns = 0.10 * self.elapsed; // pitch

// Build model: combine yaw (Y) and pitch (X). The multiplication order in
// rotate_matrix composes as model = model * R(axis), so the last call here
// (X) applies first to the vertex, then Y.
let mut model: [[f32; 4]; 4] = lambda::math::matrix::identity_matrix(4, 4);
model = lambda::math::matrix::rotate_matrix(
  model,
  [0.0, 1.0, 0.0],
  angle_y_turns,
)
.expect("rotation axis must be a unit axis vector");
model = lambda::math::matrix::rotate_matrix(
  model,
  [1.0, 0.0, 0.0],
  angle_x_turns,
)
.expect("rotation axis must be a unit axis vector");

let model_to_clip = camera.view_projection_matrix().multiply(&model);
```

The model rotates about X then Y. The camera computes the projection based
on the physical aspect ratio, keeping the perspective and camera position
consistent as the window changes size.

### Step 9 — Record Draw Commands with Immediates <a name="step-9"></a>

Continue `on_render` with the selected pipeline, texture bind group and mesh
vertex count. Use the camera’s viewport and upload the two matrices as
immediates, transposing each once to GLSL column-major form.

```rust
let pipeline = self.render_pipeline.expect("pipeline not set");
let group = self.bind_group.expect("bind group not set");
let mesh_len = self.mesh.as_ref().unwrap().vertices().len() as u32;

return vec![
  RenderCommand::BeginRenderPass {
    render_pass: self.render_pass.expect("render pass not set"),
    viewport: camera.viewport().clone(),
  },
  RenderCommand::SetPipeline { pipeline },
  RenderCommand::SetBindGroup {
    set: 0,
    group,
    dynamic_offsets: vec![],
  },
  RenderCommand::BindVertexBuffer {
    pipeline,
    buffer: 0,
  },
  RenderCommand::Immediates {
    pipeline,
    offset: 0,
    bytes: Vec::from(immediate_data_to_bytes(&ImmediateData {
      mvp: model_to_clip.transpose(),
      model: model.transpose(),
    })),
  },
  RenderCommand::Draw {
    vertices: 0..mesh_len,
    instances: 0..1,
  },
  RenderCommand::EndRenderPass,
];
```

`BeginRenderPass` uses the camera viewport. The draw projects the model
through the explicit immediate matrix and samples the checkerboard from set 0.
The camera adapter requires no new GPU binding for this example.

### Step 10 — Handle Window Resize <a name="step-10"></a>

Track physical resize dimensions and advance animation in `on_update`.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW;
}

fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
  if let WindowEvent::Resize { width, height } = event {
    self.width = *width;
    self.height = *height;
  }
  return Ok(());
}

fn on_update(
  &mut self,
  last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  self.elapsed += last_frame.as_secs_f32();
  return Ok(ComponentResult::Success);
}
```

The next `on_render` rebuilds the perspective view for the new physical aspect
ratio, or skips the draw when the viewport is empty.

## Validation <a name="validation"></a>

- Build: `cargo build -p lambda-demos-render --bin textured_cube`
- Run: `cargo run -p lambda-demos-render --bin textured_cube`
- Expect a rotating cube with a checkerboard on each visible face. Verify
  nearer faces hide farther faces. Resize across wide and tall viewports and
  minimize/restore. The cube retains its perspective and textures. At some
  rotations its close-up framing clips corners at the viewport edges.

## Notes <a name="notes"></a>

- Immediate data limits: total size MUST be within the device's immediate data limit. This example uses 128 bytes, which fits common defaults. wgpu v28 requires `Features::IMMEDIATES` to be enabled.
- Matrix layout: GLSL multiplies column‑major by default; transposing on upload aligns memory layout and multiplication order.
- Normal transform: `mat3(model)` is correct when the model matrix contains only rotations and uniform scale. For non‑uniform scale, compute the normal matrix as the inverse‑transpose of the upper‑left 3×3.
- Texture color space: use `Rgba8UnormSrgb` for color images so sampling returns linear values.
- Winding and culling: keep face winding CCW to work with `CullingMode::Back`. Toggle to `CullingMode::None` when debugging geometry.
- Indices: the cube uses non‑indexed vertices for clarity. An index buffer SHOULD be used for efficiency in production code.

## Conclusion <a name="conclusion"></a>

This tutorial delivered a rotating, textured cube with depth testing and
back‑face culling. It compiled shaders that use a vertex immediate data block
for model‑view‑projection and model matrices, built a cube mesh and vertex
layout, created an sRGB texture and sampler, and constructed a pipeline with
depth and culling. Per‑frame transforms were computed and uploaded via immediates,
and draw commands were recorded. The result demonstrates immediates for per‑draw
transforms alongside 2D sampling in a 3D render path.

## Putting It Together <a name="putting-it-together"></a>

- Full reference: `demos/render/src/bin/textured_cube.rs`
- The example includes logging in `on_attach` and uses the same builders and commands shown here.

## Exercises <a name="exercises"></a>

- Exercise 1: Add roll
  - Add a Z‑axis rotation to the model matrix and verify culling remains correct.
- Exercise 2: Nearest filtering
  - Replace `linear_clamp()` with nearest filtering and observe pixelated edges.
- Exercise 3: Image texture
  - Load a PNG or JPEG into RGBA bytes and upload with `TextureBuilder::new_2d`.
- Exercise 4: Normal matrix
  - Add non‑uniform scale and implement a proper normal matrix for correct lighting.
- Exercise 5: Index buffer
  - Replace the non‑indexed mesh with an indexed mesh and draw with an index buffer.
- Exercise 6: Phong or Blinn‑Phong
  - Extend the fragment shader with specular highlights for shinier faces.
- Exercise 7: Multiple materials
  - Bind two textures and blend per face based on projected UVs.

## Changelog <a name="changelog"></a>

- 0.4.0 (2026-12-22): Use PerspectiveView for the cube with the existing immediate matrices and texture layout.
- 0.3.4 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.3.2 (2026-01-16): Replace `on_event` resize handling with `event_mask()` and `on_window_event`.
- 0.3.1 (2026-01-07): Remove stage usage from immediates API examples.
- 0.3.0 (2026-01-05): Migrate from push constants to immediates for wgpu v28; update all code examples and terminology.
- 0.2.0 (2025-12-15): Update builder API calls to use `render_context.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 0.1.1 (2025-11-10): Add Conclusion section summarizing outcomes; update metadata and commit.
- 0.1.0 (2025-11-10): Initial draft aligned with `demos/render/src/bin/textured_cube.rs` including immediates, depth, culling, and projected UV sampling.
