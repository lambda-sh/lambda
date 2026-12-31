---
title: "Physics 2D: Rigid Bodies (No Collisions)"
document_id: "physics-rigid-bodies-2d-no-collisions-2026-02-13"
status: "draft"
created: "2026-02-13T00:00:00Z"
last_updated: "2026-12-30T03:52:09Z"
version: "0.2.2"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "66b793633872940ba5e880818ec7a084c179cd7e"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "physics", "2d", "rigid-bodies", "fixed-timestep", "uniform-buffers"]
---

## Overview <a name="overview"></a>

The falling quad calculates position and velocity explicitly. When a scene
contains several bodies, each may need a different mass, motion, and
response to forces. `PhysicsWorld2D` manages this rigid-body state and
integrates it on every fixed tick.

Create two dynamic bodies, a kinematic body, and a static reference.
Use manual world-space boundary rules to constrain motion while exploring
the body types without collision shapes. Render the bodies from their
simulation transforms through a shared camera so the world remains
consistent when the physical viewport changes.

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
- Step physics with a per-component clock.
- Apply forces and impulses to dynamic bodies.
- Query position and rotation each frame and render via uniform buffers.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds: `cargo build --workspace`.
- The physics demo crate builds: `cargo build -p lambda-demos-physics`.

- Complete [Basic Triangle](../../rendering/basics/basic-triangle.md) for
  the shared camera and physical viewport setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- The demo MUST enable `lambda-rs` feature `physics-2d`.
- The update loop MUST step the simulation using a per-component clock.
  Rationale: reduces variance across machines.
- The demo MUST NOT rely on collision shapes, collision detection, or collision
  response. Boundary behavior MUST be implemented in user code.
- Uniform structs in Rust MUST match shader uniform blocks in size and
  alignment.

## Data Flow <a name="data-flow"></a>

The simulation and rendering paths run at different rates. On each fixed
tick, apply wind and any pending impulse to the dynamic bodies, update the
kinematic rotation, step the world, and enforce the manual boundary rules.
During rendering, query the resulting body transforms and write them to
per-body uniforms. The camera projects the resulting world positions into
the physical viewport.

```
Variable frame time
  │
  ▼
Component clock
  │  zero to four due ticks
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

The same simulation can therefore be displayed through a different camera
viewport without modifying the forces, velocities, or world boundaries.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Add a Demo Binary Entry <a name="step-1"></a>

The falling quad and this rigid body example use different simulation
setups. Register a separate binary in `demos/physics/Cargo.toml` so each
can be built and run with its own entry point.

```toml
[[bin]]
name = "physics_rigid_bodies_2d"
path = "src/bin/physics_rigid_bodies_2d.rs"
required-features = ["physics-2d"]
```

The physics demo crate now exposes the rigid-body example independently.
Verify that `cargo build -p lambda-demos-physics` succeeds with its source
file in place.

### Step 2 — Define Shader and Uniform Contract <a name="step-2"></a>

Each body provides a position and rotation from the physics world. Although
the bodies can share local quad vertices, those vertices must be transformed
by the state of the current body before projection. The object shader also
needs a tint to distinguish the body types.

Define an object block at set 0, binding 0 for the translation, rotation
in radians, and color. Apply the camera's view-projection matrix from set 1,
binding 0 to the transformed world position.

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

The CPU will construct this object block for every body. Mirror the shader's
layout in Rust and make the record suitable for typed uploads.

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

Each body can now supply its own rotation, position, and tint through set 0,
while every draw uses the same camera binding at set 1.

### Step 3 — Define Component State <a name="step-3"></a>

A rigid-body handle identifies an object in the physics world, while the
renderer needs to know which uniform buffer and color to use for that object.
Associate these values in a render record so the draw can obtain the current
transform from the world.

Define the component's body handles, simulation parameters, per-body records,
and shared camera. Keep forces, velocities, and boundary positions in world
units and physical dimensions in rendering state.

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

Each record links a specific body to its tint, uniform buffer, and bind
group. All four body draws can reuse the quad vertices and shared camera.

### Step 4 — Create the Physics World and Bodies <a name="step-4"></a>

To observe the different body types, give the two dynamic bodies unequal
masses and controlled initial positions. Dynamic bodies respond to forces
and impulses, the kinematic body follows prescribed motion, and the static
body supplies a stationary reference.

Construct the world and bodies using the builders in `Default`. Set manual
floor, ceiling, and wall positions to establish fixed world boundaries for
the demonstration.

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

The physics world now contains bodies with different motion rules and no
collision shapes. Its boundary positions remain fixed world coordinates.
The camera is unset and physical dimensions remain zero until attachment.

### Step 5 — Build GPU Resources and Per-Body Uniform Buffers <a name="step-5"></a>

During a render frame, each body's position and rotation can differ. If all
draws read a single uniform buffer containing the latest transform, they
could read the same body state. Allocate one object uniform and bind group
per body so each draw has its own data.

In `on_attach`, read the physical dimensions, create the camera, and build
the shared quad mesh. Allocate the body resources with the set 0 object
layout and build the pipeline with that layout followed by the camera at
set 1.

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

Each body has independent uniform resources and a tint, while every
`Draw` shares the vertex buffer and camera. This lets the render callback
update all transforms before recording the scene.

### Step 6 — Implement Fixed-Timestep Stepping and Controls <a name="step-6"></a>

The world needs to demonstrate different motion types while keeping the
bodies inside readable boundaries. Because this example has no collision
shapes, enforce the floor, ceiling, and walls with explicit position clamps
and velocity changes.

Implement the helpers from `impl RigidBodies2DDemo`:
`apply_wall_bounce`, `apply_floor_bounce`, `apply_ceiling_bounce`, and
`clamp_kinematic_within_walls`. Apply the same wind force to the dynamic
bodies, consume a pending impulse if present, update the kinematic rotation,
step the world, and enforce the boundaries on each fixed tick.

Use the [shared helper](../../../../demos/physics/src/lib.rs) to schedule
the world's full timestep once the component attaches. Keep the wind
and boundary rules inside the fixed callback so they run for each tick.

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

  return Ok(());
}
```

The clock carries a fractional step and discards whole ticks beyond four.
A queued Space press survives an idle frame. Clearing it immediately after
both impulses prevents the remaining ticks from replaying the press.

The light and heavy bodies respond differently to the same force and
impulse because their masses differ. The kinematic body follows its
configured motion, and the static body remains fixed.

Input can arrive between physics ticks. Subscribe to window and keyboard
events and let Space arm an impulse for consumption during the next tick.
Retain the physical dimensions from resize events for the camera.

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

Keyboard input now affects simulation at a fixed-tick boundary. Resizing
only updates the dimensions used to prepare the view, leaving the manual
world boundaries and body states intact.

### Step 7 — Write Uniforms and Render Bodies <a name="step-7"></a>

The simulation holds each body's latest transform, but the GPU reads the
corresponding object uniform at draw time. Update every uniform from its
handle and prepare a camera for the current physical viewport so all bodies
share the same view.

Bind the camera once at set 1. Select each body's own set 0 group before
drawing its quad.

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

The shader rotates and translates the mesh to match the physics body,
then projects that world position through the camera. An unavailable camera
or empty viewport skips the render pass while the simulation state remains
available for subsequent updates.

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

The application can now display the different body types and expose their
motion through a window that can resize independently of the world.

## Validation <a name="validation"></a>

The focused test compares direct steps with the resized scene after idle,
multi-tick and stalled frames. It checks both velocities, the boundary
limits and the kinematic rotation.

Observe how the two masses respond to the same wind and impulse and how
the prescribed kinematic motion differs from the dynamic bodies. Resize
during motion to verify the bodies keep their world-space boundary rules.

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
- The component MUST update the world only in `on_fixed_update`.
- The rotation shown in the demo is explicitly set each tick. Angular dynamics
  are not required for this tutorial.

## Conclusion <a name="conclusion"></a>

The example uses rigid-body handles to apply forces, impulses, and
kinematic movement through `PhysicsWorld2D`. Each body's uniform carries its
current transform to the shader, with one shared camera for the scene.
Manual boundaries provide a controlled environment for learning these
motion types before introducing actual collision shapes and events.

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

- 0.2.2 (2026-12-30) — Schedule bounded world steps and preserve queued impulses.
- 0.2.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.2.0 (2026-12-22): Project rigid body world transforms through one shared camera and preserve manual boundaries.
- 0.1.0 (2026-02-13): Initial tutorial for `physics_rigid_bodies_2d`.
