---
title: "Camera Interface and 2D Orthographic Camera"
document_id: "rendering-camera-2d-2026-12-20"
status: "living"
created: "2026-12-20T21:24:46Z"
last_updated: "2026-12-21T22:57:53Z"
version: "0.4.2"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "2b2d9858bd591e546478e2ddc7890ba7be81c7b5"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["spec", "rendering", "camera", "2d"]
---

# Camera Interface and 2D Orthographic Camera

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
    - [Camera binding](#camera-binding)
  - [Rendering and Picking](#rendering-and-picking)
  - [Behavior](#behavior)
    - [Pose and bounds](#pose-and-bounds)
    - [Update timing](#update-timing)
    - [Matrices](#matrices)
    - [Screen conversion](#screen-conversion)
    - [Checking the visible region](#checking-the-visible-region)
    - [Resize and reuse](#resize-and-reuse)
  - [Validation and Errors](#validation-and-errors)
  - [Cargo Features](#cargo-features)
  - [Environment Variables](#environment-variables)
- [Constraints and Rules](#constraints-and-rules)
- [Performance Considerations](#performance-considerations)
- [Requirements Checklist](#requirements-checklist)
- [Verification and Testing](#verification-and-testing)
  - [Automated checks](#automated-checks)
  - [Manual checks](#manual-checks)
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

`Camera2D` defines which part of a 2D world appears in a viewport.
Rendering and picking use that mapping in opposite directions. To draw a
sprite, the vertex shader transforms its corners from world space to clip
space. The graphics pipeline then places them in the viewport. When the
player clicks the sprite, the window reports a pixel position. The
application needs the corresponding world point to test against the
sprite's bounds.

At 32 pixels per world unit, panning the camera one unit right moves a
stationary sprite 32 pixels left. If picking still uses the previous
camera position, a click at the sprite's center maps to a point one
world unit to its left. `Camera2D` derives both directions from
the same camera state. The shared `Camera` trait also supports the
perspective views used in the demos. This covers the first part of
[issue #83](https://github.com/lambda-sh/lambda/issues/83).

## Scope

**Goals**

- Provide view, projection, and combined matrices for any camera.
- Provide a reusable vertex-stage camera uniform and bind group through
  `CameraBinding` for any implementation of `Camera`.
- Support an orthographic view with a configurable center, rotation, and
  world extent. Preserve square world units across viewport sizes.
- Convert between world points and physical cursor coordinates, including
  offset viewports. Demonstrate rendering and selection in one 2D scene.
- Verify the visible region against known world points and rendered
  geometry before and after camera changes.

**Non-goals**

- **Input controllers.** A controller translates gestures or keys into
  camera updates. An editor might drag the scene with the pointer while
  a game pans at a fixed speed as long as a key is held. Bindings,
  sensitivity, smoothing, and elapsed time depend on the application.
  Keeping these choices in the component lets scripts, animations, and
  input drive the same camera. The demo handles its own keys.
  [Issue #76](https://github.com/lambda-sh/lambda/issues/76) covers
  reusable orbit and fly controllers.
- **Scene culling.** Deciding which objects to omit from a draw requires
  their shapes, bounds, and transforms. The camera only knows the view.
  Applications can [check the visible region](#checking-the-visible-region)
  without a scene registry or a public culling API.
- **3D behavior.** A public 3D camera, look-at construction, orbit and fly
  movement, and the two-camera example in #83 belong to a later revision.
- **Render outcome reporting.** The runtime currently logs rendering
  errors without reporting a per-component submission outcome. General
  rendering feedback belongs to [issue #238](https://github.com/lambda-sh/lambda/issues/238).

Camera registration, automatic following, automatic revision-based
uniform synchronization ([#227](https://github.com/lambda-sh/lambda/issues/227)),
and changes to render commands also fall outside this revision. Scene
framing remains application policy until configurable scaling policies
are available ([#221](https://github.com/lambda-sh/lambda/issues/221)).

## Terminology

- **Pose** combines the camera's world position and orientation.
- **View space** measures points relative to the camera's axes and origin.
- **Orthographic projection** gives objects the same scale at every
  depth. A world unit spans the same number of pixels across the view.
- **Homogeneous coordinates** add a fourth component, `w`, to `(x, y, z)`.
  A point starts with `w = 1` so the matrix's translation column moves it.
  A direction starts with `w = 0` so translation has no effect.
- **Clip space** holds the vertex shader's output `(x, y, z, w)`. After
  clipping, dividing the first three components by `w` gives normalized
  device coordinates (NDC). A perspective projection makes `w` depend on
  depth, so more distant objects appear smaller after this division.
- **Screen point** means a continuous position in physical pixels from
  the render target's top-left corner. For a window this is the client area.
- **Picking** converts a screen point to world space for a hit test.

## Architecture Overview

The [camera module](../../../crates/lambda-rs/src/render/camera.rs)
provides a shared interface for rendering. The
[2D demo](../../../demos/render/src/bin/camera_2d.rs) uses `Camera2D`
both to project vertices and to convert the runtime's
[physical mouse coordinates](../runtime/input-mapping-and-mouse-coordinates.md#mouse-coordinates)
to world points. The [perspective demos](../../../demos/README.md#perspective-scenes)
use a [demo adapter](../../../demos/render/src/perspective.rs) around
the existing [scene math](../../../crates/lambda-rs/src/render/scene_math.rs)
helpers.

A component owns each `Camera2D` and supplies the render pass's
[`Viewport`](../../../crates/lambda-rs/src/render/viewport.rs). The camera
copies its values so matrix reads and picking use the same rectangle
between updates. A component can keep a second camera for a minimap or
another target. The application chooses which camera handles a click.

```text
component pose + zoom + viewport
              |
           Camera2D
              +-- Camera methods --> view-projection --> CameraBinding
                                                             |
                                                      uniform --> shader
              +-- screen_to_world(mouse position) --> world point --> hit test
```

`lambda-rs` owns the camera math in `lambda::render::camera`. It uses
ordinary arrays and borrows no window, device, or render context. The
[`CameraBinding`](../../../crates/lambda-rs/src/render/camera/binding.rs)
owns the reusable vertex uniform and its layout. The render context owns
the registered bind group. Applications select a camera, upload the
matrix when the view changes, then bind the result in the scene pass.
This puts the common GPU setup in the engine while leaving framing,
viewport selection, and update scheduling to the component. The
existing encoder and `lambda-rs-platform` apply the viewport and submit
draws through existing buffer and bind group APIs.

The shared interface describes what a renderer reads. A future `Camera3D`
can supply an inverse 3D pose and a perspective projection with the same
matrix order and depth range. It can define its own construction,
movement, and picking API. A pixel determines a point on the 2D plane,
but a perspective view needs a depth or a ray intersection to identify
a unique world point. The trait MUST remain independent of point
dimension, projection type, and controller policy.

## Design

### API Surface

The public trait MUST support both generic callers and `&dyn Camera`.
The view matrix locates the world relative to the camera. The projection
maps that view into clip space. The viewport places the image in the
target. All three MUST describe the same camera state. For example,
reusing a projection computed for an 800-pixel width in a 1,600-pixel
viewport doubles horizontal distances on screen. Picking with the new
width and the original zoom would then miss the rendered positions.

Each matrix method returns a 64-byte value. This lets the caller keep
the transform used for a draw, transpose it for upload, or compose it
with a model matrix without borrowing the camera across an update.
It also lets a camera compute a matrix on demand without storing it just
to return a reference. `viewport()` borrows the stored rectangle. Clone
it when recording a render command that needs to own it.

Every implementation MUST use row-indexed arrays and column vectors.
In `projection * view * p`, the rightmost operation first expresses
world point `p` in camera coordinates. Projection then scales those
coordinates into clip space. Reversing the order would apply a translation
in world units to an already projected point. A cached product MUST
preserve the same order and give the same result as the two operations.

The combined matrix MUST produce homogeneous clip coordinates. The GPU
needs `w` to clip primitives before dividing. A CPU caller projecting a
point divides by that point's `w` when it is nonzero. This division
depends on the transformed point, so a single cached matrix cannot
perform it for a perspective view. Visible NDC X and Y lie in `[-1, 1]`
with positive Y up and depth in `[0, 1]`.

```rust
use crate::{
  math::matrix::Matrix,
  render::viewport::Viewport,
};

pub trait Camera {
  fn viewport(&self) -> &Viewport;
  fn view_matrix(&self) -> [[f32; 4]; 4];
  fn projection_matrix(&self) -> [[f32; 4]; 4];

  fn view_projection_matrix(&self) -> [[f32; 4]; 4] {
    return self.projection_matrix().multiply(&self.view_matrix());
  }
}
```

The following signatures describe the concrete API. Both types keep
their fields private. `Camera2D` implements `Camera`. Requiring a viewport
at construction makes the first projection well-defined and keeps all
matrix reads infallible.

```rust
impl Camera2DBuilder {
  pub fn new() -> Self;
  pub fn with_position(self, x: f32, y: f32) -> Self;
  pub fn with_rotation_in_turns(self, turns: f32) -> Self;
  pub fn with_zoom(self, zoom: f32) -> Self;
  pub fn build(self, viewport: &Viewport) -> Result<Camera2D, Camera2DError>;
}

impl Camera2D {
  pub fn position(&self) -> [f32; 2];
  pub fn rotation_in_turns(&self) -> f32;
  pub fn zoom(&self) -> f32;

  pub fn set_position(&mut self, x: f32, y: f32) -> Result<(), Camera2DError>;
  pub fn set_rotation_in_turns(&mut self, turns: f32)
    -> Result<(), Camera2DError>;
  pub fn set_zoom(&mut self, zoom: f32) -> Result<(), Camera2DError>;
  pub fn set_viewport(&mut self, viewport: &Viewport)
    -> Result<(), Camera2DError>;

  pub fn world_to_screen(&self, world: [f32; 2])
    -> Result<[f64; 2], Camera2DError>;
  pub fn screen_to_world(&self, screen: [f64; 2])
    -> Result<[f32; 2], Camera2DError>;
}
```

#### Camera binding

`CameraBinding` is available in `lambda::render::camera`.

```rust
impl CameraBinding {
  pub fn new(context: &mut RenderContext) -> Result<Self, &'static str>;
  pub fn layout(&self) -> &BindGroupLayout;
  pub fn upload<C: Camera + ?Sized>(
    &self, context: &RenderContext, camera: &C,
  ) -> Result<(), &'static str>;
  pub fn bind(&self, set: u32) -> RenderCommand;
}
```

- `new` MUST create one CPU-visible 64-byte uniform initialized to zero,
  a vertex-stage layout with a single non-dynamic uniform at binding
  zero, and a bind group registered with the supplied render context.
  The application MUST upload a valid view before drawing.
- `layout` borrows that layout for pipeline construction. `bind(set)`
  returns a `SetBindGroup` command with an empty dynamic offset list.
  The caller MUST record it inside a pass after setting a compatible
  pipeline whose group at that set index uses the layout.
- `upload` MUST read the combined camera matrix once, transpose it
  to column-major shader layout, and write it at byte offset zero.
  Each upload uses the existing buffer. `CameraBinding` works with any
  concrete or borrowed trait-object camera.
- Use the same render context for creation, upload, pipeline creation,
  and command submission. The registered group remains owned by the
  render context for its lifetime. Dropping the binding releases its
  own buffer and layout references.
- Upload before submitting the draws that use the view. The queue
  write updates the referenced uniform rather than a copy in each
  command. If two views require different matrices in one submission,
  use separate bindings so the last upload cannot overwrite the first
  view's data. The application determines when a new upload is needed.

### Rendering and Picking

The vertex shader declares the uniform using the set selected for the
pipeline and binding zero.

```glsl
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

// In the vertex shader's main function:
gl_Position = camera.view_projection * vec4(world_position, 0.0, 1.0);
```

The component uses the same camera's viewport for the render pass and
the world-to-screen and screen-to-world calculations.

```rust
use lambda::{
  events::Mouse,
  render::{
    camera::{Camera, Camera2D, Camera2DBuilder, Camera2DError, CameraBinding},
    command::RenderCommand,
    pipeline::RenderPipelineBuilder,
    viewport::ViewportBuilder,
    RenderContext, ResourceId,
  },
};

fn scene_camera(context: &RenderContext) -> Result<Camera2D, Camera2DError> {
  let (width, height) = context.surface_size();
  let viewport = ViewportBuilder::new().build(width, height);

  return Camera2DBuilder::new()
    .with_position(10.0, 5.0)
    .with_zoom(32.0)
    .build(&viewport);
}

fn scene_binding(context: &mut RenderContext) -> Result<CameraBinding, &'static str> {
  let binding = CameraBinding::new(context)?;
  // Add scene shaders and other pipeline resources as needed.
  let _pipeline = RenderPipelineBuilder::new().with_layouts(&[binding.layout()]);
  return Ok(binding);
}

fn draw<C: Camera + ?Sized>(
  camera: &C,
  context: &RenderContext,
  binding: &CameraBinding,
  render_pass: ResourceId,
  pipeline: ResourceId,
) -> Result<Vec<RenderCommand>, &'static str> {
  binding.upload(context, camera)?;
  return Ok(vec![
    RenderCommand::BeginRenderPass {
      render_pass,
      viewport: camera.viewport().clone(),
    },
    RenderCommand::SetPipeline { pipeline },
    binding.bind(0),
    RenderCommand::Draw { vertices: 0..3, instances: 0..1 },
    RenderCommand::EndRenderPass,
  ]);
}

fn press_position(
  camera: &Camera2D,
  event: &Mouse,
) -> Result<Option<[f32; 2]>, Camera2DError> {
  if let Mouse::Pressed { x, y, .. } = event {
    return camera.screen_to_world([*x, *y]).map(Some);
  }

  return Ok(None);
}
```

The component coordinates input and rendering in three steps.

1. Return `EventMask::MOUSE | EventMask::WINDOW` from `event_mask`.
   The runtime filters callbacks by subscription. Mouse events supply
   the click position and window events supply the new viewport size
   after a resize.
2. Call `press_position` for each press in `on_mouse_event` using the view
   that drew the scene. Two presses before one update can have different
   positions. Convert each before moving the camera in `on_update` so
   the next pan cannot change which world point the player clicked.
   Store the world point for a marker, or store the selected object's
   handle if the marker should follow a moving object.
3. In `on_render`, call `binding.upload` for the updated view and use its
   viewport for the draw. Retain a camera snapshot for picking against
   the rendered image. The demo advances this snapshot when the upload
   succeeds, subject to the [render outcome limitation](#update-timing).

The application owns the hit test. With `lambda-rs/physics-2d` enabled,
it can pass the world point to
[`PhysicsWorld2D::query_point`](../physics/collision-queries-and-events-2d.md)
when the colliders and sprites share a coordinate system.

### Behavior

#### Pose and bounds

`Camera2DBuilder::new()` and `Camera2DBuilder::default()` start at the
world origin `[0.0, 0.0]` with zero rotation and zoom `1.0`. The last
value supplied for each field wins. Getters return the supplied values.

- Position is the world point at the viewport center. World X increases
  rightward and world Y upward at zero rotation. Centering the view keeps
  this point fixed on screen as zoom changes.
- Positive camera rotation is counterclockwise about +Z in a right-handed
  world. One turn is a full revolution, matching `scene_math`. Accept
  negative and multi-turn angles so callers can accumulate motion in
  either direction. Reduce the angle modulo one turn before evaluating
  trigonometric functions to keep their arguments small.
- Zoom is physical pixels per world unit along both camera axes.
  For width `W`, height `H`, and zoom `k`, the visible view-space bounds
  are `[-W/(2k), W/(2k)]` and `[-H/(2k), H/(2k)]`. For a desired world
  width, set zoom to `W / desired_width`. Doubling zoom halves both spans.

#### Update timing

A setter MUST commit its change before returning `Ok(())`. Subsequent
getters, matrix calls, and point conversions on that camera immediately
use the new state, even within the same callback. For example, after
`set_zoom(2.0)` a point one unit to the right of an unrotated camera
projects two pixels right of center. The caller can pick against the
new view immediately, with no frame boundary or explicit refresh.

An implementation can recompute matrices during a setter or invalidate
cached values and rebuild them on demand. Both strategies MUST give the
same observable result. Deferring changes until a frame boundary would
make picking depend on runtime scheduling. Previously returned matrices
and uploaded uniforms keep their old values until the caller replaces
them. A subsequent successful draw reflects the updated transform.

The interactive demo tracks the last uploaded and pending views. During
a pose or zoom edit, an upload failure preserves the previous picking
snapshot. A resize invalidates picking until its replacement upload
succeeds. However,
`RenderContext::render` executes the returned commands after
`on_render` and currently logs failures without reporting an outcome
to the component. A successful upload followed by a failed or skipped
surface frame can leave the previous image visible while the picking
snapshot contains the new view. Correct synchronization across such
failures requires the general runtime feedback tracked in
[#238](https://github.com/lambda-sh/lambda/issues/238). The current
demo verifies alignment during successful rendering and upload failure
recovery.

#### Matrices

The model matrix places a vertex in the world. The view matrix measures
its displacement from the camera along the camera's axes. Projection
expresses those distances as fractions of the visible half-width and
half-height.

For camera center `(a, b)` and angle `t` in turns, let `c = cos(2πt)`
and `s = sin(2πt)`. With viewport width `W`, height `H`, and zoom `k`,
`Camera2D` MUST produce the following matrices.

```text
view = inverse rotation * inverse translation

    [  c   s   0   -c*a - s*b ]                 [ 2*k/W   0     0   0 ]
    [ -s   c   0    s*a - c*b ]    projection = [   0   2*k/H   0   0 ]
    [  0   0   1        0     ]                 [   0     0     1   0 ]
    [  0   0   0        1     ]                 [   0     0     0   1 ]

clip = projection * view * model * local_position
```

**View.** Subtracting `(a, b)` makes the camera center the origin. The
camera's right axis is `(c, s)` and its up axis is `(-s, c)`. Taking the
dot product of the displacement with each axis measures the horizontal
and vertical distances the viewer sees. This is the inverse rotation.
Expanding `c*(x-a) + s*(y-b)` gives the first row's translation term
`-c*a - s*b`. The second row follows from the up axis. Translating first
keeps the camera center fixed under rotation. Reuse
`scene_math::compute_view_matrix([a, b, 0.0])` for that translation and
`Matrix::multiply` for composition.

**Projection.** At the right edge the horizontal distance is `W/(2k)`
world units. Its NDC coordinate must be `+1`, so the first row scales
by the reciprocal, `2k/W`. The left edge maps to `-1`. The second row
uses `2k/H` by the same argument. The viewport maps each NDC unit to
half the corresponding pixel dimension, so one world unit spans `k`
pixels on either axis even in a wide window.

**Depth.** A 2D point enters as `[x, y, 0, 1]`. The final two rows
preserve layer depth and `w`, so X and Y are independent of depth.
Callers can supply a layer in `[0, 1]` without changing the projected
size. The viewport maps that layer to its depth range. Applying the
perspective helper's additional depth conversion would incorrectly move
layer zero to `0.5`.

#### Screen conversion

The viewport maps NDC `(0, 0)` to its physical center
`(u, v) = (viewport.x + W/2, viewport.y + H/2)`. Its top-left corner
corresponds to NDC `(-1, +1)`. Moving up increases world Y at zero
rotation and decreases screen Y. This accounts for the minus sign in
`v - k*vertical`. The viewport origin enters only here because the render
pass already applies it when placing vertices.

For `world_to_screen`, substitute the projection into the viewport
mapping. The horizontal offset `(W/2) * (2k/W) * horizontal` simplifies
to `k*horizontal`. The same cancellation applies vertically. For
`screen_to_world`, reverse the steps. Subtract the viewport center, undo
the Y reversal and zoom, then travel along the camera's right and up
axes from its world position. The axes are perpendicular unit vectors,
so their weighted sum reconstructs the original displacement.

```text
world_to_screen(x, y)
  horizontal =  c*(x - a) + s*(y - b)
  vertical   = -s*(x - a) + c*(y - b)
  screen     = (u + k*horizontal, v - k*vertical)

screen_to_world(screen_x, screen_y)
  horizontal = (screen_x - u)/k
  vertical   = (v - screen_y)/k
  world      = (a + c*horizontal - s*vertical, b + s*horizontal + c*vertical)
```

Consider an 800 by 600 viewport starting at `(100, 50)`. Its center is
`(500, 350)`. At zero rotation, an object at `(11, 6)` lies one unit
right and one unit above a camera at `(10, 5)`. Zoom 32 places the
object at `(532, 318)`. A click there gives offsets `(32, -32)` pixels.
Reversing Y and dividing by 32 recovers `(1, 1)`. Adding the camera
position gives the object's world point `(11, 6)`.

| Camera turns | World point | Screen point |
| ------------ | ----------- | ------------ |
| 0            | (10, 5)     | (500, 350)   |
| 0            | (11, 6)     | (532, 318)   |
| 0.25         | (11, 5)     | (500, 382)   |
| 0.25         | (10, 6)     | (532, 350)   |

Both methods MUST preserve fractional positions and extrapolate outside
the viewport. They MUST NOT clamp, round to pixel centers, or apply a
display scale factor.

- **Precision.** Widen inputs to `f64` before subtracting coordinates,
  computing half-extents, or applying zoom. This preserves the runtime's
  fractional mouse samples and avoids premature rounding when subtracting
  a large viewport origin. Narrow only the final world result to `f32`
  to match scene vertices and 2D physics positions.
- **Pixel coordinates.** A full target spans edges `(0, 0)` to `(W, H)`.
  An 801-pixel width has center `400.5`. Rounding to pixels would move
  the center and make distinct clicks indistinguishable. Mouse positions
  and viewport sizes already use physical pixels, so applying the display
  scale again would move picks on high-density displays.
- **Outside points.** Extrapolate beyond the viewport so a drag can
  continue past its edge. Clamping would map every point on the same
  outward horizontal or vertical line to one edge position, losing the
  distance the pointer traveled.
- **Target selection.** The application chooses the view under the
  cursor because it knows the stacking order. If an offscreen texture
  appears scaled or offset in the window, first map the cursor into
  texture pixels. The camera knows only its target's viewport.

#### Checking the visible region

For a point on the 2D plane, `world_to_screen` and the viewport give a
direct framing check. The camera center MUST map to the viewport center.
The left and right view boundaries MUST map to `viewport.x` and
`viewport.x + W`, even after rotation. The top and bottom boundaries
likewise map to `viewport.y` and `viewport.y + H`. For pointer routing,
include the left and top edges and exclude the right and bottom edges
so adjacent viewports never claim the same boundary click.

A sprite can straddle a boundary even when its center lies outside.
In the example above, the right edge is at `x = 900`. A sprite extending
from `x = 895` to `x = 915` still has five pixels of width inside the view.
Checking its center alone would discard that strip. Verify the projected
corners and the rendered strip. Scissors, depth tests, and other objects
can still hide geometry inside the view, so the native check uses an
unobstructed sprite and a scissor matching the viewport.

#### Resize and reuse

`build` and `set_viewport` copy the full rectangle and depth range.
Editing the source viewport afterward MUST have no effect. Moving the
rectangle shifts screen coordinates by the same offset. Resizing keeps
the pose and zoom, so a larger viewport reveals more world space.

Use `RenderContext::surface_size()` at attachment. The
[window surface](../../../crates/lambda-rs/src/render/targets/surface.rs)
takes its initial dimensions from the physical client area. For example,
an 800 by 600 logical window at 2× has a 1600 by 1200 surface. Choosing
the initial zoom from the logical height would halve the intended scale,
even after a subsequent resize updates the viewport.

On `WindowEvent::Resize`, a full-window component SHOULD build a fresh
viewport from the physical dimensions. Skip drawing and picking on a
zero dimension, then call `set_viewport` with the next usable size before
resuming. `RenderContext::resize` retains its previous size on a zero
dimension, so `surface_size()` alone cannot detect suspension.

### Validation and Errors

`lambda-rs` MUST return a typed `Camera2DError` in debug and release.
The enum implements `Debug`, `Display`, and `std::error::Error`. Each
variant carries the values shown below. Its message identifies the
offending input and the accepted domain.

`with_*` methods collect values. `build` and every setter validate the
candidate state in the following order and return the first failure.

1. `EmptyViewport { width, height }` if either `u32` dimension is zero.
2. `InvalidPosition { position }` if either world component is nonfinite.
3. `InvalidRotation { turns }` if the angle is nonfinite.
4. `InvalidZoom { zoom }` if zoom is nonfinite or less than or equal to zero.
5. `UnrepresentableTransform { position, turns, zoom, width, height }`
   if either projection scale is zero, subnormal, or infinite in `f32`,
   or any view or combined matrix entry is nonfinite. Evaluate the ratios
   in `f64` before narrowing to avoid overflow in the intermediate `2*k`.
   A subnormal scale can collapse to zero on the GPU.

A failed build yields no camera. A failed setter MUST preserve the entire
previous state, including derived values. Callers can correct the reported
field, reduce extreme magnitudes, or wait for a usable viewport and retry.

Point conversions validate each call before arithmetic. Return
`InvalidWorldPoint { world }` or `InvalidScreenPoint { screen }` for a
nonfinite component. For finite screen input, return
`WorldPointOutOfRange { screen }` if the inverse produces a nonfinite
intermediate or a result outside the finite `f32` range. The caller can
skip that sample or adjust the view. Failed conversions leave the camera
usable. No camera operation may panic on invalid numeric input.

Binding construction propagates buffer creation errors. Upload propagates
buffer write errors through `Result<(), &'static str>`. The caller can
skip a draw and retry the upload. The same device and resource
compatibility rules as the existing render resource APIs apply.

### Cargo Features

The camera module is part of `lambda-rs` in debug and release, including
`--no-default-features`. It introduces no Cargo features or dependencies.

### Environment Variables

This specification introduces no feature-specific runtime environment
variables. GPU-backed unit tests using the shared GPU test helpers can set
`LAMBDA_REQUIRE_GPU_ADAPTER=1` to require successful GPU initialization.
See the [GPU test configuration](../../environment-variables.md#rendering-and-gpu-testing)
for accepted values, failure behavior, and defaults.

## Constraints and Rules

- For column-major shader uniforms, transpose once at upload as described
  in [Uniform Buffers and Bind Groups](uniform-buffers-and-bind-groups.md).
  Keep CPU composition and picking in the original convention.
- Render target bounds, scissor rectangles, depth range validation, and
  buffer alignment belong to the render path. A camera has no target
  dimensions beyond its viewport. Scissoring does not change the mapping.
- World positions and shader matrices have `f32` precision. At large
  offsets adjacent points may round to the same world value. Applications
  requiring finer detail SHOULD place their origin near the visible scene.
  Round trips are approximate.

## Performance Considerations

**Camera math requirements**

- Construction, updates, matrix reads, and single-point conversions MUST
  each take constant time and space.
- These operations MUST allocate no heap memory.

**Implementation guidance**

- **Matrix reuse.** Renderers SHOULD read the combined matrix once per
  view change and share it across draws. For 10,000 sprites sharing one
  view, the example needs one matrix query and one 64-byte upload.
  `CameraBinding` allocates GPU resources once at construction and
  reuses them across uploads. Each explicit upload reads, transposes,
  and queues exactly one matrix. The camera math's allocation guarantee
  excludes resource creation, queue writes, and render command storage.
- **Caching.** `Camera2D` stores 192 bytes of matrices and 16 bytes for
  the sine and cosine. A successful edit recomputes these together.
  Repeated reads and picks then require no trigonometry.
- **Picking.** Each cursor sample requires one conversion. The analytic
  inverse avoids the unimplemented [`Matrix::inverse` and
  `Matrix::transform`](../../../crates/lambda-rs/src/math/matrix.rs)
  methods. The application pays separately for hit testing.

**Dispatch trade-offs**

The `CameraBinding::upload<C: Camera + ?Sized>` method supports both call forms.

- **Static dispatch.** With `&Camera2D`, Rust selects the implementation
  at compile time. The compiler can inline calls and may generate a
  separate copy of the helper for each concrete camera type.
- **Dynamic dispatch.** The `?Sized` bound also accepts `&dyn Camera` when
  the application selects a camera type at runtime. Borrowing a trait
  object requires no heap allocation. Unless the compiler resolves the
  target, each method call loads a function pointer from the method
  table and makes an indirect call, which can limit inlining.

The cost of dispatch depends on the build and hardware. Compare both
forms in a release benchmark before assigning a timing cost.

## Requirements Checklist

- [x] The [camera interface](../../../crates/lambda-rs/src/render/camera.rs)
  exposes a consistent viewport, view, projection, and combined
  transform to generic callers and trait objects.
- [x] `Camera2DBuilder` and `Camera2D` validate construction and updates.
  [Validation tests](../../../crates/lambda-rs/src/render/camera/tests.rs)
  cover error precedence and representable transforms. The
  [public API tests](../../../crates/lambda-rs/tests/camera_2d/mod.rs)
  verify that rejected edits preserve the last usable view.
- [x] [Projection and picking tests](../../../crates/lambda-rs/tests/camera_2d/picking.rs)
  verify that the matrices and both point conversions agree on framing,
  orientation, zoom, and pixel coordinates.
- [x] [Viewport tests](../../../crates/lambda-rs/tests/camera_2d/mod.rs)
  verify independent cameras and resizes. The
  [offscreen demo](../../../demos/render/src/bin/offscreen_post.rs)
  projects into a separate target.
- [x] The camera uses fixed storage. The
  [allocation test](../../../crates/lambda-rs/tests/camera_2d/allocations.rs)
  measures construction, updates, reads, and conversions.
- [x] [Rustdoc](../../../crates/lambda-rs/src/render/camera.rs) and the
  [interactive demo](../../../demos/render/src/bin/camera_2d.rs) show
  rendering and picking. The demo also shows partial clipping. Its
  [callback tests](../../../demos/render/src/bin/camera_2d/tests.rs)
  cover startup, resizing, and selection across view changes.
- [x] [Camera binding GPU tests](../../../crates/lambda-rs/src/render/camera/binding.rs)
  exercise reusable matrix uniforms, supplied layouts and commands,
  independent groups, concrete and trait-object uploads, and successful
  draws using bind group index one. The rendering and physics demo
  helpers use this public API.
- [x] All [scene demos](../../../demos/README.md) use the camera interface
  through the [shared framing helper](../../../demos/shared/camera.rs)
  or [perspective adapter](../../../demos/render/src/perspective.rs).
  The [existing scene helpers](../../../crates/lambda-rs/src/render/scene_math.rs)
  remain available to applications.

## Verification and Testing

### Automated checks

Unit tests cover the camera math and validation. Public API tests in
[integration.rs](../../../crates/lambda-rs/tests/integration.rs) cover
the behavior a component observes without opening a window or creating
a device.

- **Construction and updates.** Verify builder defaults, repeated
  settings, and equivalent results from construction and later edits.
  A successful edit immediately affects the relevant getters, matrices,
  and conversions. A matrix saved before the edit retains its values.
- **Shared interface.** Concrete and borrowed trait-object calls produce
  the same viewport and matrices. The default composition also handles
  a test projection where `clip.w = -view.z`. With the world origin at
  view Z of -2, expect `w = 2`. This checks multiplication order and
  catches a premature perspective divide.
- **Framing.** In a default 800 by 600 view, the world origin maps to
  pixel `(400, 300)`. World corners `(-400, 300)` and `(400, -300)` map to NDC
  `(-1, 1)` and `(1, -1)`. Check points just inside, on, and outside each
  edge, including after rotation. Doubling zoom halves both spans.
  Layers 0, 0.5, and 1 retain their depths.
- **Orientation.** A pan right shifts stationary geometry left. A
  positive quarter turn moves the camera's original right-hand point
  below center. Rotations of -0.75, 0.25, and 1.25 turns yield equivalent
  matrices within `1e-5` while the getters retain their original values.
- **Picking.** Verify the [reference points](#screen-conversion) in both
  directions. Check agreement with independently projected vertices
  as well as round trips. Cover a nonzero origin, an 801 by 601 viewport,
  an eighth turn, fractional zoom, and fractional and out-of-bounds
  mouse samples. Allow `1e-3` pixel and `1e-4` world unit for these cases.
  Two presses before a pan retain their distinct world points afterward.
- **Viewport changes.** Editing the source rectangle leaves existing
  cameras intact. Moving one viewport shifts only that view's screen
  points. Doubling its width halves the horizontal projection scale
  and preserves vertical scale. A depth range change preserves picking.
- **Errors and retry.** Cover each typed error, its values, precedence,
  and recovery in debug and release. Include each zero dimension,
  nonfinite inputs, signed zero and negative zoom, subnormal projection
  scales, overflowing translations, and out-of-range inverse results.
  At the origin, `f32::MAX` zoom in a 4 by 4 viewport still gives finite
  scales. Failed updates preserve the prior matrices and picks.
- **Allocations.** Expect zero camera allocations during construction,
  updates, matrix reads, and 10,000 point conversions.
- **Frame timing.** The demo callback tests verify that input uses the
  previous uploaded view until the next upload succeeds. They cover
  failed uploads and recovery. Failed frame submission after successful
  upload requires the runtime outcome reporting tracked in #238.
- **Camera binding.** On a supported GPU, construct two bindings and
  upload different views using concrete and trait-object calls. Verify
  their group handles are distinct, the layout uses no dynamic offsets,
  repeated uploads reuse the registered group, and each binding encodes
  and submits a draw through its compatible pipeline. Set
  `LAMBDA_REQUIRE_GPU_ADAPTER=1` to require successful GPU initialization
  during this test.
  The camera demo verifies visible matrix orientation and picking.
- **Compatibility.** Existing `scene_math` tests and Rustdoc examples
  pass. All migrated demos build with their supported features.

Run the following checks from the workspace root. The
[build workflow](../../../.github/workflows/compile_lambda_rs.yml)
includes platform backends. The
[coverage workflow](../../../.github/workflows/coverage.yml) excludes
rendering demos. Check release behavior, disabled defaults, and the
feature-gated input demo separately.

```sh
cargo +nightly fmt --all
cargo test -p lambda-rs
cargo test -p lambda-rs --no-default-features
cargo test -p lambda-rs --release camera
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test -p lambda-rs --lib camera_binding
cargo test --workspace
cargo build -p lambda-rs --examples
cargo build -p lambda-demos-render --bins --features input-mapping
cargo build -p lambda-demos-physics --bins --features physics-2d
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p lambda-demos-render --bin input_mapping --features input-mapping -- -D warnings
```

### Manual checks

Use a native window and supported GPU to verify the shader upload,
clipping, and physical cursor positions. The demo starts at zero
rotation with a center marker and a square sprite to its right. Their
separation is one eighth of the shorter viewport dimension so the sprite
stays in view after the zoom and quarter turn. The demo handles pan,
zoom, rotation, and reset locally.

```sh
cargo run -p lambda-demos-render --bin camera_2d
```

1. Check that the initial offset is one eighth of the shorter physical
   dimension. Press R before moving the camera. The framing MUST stay
   unchanged, including on a scaled display. Click the sprite. The
   selection marker appears under the cursor.
   Pan right with the Right arrow. The stationary sprite and the marker
   move left together.
2. Continue until the sprite's center crosses the left edge. Its
   remaining portion stays visible until the last edge leaves the
   viewport. Pan back and verify that the sprite reappears.
3. Reset with R. Press Z to double zoom and Q to turn the camera by
   +0.25 turns. The sprite appears below center at twice its initial
   distance. Click it again and verify marker alignment.
4. Resize to wide and tall windows. Check that a square stays square
   and picking still aligns after moving the pointer. Minimize and
   restore, then repeat on a scaled display when available. Record
   the operating system, backend, scale, and any skipped checks.
5. After migration, run each scene demo using the
   [demo guide](../../../demos/README.md). Verify its intended framing,
   controls, and resize behavior. Check that rendered physics shapes
   line up with their colliders and perspective scenes retain their
   depth and field of view.

## Compatibility and Migration

Existing applications can continue to use `SimpleCamera`, `scene_math`,
raw events, and the current render commands. The camera API is additive.

Repository examples and demos that render scenes MUST use the camera
interface. Keep the corresponding Rustdoc and demo instructions in sync.
The [render context](../../../crates/lambda-rs/src/render/mod.rs) uses
physical pixels from the first frame. `Window::dimensions()` continues
to report the requested logical size. Code using the render context
for its viewport should use those pixel dimensions directly.

- Use `Camera2D` for the 2D rendering, input, and physics scenes. Convert
  scene geometry to world coordinates and choose a zoom that frames the
  scene. Replace hand-written projection and picking math. Preserve
  simulation units and apply the camera once per scene pass. Use the
  public `CameraBinding` to upload and bind the common view-projection
  uniform. The shared demo `SceneCamera` retains its two-unit fitting
  policy and stores only the viewport of its last successful upload.
  The input mapping display reuses that helper. The rectangle drawing
  helper accepts the caller's camera layout and relies on the render
  pass's viewport and scissor setup. A full-screen
  post-processing pass samples the rendered image directly to avoid
  transforming it twice.
- Route `immediates`, `uniform_buffer_triangle`, `textured_cube`, and
  `reflective_room` through `Camera` using a shared demo adapter for the
  existing `SimpleCamera` and `scene_math` perspective transforms. Preserve
  per-scene orientation and model transforms. This exercises the shared
  interface while the public 3D camera remains a future part of #83.
- Review the [minimal examples](../../../crates/lambda-rs/examples/)
  and [demo crates](../../../demos/) as part of migration. Window setup
  and audio-only examples have no scene to project.

## Changelog

- 2026-12-21 (v0.4.2) — Document environment variable applicability.
- 2026-12-21 (v0.4.1) — Document the simplified demo camera ownership and
  the render outcome limitation tracked in #238.

- 2026-12-21 (v0.4.0) — Promote the reusable camera uniform and bind group
  to the public `CameraBinding` API and describe submission ordering.

- 2026-12-20 (v0.3.0) — Document the implemented cameras, migrated
  scenes, implementation evidence, and physical surface sizing at startup.

- 2026-12-20 (v0.2.1) — Distinguish camera performance requirements from
  implementation guidance and dispatch trade-offs.
- 2026-12-20 (v0.2.0) — Explain camera math, dispatch, and update timing.
  Define visibility checks and migration of the example scenes.
- 2026-12-20 (v0.1.0) — Define the shared camera interface, orthographic
  2D projection, and physical-pixel picking.
