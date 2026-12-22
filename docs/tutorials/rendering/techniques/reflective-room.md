---
title: "Reflective Floor: Stencil‑Masked Planar Reflections"
document_id: "reflective-room-tutorial-2025-11-17"
status: "draft"
created: "2025-11-17T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.5.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "stencil", "depth", "msaa", "mirror", "3d", "immediates", "wgpu", "rust"]
---

## Overview <a name="overview"></a>

A mirrored copy of a cube can create the appearance of a floor reflection,
but drawing that copy alone would let parts of it appear wherever they
project onto the window. The reflection must be visible only within the
floor's shape.

Use the stencil buffer to mark the floor region, draw the mirrored cube
inside that region, blend a translucent floor over it, and draw the normal
cube above the plane. Optional depth testing and 4× multi-sample
anti-aliasing (MSAA) allow the visibility and edge behavior to be explored.
The perspective camera looks down at a moderate angle so the reflection is
clearly visible.

Reference implementation: `demos/render/src/bin/reflective_room.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Runtime and Component Skeleton](#step-1)
  - [Step 2 — Shaders and Immediates](#step-2)
  - [Step 3 — Meshes: Cube and Floor](#step-3)
  - [Step 4 — Render Passes: Mask and Color](#step-4)
  - [Step 5 — Pipeline: Floor Mask (Stencil Write)](#step-5)
  - [Step 6 — Pipeline: Reflected Cube (Stencil Test)](#step-6)
  - [Step 7 — Pipeline: Floor Visual (Tinted)](#step-7)
  - [Step 8 — Pipeline: Normal Cube](#step-8)
  - [Step 9 — Per‑Frame Transforms and Reflection](#step-9)
  - [Step 10 — Record Commands and Draw Order](#step-10)
  - [Step 11 — Input, MSAA/Depth/Stencil Toggles, and Resize](#step-11)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Putting It Together](#putting-it-together)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Use the stencil buffer to restrict rendering to the floor area and show a mirrored reflection of a cube.
- Support depth testing and 4× MSAA to improve geometric correctness and edge quality.
- Drive transforms via immediates for model‑view‑projection (MVP) and model matrices.
- Provide runtime toggles for MSAA, stencil, and depth testing, plus camera pitch and visibility helpers.

## Prerequisites <a name="prerequisites"></a>

- Build the workspace: `cargo build --workspace`.
- Run the minimal demo to verify setup: `cargo run -p lambda-demos-minimal --bin minimal`.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- A pipeline that uses stencil state MUST render into a pass with a depth‑stencil attachment. Use `DepthFormat::Depth24PlusStencil8`.
- The mask pass MUST disable depth writes and write stencil with `Replace` so the floor area becomes `1`.
- The reflected cube pipeline MUST test stencil `Equal` against reference `1` and SHOULD set stencil write mask to `0x00`.
- Mirroring across the floor plane flips face winding. Culling MUST be disabled for the reflected draw or the front‑face definition MUST be adjusted. This example culls front faces for the reflected cube.
- Immediate data size MUST match the shader declaration. Two `mat4` values are sent (128 bytes total).

> **Note:** In wgpu v28, push constants were renamed to "immediates" and require the `Features::IMMEDIATES` feature. The GLSL syntax remains `push_constant`.

- Matrix order MUST match the shader’s expectation. The example transposes matrices before upload to match GLSL column‑major multiplication.
- The render pass and pipelines MUST use the same sample count when MSAA is enabled.
- Acronyms: graphics processing unit (GPU), central processing unit (CPU), multi‑sample anti‑aliasing (MSAA), model‑view‑projection (MVP).

## Data Flow <a name="data-flow"></a>

The reflection depends on the order of the draws. First mark the projected
floor region in stencil. Then use that stencil value to restrict the
reflected cube, blend the floor surface over it, and render the normal cube.
Each model requires its own transform, but all must use the same camera
projection to remain aligned.

```
CPU meshes, elapsed time, toggles and physical surface size
  → PerspectiveView + inverse pitch → view-projection
  → normal, reflected and floor model-to-clip matrices

Optional mask pass: depth/stencil only, write stencil = 1 where floor covers
  → color pass using same camera viewport
    → reflected cube (if stencil enabled, stencil == 1)
    → translucent floor (unless mirror mode enabled)
    → normal cube (depth testing according to settings)
```

The mask and color passes use that same perspective viewport and compatible
depth-stencil and multisample settings.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Runtime and Component Skeleton <a name="step-1"></a>

A reflective scene uses several pipelines and draws, each with its own
geometry and render state. The component must retain these resources and
track the settings that can change their configuration, including stencil,
depth, and multisampling.

Store the meshes, shaders, resource IDs, elapsed time, physical dimensions,
and camera and floor settings. Import the shared perspective adapter
`PerspectiveView` and the public `Camera` trait.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    VirtualKey,
    WindowEvent,
  },
  logging,
  math::matrix::Matrix,
  render::{
    buffer::{
      BufferBuilder,
      BufferType,
      Properties,
      Usage,
    },
    camera::Camera,
    command::RenderCommand,
    mesh::{
      Mesh,
      MeshBuilder,
    },
    pipeline::{
      BlendMode,
      CompareFunction,
      CullingMode,
      RenderPipelineBuilder,
      StencilFaceState,
      StencilOperation,
      StencilState,
    },
    render_pass::RenderPassBuilder,
    scene_math::{
      compute_model_matrix,
      SimpleCamera,
    },
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    texture::DepthFormat,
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

pub struct ReflectiveRoomExample {
  shader_vs: Shader,
  shader_fs_lit: Shader,
  shader_fs_floor: Shader,
  cube_mesh: Option<Mesh>,
  floor_mesh: Option<Mesh>,
  pass_id_mask: Option<ResourceId>,
  pass_id_color: Option<ResourceId>,
  pipe_floor_mask: Option<ResourceId>,
  pipe_reflected: Option<ResourceId>,
  pipe_floor_visual: Option<ResourceId>,
  pipe_normal: Option<ResourceId>,
  width: u32,
  height: u32,
  elapsed: f32,
  // Toggleable demo settings
  msaa_samples: u32,
  stencil_enabled: bool,
  depth_test_enabled: bool,
  needs_rebuild: bool,
  // Visual tuning
  floor_tilt_turns: f32,
  camera_distance: f32,
  camera_height: f32,
  camera_pitch_turns: f32,
  // When true, do not draw the floor surface; leaves a clean mirror.
  mirror_mode: bool,
}

impl Default for ReflectiveRoomExample {
  fn default() -> Self {
    let mut shader_builder = ShaderBuilder::new();
    let shader_vs = shader_builder.build(VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "reflective-room-vs".to_string(),
    });
    let shader_fs_lit = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_LIT_COLOR_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "reflective-room-fs-lit".to_string(),
    });
    let shader_fs_floor = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_FLOOR_TINT_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "reflective-room-fs-floor".to_string(),
    });

    return Self {
      shader_vs,
      shader_fs_lit,
      shader_fs_floor,
      cube_mesh: None,
      floor_mesh: None,
      pass_id_mask: None,
      pass_id_color: None,
      pipe_floor_mask: None,
      pipe_reflected: None,
      pipe_floor_visual: None,
      pipe_normal: None,
      width: 0,
      height: 0,
      elapsed: 0.0,
      msaa_samples: 4,
      stencil_enabled: true,
      depth_test_enabled: true,
      needs_rebuild: false,
      floor_tilt_turns: 0.0, // Keep plane flat; angle comes from camera
      camera_distance: 4.0,
      camera_height: 3.0,
      camera_pitch_turns: 0.10, // ~36 degrees downward
      mirror_mode: false,
    };
  }
}
```

The default constructor defines the initial camera pose and render toggles.
Changing depth, stencil, or sample count can require new pass and pipeline
resources, so use the same `rebuild_resources` method at attachment and
when those settings change. Obtain the physical surface dimensions during
attachment.

```rust
fn on_attach(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Result<ComponentResult, String> {
  (self.width, self.height) = render_context.surface_size();
  logging::info!("Attaching ReflectiveRoomExample");

  // Build resources according to current toggles via the shared path.
  match self.rebuild_resources(render_context) {
    Ok(()) => {
      return Ok(ComponentResult::Success);
    }
    Err(err) => {
      logging::error!("Initial resource build failed: {}", err);
      return Err(err);
    }
  }
}
```

Register the component with the runtime so the application can build
resources and update its animation and controls.

```rust
fn main() {
  let runtime: ApplicationRuntime =
    ApplicationRuntimeBuilder::new("Reflective Room Example")
      .with_window_configured_as(|builder| {
        builder
          .with_dimensions(960, 600)
          .with_name("Reflective Room")
      })
      .with_component(|runtime, example: ReflectiveRoomExample| {
        (runtime, example)
      })
      .build();

  start_runtime(runtime);
}
```

The runtime starts the frame loop with the configured view and render
settings.

### Step 2 — Shaders and Immediates <a name="step-2"></a>

The floor, normal cube, and reflected cube have different model transforms,
but must appear in the same perspective view. Send the combined
model-view-projection (MVP) and model matrices as per-draw immediates so
each can provide its geometry transformation and transformed normals.

Define one vertex shader and two fragment shaders in `reflective_room.rs`.
Use a separate translucent floor shader to control the surface's appearance.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 vertex_normal;

layout (location = 0) out vec3 v_world_normal;

layout ( push_constant ) uniform Push {
  mat4 mvp;
  mat4 model;
} pc;

void main() {
  gl_Position = pc.mvp * vec4(vertex_position, 1.0);
  // Transform normals into world space using the model matrix.
  // Note: This demo uses only rigid transforms and a Y-mirror; `mat3(model)`
  // remains adequate and avoids unsupported `inverse` on some backends (MSL).
  v_world_normal = normalize(mat3(pc.model) * vertex_normal);
}
"#;

const FRAGMENT_LIT_COLOR_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 v_world_normal;
layout (location = 0) out vec4 fragment_color;

void main() {
  vec3 N = normalize(v_world_normal);
  vec3 L = normalize(vec3(0.4, 0.7, 1.0));
  float diff = max(dot(N, L), 0.0);
  vec3 base = vec3(0.2, 0.6, 0.9);
  vec3 color = base * (0.25 + 0.75 * diff);
  fragment_color = vec4(color, 1.0);
}
"#;

const FRAGMENT_FLOOR_TINT_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 v_world_normal;
layout (location = 0) out vec4 fragment_color;

void main() {
  // Lit floor with partial transparency so the reflection shows through.
  vec3 N = normalize(v_world_normal);
  vec3 L = normalize(vec3(0.4, 0.7, 1.0));
  float diff = max(dot(N, L), 0.0);
  // Subtle base tint to suggest a surface, keep alpha low so reflection reads.
  vec3 base = vec3(0.10, 0.10, 0.11);
  vec3 color = base * (0.35 + 0.65 * diff);
  fragment_color = vec4(color, 0.15);
}
"#;

// (No extra fragment shaders needed; the floor mask uses a vertex-only pipeline.)
```

The immediate block determines how each shader draw receives its matrices.
Mirror the GLSL layout in Rust and define a helper for converting the record
into words consumed by the immediate command.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ImmediateData {
  mvp: [[f32; 4]; 4],
  model: [[f32; 4]; 4],
}

pub fn immediate_data_to_words(immediate_data: &ImmediateData) -> &[u32] {
  unsafe {
    let size_in_bytes = std::mem::size_of::<ImmediateData>();
    let size_in_u32 = size_in_bytes / std::mem::size_of::<u32>();
    let ptr = immediate_data as *const ImmediateData as *const u32;
    return std::slice::from_raw_parts(ptr, size_in_u32);
  }
}
```

All four drawing phases now share the vertex shader and immediate-data
layout. Their transforms and fragment shaders determine the different visual
roles of the mask, reflected cube, floor, and normal cube.

### Step 3 — Meshes: Cube and Floor <a name="step-3"></a>

The floor must describe the same region in the stencil mask and the
visible floor overlay. The reflected cube must also reuse the normal
cube's geometry so the mirrored image matches its shape.

Use `build_unit_cube_mesh` and `build_floor_quad_mesh` from the reference
binary to construct the 36-vertex cube and six-vertex floor. The floor lies
in the XZ plane, and the cube is centered at its local origin. Per-draw
model transforms will position them.

Define `rebuild_resources` as an associated method taking `&mut self` and
`&mut RenderContext` and returning `Result<(), String>`. Clear the rebuild
flag and retain the meshes. Steps 3–8 form its method body.

```rust
self.needs_rebuild = false;

// Ensure meshes exist (reuse existing buffers on context attach).
if self.cube_mesh.is_none() {
  self.cube_mesh = Some(build_unit_cube_mesh());
}
if self.floor_mesh.is_none() {
  self.floor_mesh = Some(build_floor_quad_mesh(5.0));
}
let cube_mesh = self.cube_mesh.as_ref().unwrap();
let floor_mesh = self.floor_mesh.as_ref().unwrap();
let immediate_data_size = std::mem::size_of::<ImmediateData>() as u32;
```

The mask and floor-visual pipelines reuse the floor mesh, while the normal
and reflected cube pipelines reuse the cube mesh. Each supplies the
position and normal locations required by the vertex shader.

### Step 4 — Render Passes: Mask and Color <a name="step-4"></a>

The color pass needs access to the stencil values produced by the earlier
floor mask. Those values must survive the transition between passes.
Configure a mask pass with stencil and depth cleared and no color target.
Configure a color pass whose load and clear operations preserve the mask
when stencil is enabled.

Create both pass descriptions in `rebuild_resources` using the selected
multisample count.

```rust
// Build pass descriptions locally first
let rp_mask_desc = if self.stencil_enabled {
  Some(
    RenderPassBuilder::new()
      .with_label("reflective-room-pass-mask")
      .with_depth_clear(1.0)
      .with_stencil_clear(0)
      .with_multi_sample(self.msaa_samples)
      .without_color()
      .build(
        render_context.gpu(),
        render_context.surface_format(),
        render_context.depth_format(),
      ),
  )
} else {
  None
};

let mut rp_color_builder = RenderPassBuilder::new()
  .with_label("reflective-room-pass-color")
  .with_multi_sample(self.msaa_samples);
if self.depth_test_enabled {
  rp_color_builder = rp_color_builder.with_depth_clear(1.0);
} else if self.stencil_enabled {
  // Ensure a depth-stencil attachment exists even if we are not depth-testing,
  // because pipelines with stencil state expect a depth/stencil attachment.
  rp_color_builder = rp_color_builder.with_depth_load();
}
if self.stencil_enabled {
  rp_color_builder = rp_color_builder.with_stencil_load();
}
let rp_color_desc = rp_color_builder.build(
  render_context.gpu(),
  render_context.surface_format(),
  render_context.depth_format(),
);
```

Disabling stencil omits the mask pass. Enabling stencil still requires a
depth-stencil attachment even if depth testing is disabled, because the
color pass must read the floor mask from that attachment.

### Step 5 — Pipeline: Floor Mask (Stencil Write) <a name="step-5"></a>

The GPU needs to identify which screen pixels correspond to the floor.
Draw the floor's geometry into stencil using the same camera as the scene.
Write a stencil value of 1 wherever the floor is rasterized.

Build the mask pipeline only when stencil is enabled. Configure it to write
stencil without a fragment shader, depth writes, or face culling.

```rust
// Floor mask pipeline (stencil write)
self.pipe_floor_mask = if self.stencil_enabled {
  let p = RenderPipelineBuilder::new()
    .with_label("floor-mask")
    // Disable culling to guarantee stencil writes regardless of winding.
    .with_culling(CullingMode::None)
    .with_depth_format(DepthFormat::Depth24PlusStencil8)
    .with_depth_write(false)
    .with_depth_compare(CompareFunction::Always)
    .with_immediate_data(immediate_data_size)
    .with_buffer(
      BufferBuilder::new()
        .with_length(std::mem::size_of_val(floor_mesh.vertices()))
        .with_usage(Usage::VERTEX)
        .with_properties(Properties::DEVICE_LOCAL)
        .with_buffer_type(BufferType::Vertex)
        .build(render_context.gpu(), floor_mesh.vertices().to_vec())
        .map_err(|e| format!("Failed to create floor buffer: {}", e))?,
      floor_mesh.attributes().to_vec(),
    )
    .with_stencil(StencilState {
      front: StencilFaceState {
        compare: CompareFunction::Always,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op: StencilOperation::Replace,
      },
      back: StencilFaceState {
        compare: CompareFunction::Always,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op: StencilOperation::Replace,
      },
      read_mask: 0xFF,
      write_mask: 0xFF,
    })
    .with_multi_sample(self.msaa_samples)
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      rp_mask_desc
        .as_ref()
        .expect("mask pass missing for stencil"),
      &self.shader_vs,
      None,
    );
  Some(render_context.attach_pipeline(p))
} else {
  None
};
```

The projected floor now defines the stencil region available to the color
pass. Using the same camera for the two passes ensures that the mask follows
the floor whenever the view changes.

### Step 6 — Pipeline: Reflected Cube (Stencil Test) <a name="step-6"></a>

The reflected cube should be rasterized only where the floor mask contains
1. Mirroring also reverses the cube's vertex winding, which changes which
faces are treated as front-facing by the GPU.

Create a reflection pipeline when stencil is enabled. Use the stencil-equal
test and front-face culling to accommodate the mirrored winding. Skip
depth writes and use an `Always` depth comparison for the reflected cube
because the stencil mask defines its visible region.

```rust
// Reflected cube pipeline
self.pipe_reflected = if self.stencil_enabled {
  let builder = RenderPipelineBuilder::new()
    .with_label("reflected-cube")
    // Mirrored transform reverses winding; cull front to keep visible faces.
    .with_culling(CullingMode::Front)
    .with_depth_format(DepthFormat::Depth24PlusStencil8)
    .with_immediate_data(immediate_data_size)
    .with_buffer(
      BufferBuilder::new()
        .with_length(std::mem::size_of_val(cube_mesh.vertices()))
        .with_usage(Usage::VERTEX)
        .with_properties(Properties::DEVICE_LOCAL)
        .with_buffer_type(BufferType::Vertex)
        .build(render_context.gpu(), cube_mesh.vertices().to_vec())
        .map_err(|e| format!("Failed to create cube buffer: {}", e))?,
      cube_mesh.attributes().to_vec(),
    )
    .with_stencil(StencilState {
      front: StencilFaceState {
        compare: CompareFunction::Equal,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op: StencilOperation::Keep,
      },
      back: StencilFaceState {
        compare: CompareFunction::Equal,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op: StencilOperation::Keep,
      },
      read_mask: 0xFF,
      write_mask: 0x00,
    })
    .with_multi_sample(self.msaa_samples)
    // Render reflection regardless of depth to ensure visibility;
    // the floor overlay and stencil confine and visually place it.
    .with_depth_write(false)
    .with_depth_compare(CompareFunction::Always);
  let p = builder.build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
    &rp_color_desc,
    &self.shader_vs,
    Some(&self.shader_fs_lit),
  );
  Some(render_context.attach_pipeline(p))
} else {
  None
};

// No unmasked reflection pipeline in production example.
```

The reflection draw can now shade the mirrored cube using the lit fragment
shader while preserving the floor's stencil mask.

### Step 7 — Pipeline: Floor Visual (Tinted) <a name="step-7"></a>

A reflection alone would give the impression of a perfect mirror. Blending
a tinted, translucent floor over the reflected cube makes the floor surface
visible while allowing the reflected image to show through.

Create the floor pipeline with alpha blending and depth state appropriate
to the current toggles. Use the floor mesh and the existing immediate-data
layout.

```rust
// Floor visual pipeline
let mut floor_builder = RenderPipelineBuilder::new()
  .with_label("floor-visual")
  .with_culling(CullingMode::Back)
  .with_blend(BlendMode::AlphaBlending)
  .with_immediate_data(immediate_data_size)
  .with_buffer(
    BufferBuilder::new()
      .with_length(std::mem::size_of_val(floor_mesh.vertices()))
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::DEVICE_LOCAL)
      .with_buffer_type(BufferType::Vertex)
      .build(render_context.gpu(), floor_mesh.vertices().to_vec())
      .map_err(|e| format!("Failed to create floor buffer: {}", e))?,
    floor_mesh.attributes().to_vec(),
  )
  .with_multi_sample(self.msaa_samples);
if self.depth_test_enabled || self.stencil_enabled {
  floor_builder = floor_builder
    .with_depth_format(DepthFormat::Depth24PlusStencil8)
    .with_depth_write(false)
    .with_depth_compare(if self.depth_test_enabled {
      CompareFunction::LessEqual
    } else {
      CompareFunction::Always
    });
}
let floor_pipe = floor_builder.build(
  render_context.gpu(),
  render_context.surface_format(),
  render_context.depth_format(),
  &rp_color_desc,
  &self.shader_vs,
  Some(&self.shader_fs_floor),
);
self.pipe_floor_visual = Some(render_context.attach_pipeline(floor_pipe));
```

The overlay is drawn after the reflection, combining the tinted floor with
the pixels already rendered. Mirror mode skips the visual overlay while
retaining the stencil mask and reflection.

### Step 8 — Pipeline: Normal Cube <a name="step-8"></a>

The scene also needs the original cube above the floor. This draw represents
normal geometry and should use its ordinary winding and the selected depth
test settings.

Configure the normal cube pipeline with back-face culling and conditional
depth testing. Attach the pass descriptions after creating the pipelines to
finish `rebuild_resources`.

```rust
// Normal cube pipeline
let mut normal_builder = RenderPipelineBuilder::new()
  .with_label("cube-normal")
  .with_culling(CullingMode::Back)
  .with_immediate_data(immediate_data_size)
  .with_buffer(
    BufferBuilder::new()
      .with_length(std::mem::size_of_val(cube_mesh.vertices()))
      .with_usage(Usage::VERTEX)
      .with_properties(Properties::DEVICE_LOCAL)
      .with_buffer_type(BufferType::Vertex)
      .build(render_context.gpu(), cube_mesh.vertices().to_vec())
      .map_err(|e| format!("Failed to create cube buffer: {}", e))?,
    cube_mesh.attributes().to_vec(),
  )
  .with_multi_sample(self.msaa_samples);
if self.depth_test_enabled || self.stencil_enabled {
  normal_builder = normal_builder
    .with_depth_format(DepthFormat::Depth24PlusStencil8)
    .with_depth_write(self.depth_test_enabled)
    .with_depth_compare(if self.depth_test_enabled {
      CompareFunction::Less
    } else {
      CompareFunction::Always
    });
}
let normal_pipe = normal_builder.build(
  render_context.gpu(),
  render_context.surface_format(),
  render_context.depth_format(),
  &rp_color_desc,
  &self.shader_vs,
  Some(&self.shader_fs_lit),
);
self.pipe_normal = Some(render_context.attach_pipeline(normal_pipe));

// Finally attach the passes and record their handles
self.pass_id_mask =
  rp_mask_desc.map(|rp| render_context.attach_render_pass(rp));
self.pass_id_color = Some(render_context.attach_render_pass(rp_color_desc));

logging::info!(
  "Rebuilt — MSAA: {}x, Stencil: {}, Depth Test: {}",
  self.msaa_samples,
  self.stencil_enabled,
  self.depth_test_enabled
);
return Ok(());
```

The resource IDs now identify the pipelines and passes used in the frame.
Their configurations share the selected MSAA, stencil, and depth settings so
the GPU can use them together.

### Step 9 — Per‑Frame Transforms and Reflection <a name="step-9"></a>

A reflection must respond to changes in viewpoint exactly as the original
cube and floor do. If any of these objects uses a different view or
projection, the mirrored image can appear disconnected from the surface.

At the start of `on_render`, rebuild resources if a render setting changed.
Create `PerspectiveView` from `SimpleCamera` and the physical surface
dimensions. Apply inverse camera pitch through `with_view_rotation` so the
view rotates about the camera center, and use
`Camera::view_projection_matrix()` for every model. Skip the draw if the
physical dimensions are empty.

The normal cube model composes translation, rotation, and scale. To mirror
that model across a plane through the origin, apply the reflection matrix
`R = I − 2 n n^T`, using the unit normal `n` derived from the floor tilt.
For a horizontal floor this reverses the cube's vertical position about
the plane. Multiply the reflected model and the floor model by the same
view-projection as the normal cube.

```rust
if self.needs_rebuild {
  // Attempt to rebuild resources according to current toggles
  if let Err(err) = self.rebuild_resources(render_context) {
    logging::error!("Failed to rebuild resources: {}", err);
  }
}
// Camera
let parameters = SimpleCamera {
  position: [0.0, self.camera_height, self.camera_distance],
  field_of_view_in_turns: 0.24,
  near_clipping_plane: 0.1,
  far_clipping_plane: 100.0,
};
let Some(camera) =
  PerspectiveView::new(parameters, self.width, self.height)
else {
  return Vec::new();
};

// Cube animation
let angle_y_turns = 0.12 * self.elapsed;
// Build model with canonical order using the scene helpers:
// world = T(0, +0.5, 0) * R_y(angle) * S(1)
let model: [[f32; 4]; 4] = compute_model_matrix(
  [0.0, 0.5, 0.0],
  [0.0, 1.0, 0.0],
  angle_y_turns,
  1.0,
);

// Apply inverse translation first so pitch rotates about the camera.
let inverse_pitch: [[f32; 4]; 4] = lambda::math::matrix::rotate_matrix(
  lambda::math::matrix::identity_matrix(4, 4),
  [1.0, 0.0, 0.0],
  -self.camera_pitch_turns,
)
.expect("rotation axis must be a unit axis vector");
let camera = camera.with_view_rotation(inverse_pitch);
let view_projection = camera.view_projection_matrix();
let model_to_clip = view_projection.multiply(&model);

// Compute reflected transform only if stencil/reflection is enabled.
let (model_reflect, reflection_to_clip) = if self.stencil_enabled {
  // Reflection across the (possibly tilted) floor plane that passes
  // through the origin. Build the plane normal by rotating +Y by the
  // configured floor tilt around X.
  let angle = self.floor_tilt_turns * std::f32::consts::PI * 2.0;
  let nx = 0.0f32;
  let ny = angle.cos();
  let nz = -angle.sin();
  // Reflection matrix R = I - 2*n*n^T for a plane through the origin.
  let (nx2, ny2, nz2) = (nx * nx, ny * ny, nz * nz);
  let s_mirror: [[f32; 4]; 4] = [
    [1.0 - 2.0 * nx2, -2.0 * nx * ny, -2.0 * nx * nz, 0.0],
    [-2.0 * ny * nx, 1.0 - 2.0 * ny2, -2.0 * ny * nz, 0.0],
    [-2.0 * nz * nx, -2.0 * nz * ny, 1.0 - 2.0 * nz2, 0.0],
    [0.0, 0.0, 0.0, 1.0],
  ];
  let reflected = s_mirror.multiply(&model);
  (reflected, view_projection.multiply(&reflected))
} else {
  // Unused in subsequent commands when stencil is disabled.
  (lambda::math::matrix::identity_matrix(4, 4), model_to_clip)
};

// Floor model: plane through origin, tilted slightly around X for clarity
let mut model_floor: [[f32; 4]; 4] =
  lambda::math::matrix::identity_matrix(4, 4);
model_floor = lambda::math::matrix::rotate_matrix(
  model_floor,
  [1.0, 0.0, 0.0],
  self.floor_tilt_turns,
)
.expect("rotation axis must be a unit axis vector");
let floor_to_clip = view_projection.multiply(&model_floor);
```

The three model-to-clip transforms now use one viewport and perspective
camera. This keeps the reflection aligned with the floor as the camera
pitch or physical aspect ratio changes, while each object's model describes
its own placement.

### Step 10 — Record Commands and Draw Order <a name="step-10"></a>

The stencil buffer restricts the reflection only after the floor mask has
been written. In the color pass, drawing the floor before the reflection
would also change how alpha blending combines their colors.

Continue `on_render` with the optional mask pass, followed by the color
pass. Draw the reflected cube when stencil is enabled, blend the floor if
mirror mode is off, and then draw the normal cube. Supply the two immediate
matrices for each draw, transposing each once, and use the camera viewport
for both passes.

```rust
let mut cmds: Vec<RenderCommand> = Vec::new();

// Cache vertex counts locally to avoid repeated lookups.
let cube_vertex_count: u32 = self
  .cube_mesh
  .as_ref()
  .map(|m| m.vertices().len() as u32)
  .unwrap_or(0);
let floor_vertex_count: u32 = self
  .floor_mesh
  .as_ref()
  .map(|m| m.vertices().len() as u32)
  .unwrap_or(0);

if self.stencil_enabled {
  // Optional Pass 1: write floor stencil mask
  if let (Some(pass_id_mask), Some(pipe_floor_mask)) =
    (self.pass_id_mask, self.pipe_floor_mask)
  {
    cmds.push(RenderCommand::BeginRenderPass {
      render_pass: pass_id_mask,
      viewport: camera.viewport().clone(),
    });
    cmds.push(RenderCommand::SetPipeline {
      pipeline: pipe_floor_mask,
    });
    cmds.push(RenderCommand::SetStencilReference { reference: 1 });
    cmds.push(RenderCommand::BindVertexBuffer {
      pipeline: pipe_floor_mask,
      buffer: 0,
    });
    cmds.push(RenderCommand::Immediates {
      pipeline: pipe_floor_mask,
      offset: 0,
      bytes: Vec::from(immediate_data_to_words(&ImmediateData {
        mvp: floor_to_clip.transpose(),
        model: model_floor.transpose(),
      })),
    });
    cmds.push(RenderCommand::Draw {
      vertices: 0..floor_vertex_count,
      instances: 0..1,
    });
    cmds.push(RenderCommand::EndRenderPass);
  }
}

// Color pass (with optional depth/stencil configured on the pass itself)
let pass_id_color = self.pass_id_color.expect("color pass not set");
cmds.push(RenderCommand::BeginRenderPass {
  render_pass: pass_id_color,
  viewport: camera.viewport().clone(),
});

if self.stencil_enabled {
  if let Some(pipe_reflected) = self.pipe_reflected {
    cmds.push(RenderCommand::SetPipeline {
      pipeline: pipe_reflected,
    });
    cmds.push(RenderCommand::SetStencilReference { reference: 1 });
    cmds.push(RenderCommand::BindVertexBuffer {
      pipeline: pipe_reflected,
      buffer: 0,
    });
    cmds.push(RenderCommand::Immediates {
      pipeline: pipe_reflected,
      offset: 0,
      bytes: Vec::from(immediate_data_to_words(&ImmediateData {
        mvp: reflection_to_clip.transpose(),
        model: model_reflect.transpose(),
      })),
    });
    cmds.push(RenderCommand::Draw {
      vertices: 0..cube_vertex_count,
      instances: 0..1,
    });
  }
}

// Floor surface (tinted)
if !self.mirror_mode {
  let pipe_floor_visual =
    self.pipe_floor_visual.expect("floor visual pipeline");
  cmds.push(RenderCommand::SetPipeline {
    pipeline: pipe_floor_visual,
  });
  cmds.push(RenderCommand::BindVertexBuffer {
    pipeline: pipe_floor_visual,
    buffer: 0,
  });
  cmds.push(RenderCommand::Immediates {
    pipeline: pipe_floor_visual,
    offset: 0,
    bytes: Vec::from(immediate_data_to_words(&ImmediateData {
      mvp: floor_to_clip.transpose(),
      model: model_floor.transpose(),
    })),
  });
  cmds.push(RenderCommand::Draw {
    vertices: 0..floor_vertex_count,
    instances: 0..1,
  });
}

// Normal cube
let pipe_normal = self.pipe_normal.expect("normal pipeline");
cmds.push(RenderCommand::SetPipeline {
  pipeline: pipe_normal,
});
cmds.push(RenderCommand::BindVertexBuffer {
  pipeline: pipe_normal,
  buffer: 0,
});
cmds.push(RenderCommand::Immediates {
  pipeline: pipe_normal,
  offset: 0,
  bytes: Vec::from(immediate_data_to_words(&ImmediateData {
    mvp: model_to_clip.transpose(),
    model: model.transpose(),
  })),
});
cmds.push(RenderCommand::Draw {
  vertices: 0..cube_vertex_count,
  instances: 0..1,
});
cmds.push(RenderCommand::EndRenderPass);

return cmds;
```

The mask identifies the region where the reflected cube can appear, the
floor blends over that image, and the normal cube supplies the geometry
above the plane. Each draw receives the shared view-projection through
its own combined immediate matrix.

### Step 11 — Input, MSAA/Depth/Stencil Toggles, and Resize <a name="step-11"></a>

Changing the depth, stencil, or multisample settings can affect which
attachments and pipelines are compatible. Changing the camera pitch or
physical surface dimensions instead affects the view used to compute the
next frame.

Implement the event callbacks so `M` toggles MSAA, `S` toggles stencil,
and `D` toggles depth, marking resources for rebuild. Use `F` to toggle
mirror mode and `I`/`K` to adjust camera pitch in turns. Store the physical
dimensions on resize.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW | EventMask::KEYBOARD;
}

fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
  if let WindowEvent::Resize { width, height } = event {
    self.width = *width;
    self.height = *height;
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
      Some(VirtualKey::KeyM) => {
        self.msaa_samples = if self.msaa_samples > 1 { 1 } else { 4 };
        self.needs_rebuild = true;
        logging::info!("Toggled MSAA → {}x (key: M)", self.msaa_samples);
      }
      Some(VirtualKey::KeyS) => {
        self.stencil_enabled = !self.stencil_enabled;
        self.needs_rebuild = true;
        logging::info!("Toggled Stencil → {} (key: S)", self.stencil_enabled);
      }
      Some(VirtualKey::KeyD) => {
        self.depth_test_enabled = !self.depth_test_enabled;
        self.needs_rebuild = true;
        logging::info!(
          "Toggled Depth Test → {} (key: D)",
          self.depth_test_enabled
        );
      }
      Some(VirtualKey::KeyF) => {
        self.mirror_mode = !self.mirror_mode;
        logging::info!(
          "Toggled Mirror Mode (hide floor overlay) → {} (key: F)",
          self.mirror_mode
        );
      }
      Some(VirtualKey::KeyI) => {
        self.camera_pitch_turns =
          (self.camera_pitch_turns - 0.01).clamp(0.0, 0.25);
        logging::info!(
          "Camera pitch (turns) → {:.3}",
          self.camera_pitch_turns
        );
      }
      Some(VirtualKey::KeyK) => {
        self.camera_pitch_turns =
          (self.camera_pitch_turns + 0.01).clamp(0.0, 0.25);
        logging::info!(
          "Camera pitch (turns) → {:.3}",
          self.camera_pitch_turns
        );
      }
      _ => {}
    }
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

The next frame applies changed render settings and prepares a perspective
view for the actual surface. The pitch stays within its allowed range so
the floor and its reflection remain viewable as the camera angle changes.

## Validation <a name="validation"></a>

Observe the floor as the cube rotates and the camera pitch changes. The
reflected geometry should remain within the projected floor region. The
render settings make it possible to inspect the roles of the stencil mask,
floor overlay, depth state, and multisampling.

- Build: `cargo build -p lambda-demos-render --bin reflective_room`
- Run: `cargo run -p lambda-demos-render --bin reflective_room`
- Expect a rotating cube reflected only in the floor. Use I/K to change pitch
  and resize the window to wide and tall sizes. The reflection stays aligned
  with the floor at moderate angles.
- Press S twice to hide and restore the reflection, F to hide/show the floor
  overlay, D to toggle depth testing and M to toggle MSAA between 1× and 4×.
  Minimize and restore to confirm the render path resumes.

## Notes <a name="notes"></a>

- Pipelines that use stencil MUST target a pass with a depth‑stencil attachment; otherwise, pipeline creation or draws will fail.
- Mirroring across a plane flips winding. Either disable culling or adjust front‑face winding for the reflected draw; do not leave back‑face culling enabled with mirrored geometry.
- This implementation culls front faces for the reflected pipeline to account for mirrored winding; the normal cube uses back‑face culling.
- The mask pass SHOULD clear stencil to `0` and write `1` where the floor renders. Use `Replace` and a write mask of `0xFF`.
- The reflected draw SHOULD use `read_mask = 0xFF`, `write_mask = 0x00`, and `reference = 1` to preserve the mask.
- When depth testing is disabled, set `depth_compare = Always` and `depth_write = false` to avoid unintended depth interactions.
- The pass and all pipelines in the pass MUST use the same MSAA sample count.
- Transpose matrices before uploading when GLSL expects column‑major multiplication.
- Metal (MSL) portability: avoid calling `inverse()` in shaders for normal transforms; compute the normal matrix on the CPU if needed. The example uses `mat3(model)` for rigid + mirror transforms.

## Conclusion <a name="conclusion"></a>

The reflective scene now uses a floor mask to constrain where the mirrored
cube appears. Drawing the reflection, blending the floor, and rendering the
normal cube in that order creates the planar effect. A common perspective
camera keeps those phases aligned as the scene rotates or the view changes.

## Putting It Together <a name="putting-it-together"></a>

- Full reference: `demos/render/src/bin/reflective_room.rs`.

## Exercises <a name="exercises"></a>

- Replace the cube with a sphere and observe differences in mirrored normals.
- Move the floor plane to `y = k` and update the mirror transform accordingly.
- Add a blend mode change on the floor to experiment with different reflection intensities.
- Switch stencil reference values to render multiple reflective regions on the floor.
- Re‑enable back‑face culling for the reflected draw and adjust front‑face winding to match the mirrored transform.
- Add a checkerboard texture to the floor and render the reflection beneath it using the same mask.
- Extend the example to toggle a mirrored XZ room (two planes) using different reference values.

## Changelog <a name="changelog"></a>

- 0.5.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.5.0 (2026-12-22): Share the perspective view across normal, reflected and floor models and align render toggles.
- 2026-02-05, 0.4.5: Update demo commands and reference paths for `demos/`.
- 2026-01-16, 0.4.3: Normalize event handler terminology.
- 2026-01-16, 0.4.2: Add `event_mask()` and `on_*_event` handler examples.
- 2026-01-07, 0.4.1: Remove stage usage from immediates API examples.
- 2026-01-05, 0.4.0: Update for wgpu v28; rename push constants to immediates; update struct references to `ImmediateData`.
- 2025-12-15, 0.3.0: Update builder API calls to use `ctx.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 2025-11-21, 0.2.2: Align tutorial with removal of the unmasked reflection debug toggle in the example and update metadata to the current engine workspace commit.
- 0.2.0 (2025‑11‑19): Updated for camera pitch, front‑face culling on reflection, lit translucent floor, unmasked reflection debug toggle, floor overlay toggle, and Metal portability note.
- 0.1.0 (2025‑11‑17): Initial draft aligned with `demos/render/src/bin/reflective_room.rs`, including stencil mask pass, reflected pipeline, and MSAA/depth toggles.
