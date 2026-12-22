---
title: "Physics 2D: Collision Events"
document_id: "physics-collision-events-2d-2026-04-01"
status: "draft"
created: "2026-04-01T00:00:00Z"
last_updated: "2026-12-22T04:24:51Z"
version: "0.3.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "c4985cb0dcc0956078463b22a65db87aaecbe347"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "physics", "2d", "collision-events", "fixed-timestep"]
---

## Overview <a name="overview"></a>

This tutorial builds the `physics_collision_events_2d` demo that now exists in
`demos/physics/src/bin/physics_collision_events_2d.rs`. The finished example
creates a static floor and a dynamic ball, advances a 2D physics world on a
fixed timestep, drains `PhysicsWorld2D::collision_events()` after each step,
and changes the ball tint while contact with the floor is active.

The tutorial focuses on the gameplay-facing side of the API. The rendering
path uses a shared orthographic camera to make collision state visible
while preserving world coordinates and body proportions through resizes.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Register the Demo Binary](#step-1)
  - [Step 2 — Define Constants, Shaders, and Uniforms](#step-2)
  - [Step 3 — Add Render and Gameplay State](#step-3)
  - [Step 4 — Add Geometry and Event Helpers](#step-4)
  - [Step 5 — Build the Default Physics Scene](#step-5)
  - [Step 6 — Attach Resources and Process Events](#step-6)
  - [Step 7 — Render the Bodies and Start the Runtime](#step-7)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Build a dedicated 2D collision-events demo binary.
- Show a fixed-timestep update loop that drains collision events immediately
  after `PhysicsWorld2D::step()`.
- Demonstrate how to track contact state for one body pair without inferring it
  from transforms.
- Log representative `Started` contact data and handle `Ended` without contact
  payloads.
- Make the state transition visible by tinting the ball while floor contact is
  active.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds with `cargo build --workspace`.
- The demos crate is available as `lambda-demos-physics`.
- The `physics-2d` feature is enabled for the physics demos crate.
- You are comfortable reading a `Component` implementation and a small amount
  of render setup code.

- Complete [Basic Triangle](../../rendering/basics/basic-triangle.md) for
  the shared camera and physical viewport setup.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Register the Demo Binary <a name="step-1"></a>

Add a new binary entry to `demos/physics/Cargo.toml`. Keeping collision events
in a dedicated binary prevents the broader collider demo from becoming a second
physics tutorial with competing goals.

```toml
[[bin]]
name = "physics_collision_events_2d"
path = "src/bin/physics_collision_events_2d.rs"
required-features = ["physics-2d"]
```

This step gives Cargo a focused entry point for the tutorial. From this point
on, you can build and run the example independently from the other physics
demos.

### Step 2 — Define Constants, Shaders, and Uniforms <a name="step-2"></a>

Set up `physics_collision_events_2d.rs` with its imports, world constants,
window request, object uniform, and camera. The shader applies the per-body
rotation and translation in world coordinates, then the camera at set 1,
binding 0. Set 0, binding 0 stays dedicated to the body’s transform and tint.

```rust
use std::ops::Range;

use lambda::{
  component::Component,
  events::{
    EventMask,
    Key,
    VirtualKey,
    WindowEvent,
  },
  physics::{
    Collider2DBuilder,
    CollisionEvent,
    CollisionEventKind,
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

const WINDOW_WIDTH: u32 = 1200;
const WINDOW_HEIGHT: u32 = 600;

const FLOOR_HALF_WIDTH: f32 = 0.88;
const FLOOR_HALF_HEIGHT: f32 = 0.05;
const FLOOR_Y: f32 = -0.82;

const BALL_RADIUS: f32 = 0.08;
const BALL_START_Y: f32 = 0.42;
const BALL_LAUNCH_IMPULSE_Y: f32 = 1.45;

const VERTEX_SHADER_SOURCE: &str = r#"
#version 450
layout(set = 1, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout (location = 0) in vec3 vertex_position;
layout (location = 1) in vec3 vertex_normal;
layout (location = 2) in vec3 vertex_color;

layout (location = 0) out vec3 frag_color;

layout (set = 0, binding = 0) uniform ContactDemoGlobals {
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
```

The `ContactDemoUniform` mirrors the object block at set 0.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct ContactDemoUniform {
  offset_rotation: [f32; 4],
  tint: [f32; 4],
}

unsafe impl lambda::pod::PlainOldData for ContactDemoUniform {}
```

The shaders use the separate view-projection matrix to fit geometry to the
physical viewport while retaining simulation units and collision state.

### Step 3 — Add Render and Gameplay State <a name="step-3"></a>

Keep the floor and ball body handles and collision-derived state alongside the
per-body render records. The render records hold geometry ranges and GPU
resources; contact tint is derived when requested using the `tint` helper.

```rust
struct RenderBody {
  body: RigidBody2D,
  vertices: Range<u32>,
  uniform_buffer: Buffer,
  bind_group_id: ResourceId,
}

pub struct CollisionEvents2DDemo {
  physics_world: PhysicsWorld2D,
  physics_accumulator_seconds: f32,
  pending_launch_impulse: bool,

  ball_body: RigidBody2D,
  floor_body: RigidBody2D,
  ball_contact_active: bool,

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

`ball_contact_active` records the event transition. The `camera` field holds
the scene’s view independently of the physics state and the render records.

### Step 4 — Add Geometry and Event Helpers <a name="step-4"></a>

Implement helpers for the combined floor and ball geometry and collision
handling. The pair filter checks both event body orders. The tint helper uses
the floor’s fixed color and selects the ball’s color from `ball_contact_active`.
The event handler updates the gameplay state and logs transitions.

```rust
impl CollisionEvents2DDemo {
  fn push_vertex(mesh_builder: MeshBuilder, x: f32, y: f32) -> MeshBuilder {
    return mesh_builder.with_vertex(
      VertexBuilder::new()
        .with_position([x, y, 0.0])
        .with_normal([0.0, 0.0, 1.0])
        .with_color([1.0, 1.0, 1.0])
        .build(),
    );
  }

  fn append_rectangle(
    mesh_builder: MeshBuilder,
    vertex_count: &mut u32,
    half_width: f32,
    half_height: f32,
  ) -> (MeshBuilder, Range<u32>) {
    let start = *vertex_count;

    let left = -half_width;
    let right = half_width;
    let bottom = -half_height;
    let top = half_height;

    let mesh_builder = Self::push_vertex(mesh_builder, left, bottom);
    let mesh_builder = Self::push_vertex(mesh_builder, right, bottom);
    let mesh_builder = Self::push_vertex(mesh_builder, right, top);

    let mesh_builder = Self::push_vertex(mesh_builder, left, bottom);
    let mesh_builder = Self::push_vertex(mesh_builder, right, top);
    let mesh_builder = Self::push_vertex(mesh_builder, left, top);

    *vertex_count += 6;
    let end = *vertex_count;
    return (mesh_builder, start..end);
  }

  fn append_circle(
    mesh_builder: MeshBuilder,
    vertex_count: &mut u32,
    radius: f32,
    segments: u32,
  ) -> (MeshBuilder, Range<u32>) {
    let start = *vertex_count;
    let mut mesh_builder = mesh_builder;

    for index in 0..segments {
      let t0 = index as f32 / segments as f32;
      let t1 = (index + 1) as f32 / segments as f32;

      let angle0 = t0 * std::f32::consts::TAU;
      let angle1 = t1 * std::f32::consts::TAU;

      let x0 = angle0.cos() * radius;
      let y0 = angle0.sin() * radius;
      let x1 = angle1.cos() * radius;
      let y1 = angle1.sin() * radius;

      mesh_builder = Self::push_vertex(mesh_builder, 0.0, 0.0);
      mesh_builder = Self::push_vertex(mesh_builder, x0, y0);
      mesh_builder = Self::push_vertex(mesh_builder, x1, y1);
    }

    *vertex_count += 3 * segments;
    let end = *vertex_count;
    return (mesh_builder, start..end);
  }

  fn is_ball_floor_event(&self, event: CollisionEvent) -> bool {
    let is_direct_pair =
      event.body_a == self.ball_body && event.body_b == self.floor_body;
    let is_swapped_pair =
      event.body_a == self.floor_body && event.body_b == self.ball_body;
    return is_direct_pair || is_swapped_pair;
  }

  /// Chooses the color uploaded with the body's world transform.
  ///
  /// # Arguments
  /// - `body`: The floor or the ball in this simulation.
  ///
  /// # Returns
  /// A constant floor tint or the ball tint for the last contact event.
  fn tint(&self, body: RigidBody2D) -> [f32; 4] {
    if body == self.floor_body {
      return [0.22, 0.22, 0.24, 1.0];
    }
    if self.ball_contact_active {
      return [0.95, 0.28, 0.22, 1.0];
    }
    return [0.22, 0.55, 0.95, 1.0];
  }

  fn log_ball_floor_event(&mut self, event: CollisionEvent) {
    match event.kind {
      CollisionEventKind::Started => {
        self.ball_contact_active = true;

        match (event.contact_point, event.normal, event.penetration) {
          (Some(point), Some(normal), Some(penetration)) => {
            println!(
              "Collision Started: point=({:.3}, {:.3}) normal=({:.3}, {:.3}) penetration={:.4}",
              point[0],
              point[1],
              normal[0],
              normal[1],
              penetration,
            );
          }
          _ => {
            println!("Collision Started: contact data unavailable");
          }
        }
      }
      CollisionEventKind::Ended => {
        self.ball_contact_active = false;
        println!("Collision Ended: ball left the floor");
      }
    }

    return;
  }
}
```

The helper functions keep both shape construction and collision handling
clear. `tint(body)` provides the same color selection during attachment and
rendering.

### Step 5 — Build the Default Physics Scene <a name="step-5"></a>

Create a static floor and dynamic ball. Use their world positions and
collider dimensions to set up the physics world, then compile the shader
sources and initialize render resources and camera state.

```rust
impl Default for CollisionEvents2DDemo {
  fn default() -> Self {
    let mut physics_world = PhysicsWorld2DBuilder::new()
      .with_gravity(0.0, -3.2)
      .with_substeps(4)
      .build()
      .expect("Failed to create PhysicsWorld2D");

    let floor_body = RigidBody2DBuilder::new(RigidBodyType::Static)
      .with_position(0.0, FLOOR_Y)
      .build(&mut physics_world)
      .expect("Failed to create floor body");

    Collider2DBuilder::rectangle(FLOOR_HALF_WIDTH, FLOOR_HALF_HEIGHT)
      .with_density(0.0)
      .with_friction(0.8)
      .with_restitution(0.0)
      .build(&mut physics_world, floor_body)
      .expect("Failed to create floor collider");

    let ball_body = RigidBody2DBuilder::new(RigidBodyType::Dynamic)
      .with_position(0.0, BALL_START_Y)
      .build(&mut physics_world)
      .expect("Failed to create ball body");

    Collider2DBuilder::circle(BALL_RADIUS)
      .with_density(100.0)
      .with_friction(0.45)
      .with_restitution(0.0)
      .build(&mut physics_world, ball_body)
      .expect("Failed to create ball collider");

    let mut shader_builder = ShaderBuilder::new();
    let vertex_shader = shader_builder.build(VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "physics-collision-events-2d".to_string(),
    });
    let fragment_shader = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "physics-collision-events-2d".to_string(),
    });

    return Self {
      physics_world,
      physics_accumulator_seconds: 0.0,
      pending_launch_impulse: false,

      ball_body,
      floor_body,
      ball_contact_active: false,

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

The ball begins above the floor and will settle into contact. The initial
contact flag is false and the camera is initialized only when attaching GPU
resources.

### Step 6 — Attach Resources and Process Events <a name="step-6"></a>

Attach the render resources. Read the physical surface size, create a camera,
and build a combined mesh. The two render entries consist of a body handle
and its vertex range. Give each entry an object uniform and bind group, and
include both the body and camera layouts in the pipeline.

```rust
fn on_attach(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Result<ComponentResult, String> {
  println!(
    "Controls: wait for the ball to settle on the floor, then press Space to launch it."
  );

  (self.width, self.height) = render_context.surface_size();
  let camera = SceneCamera::new(render_context)?;
  let render_pass = RenderPassBuilder::new()
    .with_label("physics-collision-events-2d-pass")
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
    );

  let layout = BindGroupLayoutBuilder::new()
    .with_uniform(0, BindingVisibility::Vertex)
    .build(render_context.gpu());

  let attributes = vec![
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
  ];

  let mut mesh_builder =
    MeshBuilder::new().with_attributes(attributes.clone());
  let mut vertex_count = 0_u32;

  let (updated_mesh_builder, floor_vertices) = Self::append_rectangle(
    mesh_builder,
    &mut vertex_count,
    FLOOR_HALF_WIDTH,
    FLOOR_HALF_HEIGHT,
  );
  mesh_builder = updated_mesh_builder;

  let (updated_mesh_builder, ball_vertices) =
    Self::append_circle(mesh_builder, &mut vertex_count, BALL_RADIUS, 32);
  mesh_builder = updated_mesh_builder;

  let mesh = mesh_builder.build();

  let render_bodies = [
    (self.floor_body, floor_vertices),
    (self.ball_body, ball_vertices),
  ];

  let mut bodies = Vec::with_capacity(render_bodies.len());

  for (body, vertices) in render_bodies {
    let position = body
      .position(&self.physics_world)
      .map_err(|error| error.to_string())?;
    let rotation = body
      .rotation(&self.physics_world)
      .map_err(|error| error.to_string())?;

    let initial_uniform = ContactDemoUniform {
      offset_rotation: [position[0], position[1], rotation, 0.0],
      tint: self.tint(body),
    };

    let uniform_buffer = BufferBuilder::new()
      .with_length(std::mem::size_of::<ContactDemoUniform>())
      .with_usage(Usage::UNIFORM)
      .with_properties(Properties::CPU_VISIBLE)
      .with_label("collision-events-demo-globals")
      .build(render_context.gpu(), vec![initial_uniform])
      .map_err(|error| error.to_string())?;

    let bind_group = BindGroupBuilder::new()
      .with_layout(&layout)
      .with_uniform(0, &uniform_buffer, 0, None)
      .build(render_context.gpu());

    bodies.push(RenderBody {
      body,
      vertices,
      uniform_buffer,
      bind_group_id: render_context.attach_bind_group(bind_group),
    });
  }

  let pipeline = RenderPipelineBuilder::new()
    .with_label("physics-collision-events-2d-pipeline")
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

Initial per-body colors come from `tint(body)` and their transforms come from
physics. Rendering retains a single camera and per-body resources.

Subscribe to window and keyboard events. Only arm a launch on Space when the
ball is already touching the floor.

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
  let Key::Pressed { virtual_key, .. } = event else {
    return Ok(());
  };

  if virtual_key != &Some(VirtualKey::Space) {
    return Ok(());
  }

  if !self.ball_contact_active {
    println!("Space ignored: wait until the ball is resting on the floor");
    return Ok(());
  }

  self.pending_launch_impulse = true;
  return Ok(());
}
```

The resize updates physical dimensions and does not alter contact state.
Drive the physics and event handling from a fixed-step loop.

```rust
fn on_update(
  &mut self,
  last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  self.physics_accumulator_seconds += last_frame.as_secs_f32();

  let timestep_seconds = self.physics_world.timestep_seconds();

  while self.physics_accumulator_seconds >= timestep_seconds {
    if self.pending_launch_impulse {
      self
        .ball_body
        .set_velocity(&mut self.physics_world, 0.0, 0.0)
        .map_err(|error| error.to_string())?;
      self
        .ball_body
        .apply_impulse(&mut self.physics_world, 0.0, BALL_LAUNCH_IMPULSE_Y)
        .map_err(|error| error.to_string())?;
      self.pending_launch_impulse = false;
      println!("Launch impulse applied");
    }

    self.physics_world.step();

    for event in self.physics_world.collision_events() {
      if self.is_ball_floor_event(event) {
        self.log_ball_floor_event(event);
      }
    }

    self.physics_accumulator_seconds -= timestep_seconds;
  }

  return Ok(ComponentResult::Success);
}
```

Resetting velocity before the launch impulse makes the separation readable.
Drain collision events immediately after each world step and update contact
state before the next render.

### Step 7 — Render the Bodies and Start the Runtime <a name="step-7"></a>

Prepare the scene camera once using the physical viewport and camera set 1.
Write a fresh `ContactDemoUniform` for each body using its world position,
rotation and `tint(body.body)`. Bind the shared camera before the per-body
set 0 groups and vertex ranges.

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

    let uniform = ContactDemoUniform {
      offset_rotation: [position[0], position[1], rotation, 0.0],
      tint: self.tint(body.body),
    };

    body
      .uniform_buffer
      .write_value(render_context.gpu(), 0, &uniform);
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
      vertices: body.vertices.clone(),
      instances: 0..1,
    });
  }

  commands.push(RenderCommand::EndRenderPass);
  return commands;
}
```

The ball’s tint tracks collision events independently of viewport framing.
When the viewport is unusable, skip the render pass and preserve the current
simulation and contact state. Start the application runtime with the demo
component.

```rust
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("Physics: 2D Collision Events")
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(WINDOW_WIDTH, WINDOW_HEIGHT)
        .with_name("Physics: 2D Collision Events");
    })
    .with_component(move |runtime, demo: CollisionEvents2DDemo| {
      return (runtime, demo);
    })
    .build();

  start_runtime(runtime);
}
```

The application displays ball/floor geometry and emits the collision event
messages described in Validation.

## Validation <a name="validation"></a>

Build the demo:

```bash
cargo build -p lambda-demos-physics --bin physics_collision_events_2d
```

Run the demo:

```bash
cargo run -p lambda-demos-physics --bin physics_collision_events_2d
```

Expected behavior:

- The terminal prints the controls hint when the component attaches.
- The ball falls onto the floor under gravity and eventually turns orange-red.
- The first contact prints `Collision Started:` with point, normal, and
  penetration values when the backend provides them.
- Pressing `Space` before the ball settles prints
  `Space ignored: wait until the ball is resting on the floor`.
- Pressing `Space` after the ball settles prints `Launch impulse applied`.
- When the ball leaves the floor, the terminal prints
  `Collision Ended: ball left the floor`.
- When the ball lands again, a new `Collision Started:` line appears rather
  than one line every frame.
- Resize the window while contact or flight is active, then minimize and
  restore. The ball stays round, the floor proportional, and tint still
  tracks event transitions.
- Run `cargo test -p lambda-demos-physics --bin physics_collision_events_2d ball_tint_tracks_floor_contact_through_resize`.

## Notes <a name="notes"></a>

- The demo MUST drain `collision_events()` inside the fixed-update loop after
  `PhysicsWorld2D::step()`. Draining later makes the event timing harder to
  reason about.
- `CollisionEventKind::Started` SHOULD be treated as the place where contact
  data is available. The demo prints a fallback message if the payload is not
  present.
- `CollisionEventKind::Ended` MUST be handled without assuming a contact
  point, normal, or penetration value exists.
- The tutorial SHOULD keep the scene to one body pair. That makes event
  transitions easy to inspect while validating the API.
- The render path MAY stay minimal. The purpose of this demo is to show how
  gameplay code reacts to collision events, not to demonstrate advanced
  rendering patterns.

## Conclusion <a name="conclusion"></a>

You now have a complete collision-events reference demo that matches the code
checked into the repository. The example shows the intended pattern for
gameplay integration: use a fixed timestep, step the world, drain transition
events immediately, and derive simple game state from those transitions.

Because the scene stays small, the tutorial also serves as a clean starting
point for later experiments with multiple bodies, collision filters, and query
APIs.

## Exercises <a name="exercises"></a>

- Add a second ball and maintain separate contact state for each ball-floor
  pair.
- Add a wall collider and print separate messages for ball-wall contact.
- Replace the terminal logging with a small on-screen event history.
- Add a second collider to the ball body and confirm the demo still reacts to
  one body-pair event stream.
- Change the launch impulse based on how long the ball has been grounded.
- Extend the demo with a point query that highlights the ball when the mouse
  is over it. Use the camera that drew the scene to convert physical pointer
  coordinates to world coordinates before querying.

## Changelog <a name="changelog"></a>

- 0.3.0 (2026-12-22): Project collision geometry through the shared camera and derive tint from existing event state.
- 0.2.0 (2026-04-01): Rewrite the tutorial to match the implemented
  `physics_collision_events_2d` demo and document the real build sequence.
- 0.1.0 (2026-04-01): Initial tutorial for `physics_collision_events_2d`.
