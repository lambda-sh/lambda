---
title: "Physics 2D: Falling Quad (Kinematic)"
document_id: "physics-falling-quad-kinematic-2026-02-07"
status: "draft"
created: "2026-02-07T00:00:00Z"
last_updated: "2026-12-22T04:18:39Z"
version: "0.2.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "1a11b513c9dcd746086827cc7fc879f88457d415"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "physics", "2d", "fixed-timestep", "uniform-buffers"]
---

## Overview <a name="overview"></a>

This tutorial builds a minimal physics-enabled render demo that shows a single
2D quad falling under gravity using a fixed-timestep update loop. The quad’s
motion is integrated with simple kinematics and written to a uniform buffer as
a world-space offset applied before orthographic projection in the vertex
shader. A shared camera preserves the quad’s proportions across resizes.

The physics world is stepped each tick to validate fixed timestep and sub-step
behavior for an empty world. The demo does not define rigid bodies or collision
shapes.

Reference implementation: `demos/physics/src/bin/physics_falling_quad.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Create a Physics Demos Crate](#step-1)
  - [Step 2 — Runtime and Component Skeleton](#step-2)
  - [Step 3 — Shaders and Uniform Contract](#step-3)
  - [Step 4 — Quad Mesh and Render Pipeline](#step-4)
  - [Step 5 — Fixed-Timestep Update and Kinematics](#step-5)
  - [Step 6 — Uniform Writes and Draw Commands](#step-6)
  - [Step 7 — Resize Handling](#step-7)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Use the physics demo crate with physics enabled by default.
- Render a quad whose position is driven by a uniform offset.
- Implement a fixed-timestep accumulator loop and integrate a falling motion
  using configured gravity and timestep values.
- Step `PhysicsWorld2D` on each fixed tick and allow the world to exist without
  any bodies.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds: `cargo build --workspace`.
- A machine capable of running the render demos (a compatible graphics adapter
  is required).

- Complete [Basic Triangle](../../rendering/basics/basic-triangle.md) for
  the shared camera and physical viewport setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- The demo crate MUST enable `lambda-rs` feature `physics-2d` to access
  `PhysicsWorld2D`.
- The update loop MUST step the simulation using a fixed timestep, independent
  of the render frame rate. Rationale: reduces variance across machines.
- The uniform structure in Rust MUST match the shader uniform block in size and
  alignment.
- The physics world MUST be constructed via `PhysicsWorld2DBuilder`.

## Data Flow <a name="data-flow"></a>

```
Variable frame duration → fixed timestep accumulator
  → step empty PhysicsWorld2D → integrate velocity and position in world units
  → clamp at floor and bounce

on_render → prepare scene camera for physical viewport → write offset uniform
  → local quad + world offset → camera view-projection → clip space
```

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Create a Physics Demos Crate <a name="step-1"></a>

Use the existing `demos/physics/` crate in the workspace. It isolates
physics-oriented demos and enables `physics-2d` by default.

The relevant entries in `demos/physics/Cargo.toml` are:

```toml
[package]
name = "lambda-demos-physics"
version = "0.1.0"
edition = "2021"
publish = false

[dependencies]
lambda-rs = { path = "../../crates/lambda-rs" }
lambda-rs-logging = { path = "../../crates/lambda-rs-logging" }

[features]
default = ["physics-2d"]
physics-2d = ["lambda-rs/physics-2d"]

[[bin]]
name = "physics_falling_quad"
path = "src/bin/physics_falling_quad.rs"
required-features = ["physics-2d"]
```

The root `Cargo.toml` includes `demos/physics` in the workspace. The crate
also exports the shared camera helper in `demos/physics/src/lib.rs`:

```rust
#[path = "../../shared/camera.rs"]
pub mod camera;
```

This allows physics demos to share the fitted view with rendering demos.

After this step, `cargo build -p lambda-demos-physics` SHOULD succeed.

### Step 2 — Runtime and Component Skeleton <a name="step-2"></a>

Create `demos/physics/src/bin/physics_falling_quad.rs`. Import physics and
render APIs as well as the `SceneCamera` helper. Retain camera state and
physical dimensions separately from world state and accumulated time.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  physics::{
    PhysicsWorld2D,
    PhysicsWorld2DBuilder,
  },
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayoutBuilder,
      BindingVisibility,
    },
    buffer::{
      Buffer,
      BufferBuilder,
      Properties,
      Usage,
    },
    command::RenderCommand,
    mesh::{
      Mesh,
      MeshBuilder,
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
      VertexBuilder,
      VertexElement,
    },
    viewport::ViewportBuilder,
    ResourceId,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_physics::camera::SceneCamera;

pub struct FallingQuadDemo {
  physics_world: PhysicsWorld2D,
  physics_accumulator_seconds: f32,
  quad_position_y: f32,
  quad_velocity_y: f32,
  floor_y: f32,
  restitution: f32,

  vertex_shader: Shader,
  fragment_shader: Shader,
  mesh: Option<Mesh>,
  render_pipeline_id: Option<ResourceId>,
  render_pass_id: Option<ResourceId>,
  bind_group_id: Option<ResourceId>,
  uniform_buffer: Option<Buffer>,

  /// Orthographic scene view shared by the entire pass.
  camera: Option<SceneCamera>,
  /// Current physical surface width, including zero during suspension.
  width: u32,
  /// Current physical surface height, including zero during suspension.
  height: u32,
}

impl Default for FallingQuadDemo {
  fn default() -> Self {
    let physics_world = PhysicsWorld2DBuilder::new()
      .with_gravity(0.0, -1.5)
      .build()
      .expect("Failed to create PhysicsWorld2D");

    let mut shader_builder = ShaderBuilder::new();
    let vertex_shader = shader_builder.build(VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "physics-falling-quad".to_string(),
    });
    let fragment_shader = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "physics-falling-quad".to_string(),
    });

    return Self {
      physics_world,
      physics_accumulator_seconds: 0.0,
      quad_position_y: 0.8,
      quad_velocity_y: 0.0,
      floor_y: -0.8,
      restitution: 0.6,

      vertex_shader,
      fragment_shader,
      mesh: None,
      render_pipeline_id: None,
      render_pass_id: None,
      bind_group_id: None,
      uniform_buffer: None,
      camera: None,
      width: 0,
      height: 0,
    };
  }
}
```

Initialize the empty physics world with gravity and a center height of 0.8
world units. The default constructor compiles the shaders from Step 3.
Physical dimensions start at zero and the camera is created on attachment.

Register the component with the application runtime.

```rust
fn main() {
  let runtime =
    ApplicationRuntimeBuilder::new("Physics: Falling Quad (Kinematic)")
      .with_renderer_configured_as(move |render_context_builder| {
        return render_context_builder.with_render_timeout(1_000_000_000);
      })
      .with_window_configured_as(move |window_builder| {
        return window_builder
          .with_dimensions(1200, 600)
          .with_name("Physics Falling Quad");
      })
      .with_component(move |runtime, demo: FallingQuadDemo| {
        return (runtime, demo);
      })
      .build();

  start_runtime(runtime);
}
```

The runtime creates the window and calls the component hooks. World state
stays independent of the requested logical window dimensions.

### Step 3 — Shaders and Uniform Contract <a name="step-3"></a>

Define the inline vertex and fragment shader constants. The quad’s local
position is translated by the world-space offset in set 0, binding 0, then
projected through the camera uniform at set 1, binding 0.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450
layout(set = 1, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 vertex_normal;
layout (location = 2) in vec3 vertex_color;

layout (location = 0) out vec3 frag_color;

layout (set = 0, binding = 0) uniform QuadGlobals {
  vec4 offset;
} globals;

void main() {
  vec2 translated = vertex_position.xy + globals.offset.xy;
  gl_Position = camera.view_projection * vec4(translated, vertex_position.z, 1.0);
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
```

Mirror the object uniform in Rust.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuadGlobalsUniform {
  pub offset: [f32; 4],
}

unsafe impl lambda::pod::PlainOldData for QuadGlobalsUniform {}
```

The object uniform receives the simulated world offset. The shared camera
layout provides the separate view-projection matrix. Together they match the
shader interface.

### Step 4 — Quad Mesh and Render Pipeline <a name="step-4"></a>

Create a centered quad mesh with the reference vertex attributes in
`on_attach`. Initialize the camera from the physical target size. Build the
object uniform and bind group at set 0, and include the camera layout at set 1
when building the pipeline.

```rust
fn on_attach(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Result<ComponentResult, String> {
  (self.width, self.height) = render_context.surface_size();
  let camera = SceneCamera::new(render_context)?;
  let render_pass = RenderPassBuilder::new()
    .with_label("physics-falling-quad-pass")
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
    );

  let quad_half_size = 0.08_f32;
  let vertices = [
    VertexBuilder::new()
      .with_position([-quad_half_size, -quad_half_size, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([1.0, 0.3, 0.2])
      .build(),
    VertexBuilder::new()
      .with_position([quad_half_size, -quad_half_size, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([0.2, 1.0, 0.3])
      .build(),
    VertexBuilder::new()
      .with_position([quad_half_size, quad_half_size, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([0.2, 0.3, 1.0])
      .build(),
    VertexBuilder::new()
      .with_position([-quad_half_size, -quad_half_size, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([1.0, 0.3, 0.2])
      .build(),
    VertexBuilder::new()
      .with_position([quad_half_size, quad_half_size, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([0.2, 0.3, 1.0])
      .build(),
    VertexBuilder::new()
      .with_position([-quad_half_size, quad_half_size, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([1.0, 1.0, 0.2])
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

  let layout = BindGroupLayoutBuilder::new()
    .with_uniform(0, BindingVisibility::Vertex)
    .build(render_context.gpu());

  let initial_uniform = QuadGlobalsUniform {
    offset: [0.0, self.quad_position_y, 0.0, 0.0],
  };

  let uniform_buffer = BufferBuilder::new()
    .with_length(std::mem::size_of::<QuadGlobalsUniform>())
    .with_usage(Usage::UNIFORM)
    .with_properties(Properties::CPU_VISIBLE)
    .with_label("quad-globals")
    .build(render_context.gpu(), vec![initial_uniform])
    .map_err(|error| error.to_string())?;

  let bind_group = BindGroupBuilder::new()
    .with_layout(&layout)
    .with_uniform(0, &uniform_buffer, 0, None)
    .build(render_context.gpu());

  let pipeline = RenderPipelineBuilder::new()
    .with_label("physics-falling-quad-pipeline")
    .with_culling(CullingMode::None)
    .with_layouts(&[&layout, camera.layout()])
    .with_buffer(
      BufferBuilder::build_from_mesh(&mesh, render_context.gpu())
        .map_err(|error| error.to_string())?,
      mesh.attributes().to_vec(),
    )
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      &render_pass,
      &self.vertex_shader,
      Some(&self.fragment_shader),
    );

  self.camera = Some(camera);
  self.render_pass_id = Some(render_context.attach_render_pass(render_pass));
  self.render_pipeline_id = Some(render_context.attach_pipeline(pipeline));
  self.mesh = Some(mesh);
  self.uniform_buffer = Some(uniform_buffer);
  self.bind_group_id = Some(render_context.attach_bind_group(bind_group));

  return Ok(ComponentResult::Success);
}
```

The object uniform and camera binding are retained with the render resources.
The cameras of other components have no effect on this scene. Implement
`on_detach` as a successful no-op, as in the reference demo.

### Step 5 — Fixed-Timestep Update and Kinematics <a name="step-5"></a>

Use a fixed timestep from the physics world to step the empty world and
integrate velocity and position explicitly. Gravity and the manual bounce
limit are in world units.

```rust
fn on_update(
  &mut self,
  last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  self.physics_accumulator_seconds += last_frame.as_secs_f32();

  let timestep_seconds = self.physics_world.timestep_seconds();
  let gravity = self.physics_world.gravity();

  while self.physics_accumulator_seconds >= timestep_seconds {
    self.physics_world.step();

    self.quad_velocity_y += gravity[1] * timestep_seconds;
    self.quad_position_y += self.quad_velocity_y * timestep_seconds;

    if self.quad_position_y < self.floor_y {
      self.quad_position_y = self.floor_y;
      self.quad_velocity_y = -self.quad_velocity_y * self.restitution;
    }

    self.physics_accumulator_seconds -= timestep_seconds;
  }

  return Ok(ComponentResult::Success);
}
```

This motion is independent of render size and uses the configured timestep.
The floor is a numerical center-height limit, not a rendered object or a
collider in the physics world.

### Step 6 — Uniform Writes and Draw Commands <a name="step-6"></a>

Prepare the fitted scene camera at set 1 before updating the object uniform.
Store the current world-space height in `QuadGlobalsUniform.offset`. If the
viewport is empty or camera preparation fails, skip the render pass.

```rust
fn on_render(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Vec<RenderCommand> {
  let target = ViewportBuilder::new().build(self.width, self.height);
  let Some((viewport, bind_camera)) =
    self.camera.as_mut().and_then(|camera| {
      return camera.prepare(render_context, target, 1);
    })
  else {
    return Vec::new();
  };

  if let Some(ref uniform_buffer) = self.uniform_buffer {
    let value = QuadGlobalsUniform {
      offset: [0.0, self.quad_position_y, 0.0, 0.0],
    };
    uniform_buffer.write_value(render_context.gpu(), 0, &value);
  }

  let render_pass = self.render_pass_id.expect("render pass missing");
  let render_pipeline =
    self.render_pipeline_id.expect("render pipeline missing");
  let bind_group = self.bind_group_id.expect("bind group missing");

  return vec![
    RenderCommand::BeginRenderPass {
      render_pass,
      viewport,
    },
    RenderCommand::SetPipeline {
      pipeline: render_pipeline,
    },
    bind_camera,
    RenderCommand::SetBindGroup {
      set: 0,
      group: bind_group,
      dynamic_offsets: Vec::new(),
    },
    RenderCommand::BindVertexBuffer {
      pipeline: render_pipeline,
      buffer: 0,
    },
    RenderCommand::Draw {
      vertices: 0..self.mesh.as_ref().unwrap().vertices().len() as u32,
      instances: 0..1,
    },
    RenderCommand::EndRenderPass,
  ];
}
```

The render pass binds the camera once and the object group at set 0. The
quad’s translation follows the fixed tick state and the camera projects it
into the physical viewport. The shader applies both operations.

### Step 7 — Resize Handling <a name="step-7"></a>

Subscribe to window events and record the resized physical dimensions,
including zero.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW;
}

fn on_window_event(&mut self, event: &WindowEvent) -> Result<(), String> {
  match event {
    WindowEvent::Resize { width, height } => {
      self.width = *width;
      self.height = *height;
    }
    WindowEvent::Close => {}
  }

  return Ok(());
}
```

The next frame refits the camera and keeps the same world-space simulation
bounds. The camera suspends the render pass on a zero-sized viewport.

## Validation <a name="validation"></a>

- Build: `cargo build -p lambda-demos-physics --bin physics_falling_quad`
- Run: `cargo run -p lambda-demos-physics --bin physics_falling_quad`
- Test: `cargo test -p lambda-demos-physics --bin physics_falling_quad resize_preserves_floor_bounce`
- Expect a square falling under gravity and bouncing at center height −0.8
  world units. The floor is invisible. Resize the window to portrait and
  landscape while it moves, then minimize/restore. The square stays
  proportional and the bounce height and motion stay in world units.

## Notes <a name="notes"></a>

- Coordinate system: The demo treats world-space Y as up and integrates motion
  in world units. The camera projects into clip space for drawing. Gravity
  is chosen to keep motion readable.
- Backend: `PhysicsWorld2D` is enabled by `lambda-rs` feature `physics-2d`, which
  wires a platform backend (Rapier 0.32.0 in the current implementation).
- Empty world stepping: `PhysicsWorld2D::step()` advances the backend pipeline
  even with zero bodies and colliders. This validates fixed timestep and
  sub-step behavior without exposing rigid body APIs.
- Fixed timestep: The accumulator pattern SHOULD clamp extremely large frame
  deltas in production to avoid long catch-up loops.

## Conclusion <a name="conclusion"></a>

This tutorial used the physics demo crate to implement a falling
quad demo that uses a fixed-timestep accumulator loop. The implementation
constructed a `PhysicsWorld2D` via its builder, stepped the physics world each
tick, integrated kinematic motion using configured gravity and timestep values,
and rendered motion by writing a world-space uniform offset consumed by
the vertex shader and projected by the camera.

## Exercises <a name="exercises"></a>

- Exercise 1: Render a visible floor
  - Add a second, static quad or thin rectangle at `floor_y` and keep it fixed.
- Exercise 2: Visualize sub-steps
  - Add a second quad that uses a different sub-step count and compare motion.
- Exercise 3: Add horizontal drift
  - Integrate an X velocity and apply both components in the uniform offset.
- Exercise 4: Determinism check
  - Run the demo at different frame rates and verify the fixed tick path
    produces consistent motion.
- Exercise 5: Multiple quads
  - Render a grid of quads with different initial heights and velocities.
- Exercise 6: Accumulator clamping
  - Add a maximum catch-up time per frame and document the behavior trade-off.
- Exercise 7: Migration path
  - Replace the kinematic integration with a rigid body using the
    [Rigid Bodies](rigid-bodies-2d.md) tutorial.

## Changelog <a name="changelog"></a>

- 0.2.0 (2026-12-22): Render world-space kinematic motion through the shared camera and preserve the floor height on resize.
- 0.1.0 (2026-02-07): Initial draft aligned with
  `demos/physics/src/bin/physics_falling_quad.rs`.
