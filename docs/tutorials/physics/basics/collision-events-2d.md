---
title: "Physics 2D: Collision Events"
document_id: "physics-collision-events-2d-2026-04-01"
status: "draft"
created: "2026-04-01T00:00:00Z"
last_updated: "2026-12-30T03:53:09Z"
version: "0.3.2"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "ae989889328b72362575c9d6ec21b217b2a0cc29"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "physics", "2d", "collision-events", "fixed-timestep"]
---

## Overview <a name="overview"></a>

A game often needs to know when two bodies begin or end contact. Checking
their positions manually can miss the collision transitions produced by
the physics engine. `PhysicsWorld2D::collision_events()` provides those
transitions after stepping the world.

Build a scene with a static floor and a dynamic ball. Advance the simulation
on a fixed timestep, drain collision events after each step, and change the
ball's tint as it enters or leaves contact with the floor. Use a shared
orthographic camera so the ball's shape and the floor's dimensions remain
consistent as the window resizes.

Reference implementation: `demos/physics/src/bin/physics_collision_events_2d.rs`.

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
- Show a fixed callback that drains collision events immediately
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

The rigid-body tutorial explores motion using manual boundaries. This
example needs its own binary so actual collision shapes and event handling
can be developed and tested independently.

Register the collision-events binary in `demos/physics/Cargo.toml`.

```toml
[[bin]]
name = "physics_collision_events_2d"
path = "src/bin/physics_collision_events_2d.rs"
required-features = ["physics-2d"]
```

Cargo now has an entry point for building and running this example without
launching the other physics demos.

### Step 2 — Define Constants, Shaders, and Uniforms <a name="step-2"></a>

The floor and ball need geometry that matches their simulated shapes and
a color that reflects the current contact state. Each body's uniform must
carry its world transform and tint, while the scene camera projects both
bodies consistently through the current viewport.

Set up `physics_collision_events_2d.rs` with the imports, world constants,
window request, and shader sources. Keep the body transform and tint at
set 0, binding 0, and the camera's view-projection at set 1, binding 0.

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

The shader's per-body block determines the bytes expected for each object.
Mirror it with `ContactDemoUniform` so the application can upload values
derived from the simulation.

```rust
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct ContactDemoUniform {
  offset_rotation: [f32; 4],
  tint: [f32; 4],
}

unsafe impl lambda::pod::PlainOldData for ContactDemoUniform {}
```

The object uniform can change the ball's color and transform without
affecting the projection. The camera can change the view without affecting
the collision state or shape dimensions.

### Step 3 — Add Render and Gameplay State <a name="step-3"></a>

Collision events identify their participants by body handles. The application
must remember which handles belong to the floor and ball and retain whether
their contact is currently active. The renderer also needs a record
identifying each body's geometry range and GPU resources.

Store the physics handles, contact state, per-body render records, and
shared scene camera in the component.

```rust
struct RenderBody {
  body: RigidBody2D,
  vertices: Range<u32>,
  uniform_buffer: Buffer,
  bind_group_id: ResourceId,
}

pub struct CollisionEvents2DDemo {
  physics_world: PhysicsWorld2D,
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

`ball_contact_active` tracks the most recent collision transition. The
render records use that state through the `tint` helper, while the camera
tracks the projection independently.

### Step 4 — Add Geometry and Event Helpers <a name="step-4"></a>

The floor and ball have different shapes, so the shared vertex buffer must
contain separate vertex ranges for their rectangle and circle geometry.
Collision events can also report the two body handles in either order,
making it necessary to recognize both orderings of the ball-floor pair.

Implement helpers that append each shape, filter events for that pair,
update the active contact flag, and select the matching tint. Log the
transition and any contact details carried by the event.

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

The geometry helpers return the range for each shape. When a contact starts,
the event handler records the active state, and when it ends the flag is
cleared. Both attachment and rendering use `tint(body)` so the ball's
color follows that state consistently.

### Step 5 — Build the Default Physics Scene <a name="step-5"></a>

To observe contact events, the world needs collision shapes that can touch
and separate. Give the floor a static rectangle and the ball a dynamic
circle positioned above it. Gravity carries the ball toward the floor.

Build the bodies and colliders at their world positions and dimensions,
compile the shaders, and initialize the remaining component state.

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

The simulation begins with the ball separated from the floor, so the contact
flag is false. As it falls, the physics world can produce a collision-started
event. The render camera will be created later during attachment.

### Step 6 — Attach Resources and Process Events <a name="step-6"></a>

The renderer must make the simulated floor and ball visible while allowing
their transforms and colors to change independently. Construct a combined
mesh with one vertex range per body, and associate a separate object
uniform and group with each range.

In `on_attach`, read the physical dimensions, create the camera, build the
mesh, and configure the pipeline with the object and camera layouts in set
order.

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

The initial transforms come from the physics world and colors from
`tint(body)`. The two object groups and shared scene camera remain
available for rendering after attachment.

To observe the end of a collision, give the player a way to launch the ball
from the floor. Subscribe to window and keyboard events and arm a launch on
Space when the current contact flag is active.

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

A launch request now waits for a fixed simulation tick, while a resize only
records physical dimensions for the camera. Add one method to
`impl CollisionEvents2DDemo` so each step consumes its own transitions.

```rust
fn advance_step(&mut self) -> Result<(), String> {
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

  return Ok(());
}
```

One call now handles a launch, advances the world and reads every event.
Use the [shared helper](../../../../demos/physics/src/lib.rs) to build a
clock after attachment and call this method from the component's fixed
callback. A short frame leaves a launch pending. After a stall the clock
runs at most four callbacks, discards excess whole ticks and keeps the
fraction.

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
  return self.advance_step();
}
```

Resetting velocity before the launch impulse makes the ball separate
visibly from the floor. Drain the collision events immediately after each
world step and apply the ball-floor transitions to the contact flag. The
next render can then use the latest tint.

### Step 7 — Render the Bodies and Start the Runtime <a name="step-7"></a>

Collision state is useful to gameplay, but the player needs a way to observe
the transition. Render the ball using a tint derived from its current contact
flag and each body's current transform. The camera should provide the same
view to the floor and ball.

Prepare the camera for the physical viewport at set 1. For each body,
write its position, rotation, and `tint(body.body)` into its
`ContactDemoUniform`. Bind the shared camera once, then select each body's
set 0 group and vertex range when drawing.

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

Whenever contact changes, the next draw displays the corresponding ball
color. If camera preparation fails or the viewport is empty, the scene
skips rendering while the physics contact state remains available.

Start the runtime with the demo component so it can drive the simulation,
draw the bodies, and receive keyboard input.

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

The window now displays the floor and ball, and the logs report when their
contact starts or ends. The validation steps exercise these transitions.

## Validation <a name="validation"></a>

Use the ball's tint and the terminal's collision messages to connect visible
contact with event transitions. A launch from the floor creates separation,
allowing both the end of one contact and the start of the next to be
observed.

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
  The test compares event order with direct steps across a resize and a
  stall. Expect contact, separation and renewed contact from one launch.

## Notes <a name="notes"></a>

- The demo MUST drain `collision_events()` in `advance_step` after
  `PhysicsWorld2D::step()`. Draining later makes the event timing harder to
  reason about.
- `CollisionEventKind::Started` SHOULD be treated as the place where contact
  data is available. The demo prints a fallback message if the payload is not
  present.
- `CollisionEventKind::Ended` MUST be handled without assuming a contact
  point, normal, or penetration value exists.
- The tutorial SHOULD keep the scene to one body pair. That makes event
  transitions easy to inspect while validating the API.
- The render path MAY stay minimal to keep attention on how gameplay code
  reacts to collision events.

## Conclusion <a name="conclusion"></a>

The application now converts collision-started and collision-ended events
into visible gameplay state. Draining transitions after every fixed step
keeps that state synchronized with the simulation, and the uniform updates
display the latest tint alongside each body's transform. The same pattern
can support reactions to other body pairs as a scene grows.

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

- 0.3.2 (2026-12-30) — Drain contacts after every scheduled step and verify launch timing.
- 0.3.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.3.0 (2026-12-22): Project collision geometry through the shared camera and derive tint from existing event state.
- 0.2.0 (2026-04-01): Rewrite the tutorial to match the implemented
  `physics_collision_events_2d` demo and document the real build sequence.
- 0.1.0 (2026-04-01): Initial tutorial for `physics_collision_events_2d`.
