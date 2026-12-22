---
title: "Physics 2D: Rigid Bodies (No Collisions)"
document_id: "physics-rigid-bodies-2d-no-collisions-2026-02-13"
status: "draft"
created: "2026-02-13T00:00:00Z"
last_updated: "2026-12-22T04:18:39Z"
version: "0.2.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "1a11b513c9dcd746086827cc7fc879f88457d415"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "physics", "2d", "rigid-bodies", "fixed-timestep", "uniform-buffers"]
---

## Overview <a name="overview"></a>

This tutorial builds a render demo that showcases 2D rigid bodies in
`PhysicsWorld2D`. The simulation does not define collision shapes, so bodies do
not collide. Instead, simple boundary rules clamp and bounce bodies within fixed world boundaries. The shared camera frames this
scene as the viewport changes size.

Reference implementation: `demos/physics/src/bin/physics_rigid_bodies_2d.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Add a Demo Binary Entry](#step-1)
  - [Step 2 — Define Shader and Uniform Contract](#step-2)
  - [Step 3 — Define Component State](#step-3)
  - [Step 4 — Create the Physics World and Bodies](#step-4)
  - [Step 5 — Build GPU Resources and Per-Body Uniform Buffers](#step-5)
  - [Step 6 — Implement Fixed-Timestep Stepping and Controls](#step-6)
  - [Step 7 — Write Uniforms and Render Bodies](#step-7)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Create three rigid body types:
  - Dynamic bodies (gravity, forces, impulses).
  - Kinematic body (user-provided velocity and rotation).
  - Static body (fixed reference).
- Step physics with a fixed timestep accumulator.
- Apply forces and impulses to dynamic bodies.
- Query position and rotation each frame and render via uniform buffers.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds: `cargo build --workspace`.
- The physics demo crate builds: `cargo build -p lambda-demos-physics`.

- Complete [Basic Triangle](../../rendering/basics/basic-triangle.md) for
  the shared camera and physical viewport setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- The demo MUST enable `lambda-rs` feature `physics-2d`.
- The update loop MUST step the simulation using a fixed timestep accumulator.
  Rationale: reduces variance across machines.
- The demo MUST NOT rely on collision shapes, collision detection, or collision
  response. Boundary behavior MUST be implemented in user code.
- Uniform structs in Rust MUST match shader uniform blocks in size and
  alignment.

## Data Flow <a name="data-flow"></a>

- Fixed ticks apply:
  - A constant wind force (dynamic bodies).
  - A pending impulse on input (dynamic bodies).
  - A kinematic rotation update and kinematic velocity (kinematic body).
  - One `PhysicsWorld2D::step()`.
  - Manual boundary bounce and clamp logic (dynamic and kinematic bodies).
- Each render frame queries rigid body transforms and writes them to per-body
  uniform buffers used by the vertex shader. The shared camera projects world
  positions to the viewport.

ASCII diagram

```
Variable frame time
  │
  ▼
Accumulator (seconds)
  │  while >= fixed_dt
  ▼
Fixed tick:
  ├─ apply_force / apply_impulse (dynamic)
  ├─ set_rotation (kinematic)
  ├─ PhysicsWorld2D::step()
  └─ boundary clamp + bounce (user code)
         │
         ▼
Per-frame:
  ├─ query body position/rotation
  ├─ write per-body uniforms
  ├─ prepare and bind one scene camera
  └─ draw the same quad mesh per body
```

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Add a Demo Binary Entry <a name="step-1"></a>

Add a new binary to the physics demos crate.

Update `demos/physics/Cargo.toml`:

```toml
[[bin]]
name = "physics_rigid_bodies_2d"
path = "src/bin/physics_rigid_bodies_2d.rs"
required-features = ["physics-2d"]
```

After this step, `cargo build -p lambda-demos-physics` SHOULD still succeed.

### Step 2 — Define Shader and Uniform Contract <a name="step-2"></a>

Define the object shader and the uniform layout. Rotate local quad vertices
by radians and translate them into world space using the object block at set 0,
binding 0. Apply the separate camera view-projection at set 1, binding 0.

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
  vec4 offset_rotation;
  vec4 tint;
} globals;

void main() {
  float radians = globals.offset_rotation.z;
  float cosine = cos(radians);
  float sine = sin(radians);

  mat2 rotation = mat2(
    cosine, -sine,
    sine, cosine
  );

  vec2 rotated = rotation * vertex_position.xy;
  vec2 translated = rotated + globals.offset_rotation.xy;

  gl_Position = camera.view_projection * vec4(translated, vertex_position.z, 1.0);
  frag_color = vertex_color * globals.tint.xyz;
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

Mirror the per-body block in Rust and make it suitable for typed uploads.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuadGlobalsUniform {
  pub offset_rotation: [f32; 4],
  pub tint: [f32; 4],
}

unsafe impl lambda::pod::PlainOldData for QuadGlobalsUniform {}

// -------------------------------- DEMO TYPES ---------------------------------
```

The rotation, position and tint vary per body, while the camera binding is
shared by all bodies in the scene.

### Step 3 — Define Component State <a name="step-3"></a>

Define the component’s simulation parameters, body handles, per-body render
records and shared camera state. The camera and surface size are rendering
state. Boundary positions, velocities and forces remain in world units.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    VirtualKey,
    WindowEvent,
  },
  physics::{
    PhysicsWorld2D,
    PhysicsWorld2DBuilder,
    RigidBody2D,
    RigidBody2DBuilder,
    RigidBodyType,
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

struct RenderBody {
  body: RigidBody2D,
  tint: [f32; 4],
  uniform_buffer: Buffer,
  bind_group_id: ResourceId,
}

pub struct RigidBodies2DDemo {
  physics_world: PhysicsWorld2D,
  physics_accumulator_seconds: f32,
  pending_impulse: bool,

  dynamic_light_body: RigidBody2D,
  dynamic_heavy_body: RigidBody2D,
  kinematic_body: RigidBody2D,
  static_body: RigidBody2D,

  floor_y: f32,
  ceiling_y: f32,
  left_wall_x: f32,
  right_wall_x: f32,
  restitution: f32,
  wind_force_x_newtons: f32,
  kinematic_rotation_radians: f32,

  vertex_shader: Shader,
  fragment_shader: Shader,
  mesh: Option<Mesh>,
  render_pipeline_id: Option<ResourceId>,
  render_pass_id: Option<ResourceId>,
  bodies: Vec<RenderBody>,

  /// Orthographic scene view shared by the entire pass.
  camera: Option<SceneCamera>,
  /// Current physical surface width, including zero during suspension.
  width: u32,
  /// Current physical surface height, including zero during suspension.
  height: u32,
}
```

The render record associates each body with a tint, uniform buffer and
bind group. All bodies reuse the same quad vertices. The component retains a single camera for the pass.

### Step 4 — Create the Physics World and Bodies <a name="step-4"></a>

Create two dynamic bodies with different masses, a kinematic body, and a
static reference. Store fixed manual boundary rules for this demo. Use the
physics builder and body builders in `Default`.

```rust
impl Default for RigidBodies2DDemo {
  fn default() -> Self {
    let mut physics_world = PhysicsWorld2DBuilder::new()
      .with_gravity(0.0, -1.6)
      .build()
      .expect("Failed to create PhysicsWorld2D");

    let dynamic_light_body = RigidBody2DBuilder::new(RigidBodyType::Dynamic)
      .with_position(-0.35, 0.75)
      .with_dynamic_mass_kg(0.5)
      .build(&mut physics_world)
      .expect("Failed to create dynamic body (light)");

    let dynamic_heavy_body = RigidBody2DBuilder::new(RigidBodyType::Dynamic)
      .with_position(0.35, 0.75)
      .with_dynamic_mass_kg(2.0)
      .build(&mut physics_world)
      .expect("Failed to create dynamic body (heavy)");

    let kinematic_body = RigidBody2DBuilder::new(RigidBodyType::Kinematic)
      .with_position(0.0, 0.15)
      .with_velocity(0.6, 0.0)
      .build(&mut physics_world)
      .expect("Failed to create kinematic body");

    let static_body = RigidBody2DBuilder::new(RigidBodyType::Static)
      .with_position(0.0, -0.75)
      .build(&mut physics_world)
      .expect("Failed to create static body");

    let mut shader_builder = ShaderBuilder::new();
    let vertex_shader = shader_builder.build(VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "physics-rigid-bodies-2d".to_string(),
    });
    let fragment_shader = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "physics-rigid-bodies-2d".to_string(),
    });

    return Self {
      physics_world,
      physics_accumulator_seconds: 0.0,
      pending_impulse: false,

      dynamic_light_body,
      dynamic_heavy_body,
      kinematic_body,
      static_body,

      floor_y: -0.75,
      ceiling_y: 0.9,
      left_wall_x: -0.85,
      right_wall_x: 0.85,
      restitution: 0.7,
      wind_force_x_newtons: 0.9,
      kinematic_rotation_radians: 0.0,

      vertex_shader,
      fragment_shader,
      mesh: None,
      render_pipeline_id: None,
      render_pass_id: None,
      bodies: Vec::new(),

      camera: None,
      width: 0,
      height: 0,
    };
  }
}
```

The physics scene starts without collision shapes. The camera is unset and
the surface dimensions remain zero until attachment. The manual boundaries
are world coordinates independent of the surface size.

### Step 5 — Build GPU Resources and Per-Body Uniform Buffers <a name="step-5"></a>

In `on_attach`, read the physical surface dimensions and create the shared
camera. Build the quad mesh and object layout at set 0. Allocate a uniform
buffer and bind group for each body, then create the pipeline with both
layouts in shader set order.

```rust
fn on_attach(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Result<ComponentResult, String> {
  (self.width, self.height) = render_context.surface_size();
  let camera = SceneCamera::new(render_context)?;
  let render_pass = RenderPassBuilder::new()
    .with_label("physics-rigid-bodies-2d-pass")
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
    );

  let quad_half_size = 0.07_f32;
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

  let mut bodies = Vec::new();
  let demo_bodies = [
    (self.dynamic_light_body, [0.9, 0.35, 0.25, 1.0]),
    (self.dynamic_heavy_body, [0.25, 0.6, 0.95, 1.0]),
    (self.kinematic_body, [0.25, 0.95, 0.45, 1.0]),
    (self.static_body, [0.7, 0.7, 0.7, 1.0]),
  ];

  for (body, tint) in demo_bodies {
    let position = body
      .position(&self.physics_world)
      .map_err(|error| error.to_string())?;
    let rotation = body
      .rotation(&self.physics_world)
      .map_err(|error| error.to_string())?;

    let initial_uniform = QuadGlobalsUniform {
      offset_rotation: [position[0], position[1], rotation, 0.0],
      tint,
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

    bodies.push(RenderBody {
      body,
      tint,
      uniform_buffer,
      bind_group_id: render_context.attach_bind_group(bind_group),
    });
  }

  let pipeline = RenderPipelineBuilder::new()
    .with_label("physics-rigid-bodies-2d-pipeline")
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
  self.bodies = bodies;

  return Ok(ComponentResult::Success);
}
```

Each body retains its own GPU uniform resources and tint. The same
camera layout at set 1 and vertex buffer are used for all body draws.

### Step 6 — Implement Fixed-Timestep Stepping and Controls <a name="step-6"></a>

Implement the boundary helpers from `impl RigidBodies2DDemo`:
`apply_wall_bounce`, `apply_floor_bounce`, `apply_ceiling_bounce`, and
`clamp_kinematic_within_walls`. Their implementation clamps world positions
and changes velocity according to the existing restitution and direction.
The boundary locations do not depend on the viewport. Use these helpers in
the fixed tick update.

```rust
fn on_update(
  &mut self,
  last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  self.physics_accumulator_seconds += last_frame.as_secs_f32();

  let timestep_seconds = self.physics_world.timestep_seconds();

  while self.physics_accumulator_seconds >= timestep_seconds {
    self
      .dynamic_light_body
      .apply_force(&mut self.physics_world, self.wind_force_x_newtons, 0.0)
      .map_err(|error| error.to_string())?;
    self
      .dynamic_heavy_body
      .apply_force(&mut self.physics_world, self.wind_force_x_newtons, 0.0)
      .map_err(|error| error.to_string())?;

    if self.pending_impulse {
      let impulse_y_newton_seconds = 1.6;
      self
        .dynamic_light_body
        .apply_impulse(&mut self.physics_world, 0.0, impulse_y_newton_seconds)
        .map_err(|error| error.to_string())?;
      self
        .dynamic_heavy_body
        .apply_impulse(&mut self.physics_world, 0.0, impulse_y_newton_seconds)
        .map_err(|error| error.to_string())?;
      self.pending_impulse = false;
    }

    self.kinematic_rotation_radians += timestep_seconds * 1.1;
    self
      .kinematic_body
      .set_rotation(&mut self.physics_world, self.kinematic_rotation_radians)
      .map_err(|error| error.to_string())?;

    self.physics_world.step();

    self.apply_floor_bounce(self.dynamic_light_body)?;
    self.apply_floor_bounce(self.dynamic_heavy_body)?;
    self.apply_ceiling_bounce(self.dynamic_light_body)?;
    self.apply_ceiling_bounce(self.dynamic_heavy_body)?;
    self.apply_wall_bounce(self.dynamic_light_body)?;
    self.apply_wall_bounce(self.dynamic_heavy_body)?;
    self.clamp_kinematic_within_walls()?;

    self.physics_accumulator_seconds -= timestep_seconds;
  }

  return Ok(ComponentResult::Success);
}
```

The dynamic bodies receive wind forces, respond to a pending impulse, and
bounce off manual boundaries. The kinematic body advances and rotates. The
static body stays fixed.

Subscribe to window and keyboard events. A Space press arms an impulse for
the next fixed update. On resize retain the physical dimensions.

```rust
fn event_mask(&self) -> EventMask {
  return EventMask::WINDOW | EventMask::KEYBOARD;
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

fn on_keyboard_event(&mut self, event: &Key) -> Result<(), String> {
  if let Key::Pressed { virtual_key, .. } = event {
    if virtual_key == &Some(VirtualKey::Space) {
      self.pending_impulse = true;
    }
  }

  return Ok(());
}
```

Neither callback changes world bounds. The next render prepares the camera
for the new physical viewport.

### Step 7 — Write Uniforms and Render Bodies <a name="step-7"></a>

Prepare the fitted camera for the full surface at set 1. Read each body’s
world transform, upload its object uniform, bind the camera once, then draw
each body with its own set 0 group.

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

  for body in self.bodies.iter() {
    let position = body
      .body
      .position(&self.physics_world)
      .expect("RigidBody2D position failed");
    let rotation = body
      .body
      .rotation(&self.physics_world)
      .expect("RigidBody2D rotation failed");

    let value = QuadGlobalsUniform {
      offset_rotation: [position[0], position[1], rotation, 0.0],
      tint: body.tint,
    };

    body
      .uniform_buffer
      .write_value(render_context.gpu(), 0, &value);
  }

  let render_pass = self.render_pass_id.expect("render pass missing");
  let render_pipeline =
    self.render_pipeline_id.expect("render pipeline missing");

  let mut commands = vec![
    RenderCommand::BeginRenderPass {
      render_pass,
      viewport,
    },
    RenderCommand::SetPipeline {
      pipeline: render_pipeline,
    },
    bind_camera,
    RenderCommand::BindVertexBuffer {
      pipeline: render_pipeline,
      buffer: 0,
    },
  ];

  for body in self.bodies.iter() {
    commands.push(RenderCommand::SetBindGroup {
      set: 0,
      group: body.bind_group_id,
      dynamic_offsets: Vec::new(),
    });
    commands.push(RenderCommand::Draw {
      vertices: 0..self.mesh.as_ref().unwrap().vertices().len() as u32,
      instances: 0..1,
    });
  }

  commands.push(RenderCommand::EndRenderPass);

  return commands;
}
```

The shader projects the translated and rotated local geometry. A suspended
or failed camera preparation skips the pass without changing the simulation.
The component can use the same camera after any usable resize.

Start the runtime with the reference entry point.

```rust
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("Physics: 2D Rigid Bodies")
    .with_renderer_configured_as(move |render_context_builder| {
      return render_context_builder.with_render_timeout(1_000_000_000);
    })
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(1200, 600)
        .with_name("Physics: 2D Rigid Bodies");
    })
    .with_component(move |runtime, demo: RigidBodies2DDemo| {
      return (runtime, demo);
    })
    .build();

  start_runtime(runtime);
}
```

The runtime connects this world and its rendering resources to the window.

## Validation <a name="validation"></a>

- Build: `cargo build -p lambda-demos-physics --bin physics_rigid_bodies_2d`
- Run: `cargo run -p lambda-demos-physics --bin physics_rigid_bodies_2d`
- Test: `cargo test -p lambda-demos-physics --bin physics_rigid_bodies_2d resized_view_preserves_body_motion_and_impulses`
- Expect two dynamic bodies to fall, drift and bounce as the kinematic body
  moves and rotates. The static body stays fixed. Press Space to apply an
  upward impulse to both dynamic bodies.
- Resize during motion to landscape and portrait, then minimize/restore.
  The shapes stay proportional, movement and impulses continue, and manual
  boundary coordinates stay fixed in world units.

## Notes <a name="notes"></a>

- This demo intentionally does not use collision shapes. Any “bouncing” behavior
  is implemented by clamping positions and mutating velocities in user code.
- `apply_force` and `apply_impulse` are intended for dynamic bodies. Calls on
  static or kinematic bodies SHOULD return an error.
- Fixed timestep stepping is implemented with an accumulator. The demo MUST NOT
  advance simulation directly from variable frame deltas.
- The rotation shown in the demo is explicitly set each tick. Angular dynamics
  are not required for this tutorial.

## Conclusion <a name="conclusion"></a>

This tutorial demonstrates how to create and step 2D rigid bodies using
`PhysicsWorld2D` and render them by writing per-body uniform buffers. The demo
uses dynamic, kinematic, and static bodies and applies forces and impulses to
validate basic rigid body integration without relying on collision shapes.

## Exercises <a name="exercises"></a>

- Add a configurable drag force that reduces dynamic body velocity over time.
- Replace constant wind with a time-varying sinusoidal force.
- Add a toggle key that enables or disables gravity at runtime.
- Render a simple velocity indicator (for example, a line in the direction of
  velocity) using additional geometry.
- Spawn N dynamic bodies at startup and randomize initial positions and masses.
- Apply a force proportional to body mass and observe acceleration differences.
- Extend the camera helper with a controllable world position and pan the view
  with arrow keys without moving bodies or changing boundary positions.

## Changelog <a name="changelog"></a>

- 0.2.0 (2026-12-22): Project rigid body world transforms through one shared camera and preserve manual boundaries.
- 0.1.0 (2026-02-13): Initial tutorial for `physics_rigid_bodies_2d`.
