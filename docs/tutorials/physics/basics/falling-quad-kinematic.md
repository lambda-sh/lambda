---
title: "Physics 2D: Falling Quad (Kinematic)"
document_id: "physics-falling-quad-kinematic-2026-02-07"
status: "draft"
created: "2026-02-07T00:00:00Z"
last_updated: "2026-12-30T03:51:34Z"
version: "0.2.2"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "68bcc827b264ba5ace9b5d24fb0f61c380618190"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "physics", "2d", "fixed-timestep", "uniform-buffers"]
---

## Overview <a name="overview"></a>

A quad that falls under gravity needs to update its position over time.
Using the time between individual rendered frames directly for simulation
can make motion vary with frame timing. The runtime can instead
schedule up to four fixed ticks per update for this component.

Build a falling quad by integrating velocity and position in world units and
passing the resulting height to the vertex shader through a uniform buffer.
The shared camera preserves the quad's proportions when the window resizes.
The demo advances an empty physics world on every tick and uses a numerical
bounce limit to demonstrate kinematics before introducing rigid bodies or
collision shapes.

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
- Opt in to fixed ticks and integrate a falling motion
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

The simulation must advance independently of the renderer. Accumulate elapsed
time, consume fixed ticks, and integrate the quad's height and velocity in
world units. Each draw reads the latest height and supplies it to the object
uniform while the camera supplies the projection for the physical viewport.

```
Variable frame duration → component clock
  → step empty PhysicsWorld2D → integrate velocity and position in world units
  → clamp at floor and bounce

on_render → prepare scene camera for physical viewport → write offset uniform
  → local quad + world offset → camera view-projection → clip space
```

A resized window affects the camera and viewport. The next fixed tick
continues using the same gravity, timestep, and bounce limit.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Create a Physics Demos Crate <a name="step-1"></a>

Physics demos use the engine's optional 2D physics feature. Grouping these
examples in a dedicated Cargo crate allows them to share that configuration
and be launched individually.

Use the existing `demos/physics/` crate, whose default features enable
`physics-2d`. The relevant manifest entries follow.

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

The root `Cargo.toml` includes the crate as a workspace member. The
falling quad also needs the same scene framing as earlier rendering
tutorials, so the physics crate exposes the shared camera helper in
`demos/physics/src/lib.rs`.

```rust
#[path = "../../shared/camera.rs"]
pub mod camera;
```

Both demo crates can now use the same view-fitting logic. Verify that
`cargo build -p lambda-demos-physics` succeeds before continuing.

### Step 2 — Runtime and Component Skeleton <a name="step-2"></a>

The quad needs to remember its position and velocity between physics ticks.
The renderer independently needs the physical dimensions, camera, and
GPU resource IDs for each draw. Store both sets of state so a window size
change can affect the view without changing the motion.

Create `demos/physics/src/bin/physics_falling_quad.rs`. Import the physics
and rendering APIs and the shared `SceneCamera` helper.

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

Initialize an empty physics world with gravity and set the quad's initial
center height to 0.8 world units. The constructor compiles the shaders from
Step 3 and leaves the camera and physical dimensions to be initialized when
the render context is available.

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

The runtime provides the callbacks that advance the simulation and render
its current state. The logical dimensions requested for the initial window
only affect the rendering setup.

### Step 3 — Shaders and Uniform Contract <a name="step-3"></a>

The geometry defines a quad centered at its local origin, but the simulation
needs to place it at a changing height. Supply that world-space translation
as an object uniform and apply it before projecting the result through the
camera.

Define inline shaders with the object offset at set 0, binding 0, and
the camera at set 1, binding 0.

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

To let Rust supply the offset to the vertex shader, define a uniform type
whose field layout mirrors the shader declaration.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuadGlobalsUniform {
  pub offset: [f32; 4],
}

unsafe impl lambda::pod::PlainOldData for QuadGlobalsUniform {}
```

The object uniform conveys the height calculated by the simulation.
The separate camera uniform converts the translated geometry into clip
space for the current physical viewport.

### Step 4 — Quad Mesh and Render Pipeline <a name="step-4"></a>

As the quad falls, its local square geometry remains constant. Create this
mesh once and use a uniform buffer to send the updated world height during
each draw. A second binding gives the shader access to the shared camera.

In `on_attach`, read the physical target size, create the camera, build the
centered quad mesh, and construct the object uniform and group at set 0.
When creating the pipeline, include the camera layout at set 1.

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

The component can now reuse the mesh, object uniform, and camera binding
throughout the simulation. This scene owns its camera, so its projection
can be controlled independently. Implement `on_detach` as a successful
no-op, as in the reference demo.

### Step 5 — Fixed-Timestep Update and Kinematics <a name="step-5"></a>

A slow frame can leave more work than the next frame can afford. Use the
[demo clock helper](../../../../demos/physics/src/lib.rs) to convert the
world's full timestep once. Return the clock from the component factory
after attachment. The ordinary update can succeed without moving the quad.

```rust
fn create_fixed_step_scheduler(
  &self,
) -> Result<Option<lambda::time::FixedStepScheduler>, String> {
  return lambda_demos_physics::fixed_step_scheduler(
    self.physics_world.timestep_seconds(),
  )
  .map(Some);
}

fn on_update(
  &mut self,
  _last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  return Ok(ComponentResult::Success);
}

fn on_fixed_update(
  &mut self,
  _interval: std::time::Duration,
) -> Result<(), String> {
  let timestep_seconds = self.physics_world.timestep_seconds();
  let gravity = self.physics_world.gravity();

  self.physics_world.step();

  self.quad_velocity_y += gravity[1] * timestep_seconds;
  self.quad_position_y += self.quad_velocity_y * timestep_seconds;

  if self.quad_position_y < self.floor_y {
    self.quad_position_y = self.floor_y;
    self.quad_velocity_y = -self.quad_velocity_y * self.restitution;
  }

  return Ok(());
}
```

Each tick advances the empty world and integrates motion with the world's
original floating-point timestep. The clock discards excess whole ticks
after four and saves the fraction. A short frame can leave the position
unchanged. Draw the latest position once after the update.

### Step 6 — Uniform Writes and Draw Commands <a name="step-6"></a>

The simulation has calculated the next height, but the GPU still needs to
receive that value before drawing. Write it to the object uniform so the
vertex shader can translate the quad from its local origin. Prepare the
shared camera for the physical viewport to make the resulting world
position visible.

Use the camera at set 1 and write the height to
`QuadGlobalsUniform.offset`. Skip the render pass when the viewport or
camera is unavailable.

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

The camera binding is shared for the pass and the object group at set 0
provides the current translation. As the fixed ticks update the height, the
shader projects that motion into the window.

### Step 7 — Resize Handling <a name="step-7"></a>

A resize can change the number of pixels used to represent a world unit,
but gravity and the bounce height describe the simulation itself. Record
the physical dimensions for the camera without modifying the physics state.

Subscribe to window events and store the reported dimensions, including
zero.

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

The next frame prepares a view for those dimensions while the quad continues
to fall and bounce within its existing world bounds. Camera preparation
suspends rendering on a zero-sized viewport.

## Validation <a name="validation"></a>

Observe the falling quad across window sizes to check that the camera changes
the view independently of the fixed-tick motion. The focused test verifies
the world-space bounce limit through resize. It also compares idle,
three-tick and stalled frames with direct steps. Twelve due ticks must
produce four steps and eight discarded intervals.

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
- The component MUST step its world only in `on_fixed_update`.

## Conclusion <a name="conclusion"></a>

The quad now follows fixed-timestep kinematics and displays its current
height through a uniform buffer. Stepping the world and integrating motion
remain independent of camera projection, so the same simulation behaves
consistently as the window changes shape.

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
- Exercise 6: Catch-up limit
  - Try a two-tick limit and compare dropped time after a stall.
- Exercise 7: Migration path
  - Replace the kinematic integration with a rigid body using the
    [Rigid Bodies](rigid-bodies-2d.md) tutorial.

## Changelog <a name="changelog"></a>

- 0.2.2 (2026-12-30) — Drive kinematics with a bounded component clock.
- 0.2.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.2.0 (2026-12-22): Render world-space kinematic motion through the shared camera and preserve the floor height on resize.
- 0.1.0 (2026-02-07): Initial draft aligned with
  `demos/physics/src/bin/physics_falling_quad.rs`.
