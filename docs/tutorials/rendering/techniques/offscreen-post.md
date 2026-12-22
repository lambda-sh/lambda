---
title: "Offscreen Post: Render to a Texture and Sample to the Surface"
document_id: "offscreen-post-tutorial-2025-12-29"
status: "draft"
created: "2025-12-29T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.3.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "offscreen", "render-targets", "multipass", "post-processing", "texture", "sampler", "wgpu", "rust"]
---

## Overview <a name="overview"></a>

Drawing a scene directly to the window is sufficient when the scene is ready
for presentation. Effects that operate on the resulting image need access
to the scene's rendered pixels before they reach the surface.

Render a world-space triangle into an offscreen texture, then sample that
texture in a second pass using a fullscreen quad. This divides camera-based
scene rendering from image presentation and introduces the render targets
and sampling resources that must follow the physical window size.

Reference implementation: `demos/render/src/bin/offscreen_post.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Imports and Shader Sources](#step-1)
  - [Step 2 — Component State](#step-2)
  - [Step 3 — Compile Shaders in `Default`](#step-3)
  - [Step 4 — Implement `Component` and Build Resources](#step-4)
  - [Step 5 — Fullscreen Quad Mesh](#step-5)
  - [Step 6 — Record Commands in `on_render`](#step-6)
  - [Step 7 — Resize Events and Resource Replacement](#step-7)
  - [Step 8 — Main Entry Point](#step-8)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Render into an offscreen color texture using `RenderDestination::Offscreen`.
- Sample the offscreen result in a second pass using a bind group.
- Replace the offscreen target and dependent bind group on window resize.

## Prerequisites <a name="prerequisites"></a>

- The workspace builds: `cargo build --workspace`.
- The minimal demo runs:
  `cargo run -p lambda-demos-minimal --bin minimal`.

- Complete [Basic Triangle](../basics/basic-triangle.md) for camera setup.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- The offscreen target color texture MUST be created with both render-attachment
  and sampled usage. Use `OffscreenTargetBuilder` to ensure correct usage.
- The offscreen pass/pipeline color format MUST match the offscreen target
  format. This example uses `render_context.surface_format()` for both.
- The render path MUST skip both passes during a zero-size resize or a failed
  resource replacement.
- The scene camera MUST be applied only in pass A. The post pass uses a
  fullscreen clip-space quad.
- The bind group layout bindings MUST match the shader declarations:
  `layout (set = 0, binding = 1)` for the texture and `binding = 2` for the
  sampler.
- Replacing an offscreen target MUST also replace any bind groups that reference
  the previous target’s texture view.
- Acronyms: graphics processing unit (GPU), central processing unit (CPU),
  texture coordinates (UV).

## Data Flow <a name="data-flow"></a>

The first pass draws scene geometry through the camera into a texture.
The second pass treats that image as its input and presents it on the
window. Both passes need compatible resource layouts, but only the first
pass needs to project world-space geometry.

```
Component::on_attach
  OffscreenTargetBuilder → offscreen target
  SceneCamera::new → scene pipeline (camera layout set 0)
  BindGroupLayout/BindGroup → post pipeline (texture and sampler set 0)

Component::on_render
  resize_target → actual target size → SceneCamera::prepare
  Pass A (offscreen): world triangle → camera → color texture
  Pass B (surface): color texture → fullscreen quad → surface
```

When the physical target changes, replace the offscreen resources before
drawing either pass and prepare the camera using the new target dimensions.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Imports and Shader Sources <a name="step-1"></a>

The first pass needs the same world-to-clip transform used by the Basic
Triangle demo. Reuse its shader interface and the shared camera so the
scene can retain its proportions in the offscreen target.

Import the rendering APIs and camera. Use the vertex shader from
`demos/render/src/shaders/triangle.vert` with its camera at set 0, binding 0,
and the fragment shader from
`crates/lambda-rs/assets/shaders/triangle.frag`.

```rust
use lambda::{
  component::Component,
  events::{
    EventMask,
    WindowEvent,
  },
  logging,
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayout,
      BindGroupLayoutBuilder,
    },
    buffer::BufferBuilder,
    command::{
      RenderCommand,
      RenderDestination,
    },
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
    targets::offscreen::OffscreenTargetBuilder,
    texture::SamplerBuilder,
    vertex::{
      ColorFormat,
      Vertex,
      VertexAttribute,
      VertexBuilder,
      VertexElement,
    },
    viewport::ViewportBuilder,
    RenderContext,
    ResourceId,
  },
  runtime::start_runtime,
  runtimes::{
    application::ComponentResult,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;
```

Once the triangle has been projected into a texture, the post pass must
display the resulting image across the full surface. Define its vertex
positions in clip space and invert the Y texture coordinate so texture
row zero is displayed at the top of the image.

```rust
const POST_VERTEX_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec3 vertex_position;
layout (location = 2) in vec3 vertex_color; // uv packed into .xy

layout (location = 0) out vec2 v_uv;

void main() {
  gl_Position = vec4(vertex_position, 1.0);
  // Texture row zero is the top of the rendered scene.
  v_uv = vec2(vertex_color.x, 1.0 - vertex_color.y);
}
"#;

const POST_FRAGMENT_SHADER_SOURCE: &str = r#"
#version 450

layout (location = 0) in vec2 v_uv;
layout (location = 0) out vec4 fragment_color;

layout (set = 0, binding = 1) uniform texture2D tex;
layout (set = 0, binding = 2) uniform sampler samp;

void main() {
  fragment_color = texture(sampler2D(tex, samp), v_uv);
}
"#;
```

The post fragment shader samples from set 0, binding 1, using the sampler
at binding 2. These resources belong to the post pipeline's set 0, while
the scene pipeline's set 0 supplies the camera.

### Step 2 — Component State <a name="step-2"></a>

Two passes depend on resources with different purposes and lifetimes.
The scene pipeline needs a camera and an offscreen destination, while the
post pipeline needs a group that samples the resulting color texture.
Resizing can change that texture and therefore the sampling group must be
recreated alongside it.

Store the two sets of resource IDs, one scene camera, and the post bind
group layout in the component.

```rust
pub struct OffscreenPostExample {
  /// Fitted scene view used only for the offscreen pass.
  camera: Option<SceneCamera>,
  triangle_vs: Shader,
  triangle_fs: Shader,
  post_vs: Shader,
  post_fs: Shader,
  quad_mesh: Option<Mesh>,

  offscreen_pass: Option<ResourceId>,
  offscreen_pipeline: Option<ResourceId>,
  offscreen_target: Option<ResourceId>,

  post_pass: Option<ResourceId>,
  post_pipeline: Option<ResourceId>,
  post_bind_group: Option<ResourceId>,
  post_layout: Option<BindGroupLayout>,

  width: u32,
  height: u32,
}
```

The retained layout allows the sampling group to be rebuilt for a different
color texture. The camera binding stays available to prepare the first pass.

### Step 3 — Compile Shaders in `Default` <a name="step-3"></a>

Each pass executes its own shaders, so both shader pairs must be compiled
before the corresponding pipelines can be built. Create the four shader
objects in `Default` using the scene vertex source from the demo shader
directory and fragment source from the workspace asset directory.

```rust
impl Default for OffscreenPostExample {
  fn default() -> Self {
    let triangle_vertex = VirtualShader::Source {
      source: include_str!("../shaders/triangle.vert").to_string(),
      kind: ShaderKind::Vertex,
      name: String::from("triangle"),
      entry_point: String::from("main"),
    };

    let triangle_fragment = VirtualShader::Source {
      source: include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/lambda-rs/assets/shaders/triangle.frag"
      ))
      .to_string(),
      kind: ShaderKind::Fragment,
      name: String::from("triangle"),
      entry_point: String::from("main"),
    };

    let mut builder = ShaderBuilder::new();
    let triangle_vs = builder.build(triangle_vertex);
    let triangle_fs = builder.build(triangle_fragment);

    let post_vs = builder.build(VirtualShader::Source {
      source: POST_VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "offscreen-post".to_string(),
    });
    let post_fs = builder.build(VirtualShader::Source {
      source: POST_FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "offscreen-post".to_string(),
    });

    return OffscreenPostExample {
      triangle_vs,
      triangle_fs,
      post_vs,
      post_fs,
      camera: None,
      quad_mesh: None,
      offscreen_pass: None,
      offscreen_pipeline: None,
      offscreen_target: None,
      post_pass: None,
      post_pipeline: None,
      post_bind_group: None,
      post_layout: None,
      width: 0,
      height: 0,
    };
  }
}
```

The camera and resource IDs begin unset and physical dimensions begin at
zero. The runtime's attachment callback initializes them after the renderer
is available.

### Step 4 — Implement `Component` and Build Resources <a name="step-4"></a>

Pass A must produce a texture that Pass B can read. Create an offscreen
target at the physical surface size, and use its color texture when
constructing the sampling group. The two pipelines have different interfaces:
the scene pipeline needs the camera layout, and the post pipeline needs
the texture and sampler layout.

Build these resources during `on_attach` and use the quad mesh helper from
Step 5 for the second pass.

```rust
fn on_attach(
  &mut self,
  render_context: &mut RenderContext,
) -> Result<ComponentResult, String> {
  logging::info!("Attaching OffscreenPostExample");

  let surface_size = render_context.surface_size();
  let offscreen_target = OffscreenTargetBuilder::new()
    .with_color(
      render_context.surface_format(),
      surface_size.0,
      surface_size.1,
    )
    .with_label("offscreen-post-target")
    .build(render_context.gpu())
    .map_err(|e| format!("Failed to build offscreen target: {:?}", e))?;
  let offscreen_target_id =
    render_context.attach_offscreen_target(offscreen_target);

  let offscreen_pass =
    RenderPassBuilder::new().with_label("offscreen-pass").build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
    );

  let camera = SceneCamera::new(render_context)?;
  let offscreen_pipeline = RenderPipelineBuilder::new()
    .with_layouts(&[camera.layout()])
    .with_label("offscreen-pipeline")
    .with_culling(CullingMode::None)
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      &offscreen_pass,
      &self.triangle_vs,
      Some(&self.triangle_fs),
    );

  let post_pass = RenderPassBuilder::new().with_label("post-pass").build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
  );

  let post_layout = BindGroupLayoutBuilder::new()
    .with_sampled_texture(1)
    .with_sampler(2)
    .build(render_context.gpu());

  let sampler = SamplerBuilder::new()
    .linear_clamp()
    .with_label("offscreen-post-sampler")
    .build(render_context.gpu());

  let offscreen_ref =
    render_context.get_offscreen_target(offscreen_target_id);
  let post_bind_group = BindGroupBuilder::new()
    .with_layout(&post_layout)
    .with_texture(1, offscreen_ref.color_texture())
    .with_sampler(2, &sampler)
    .build(render_context.gpu());

  let quad_mesh = Self::build_fullscreen_quad_mesh();
  let quad_vertex_buffer =
    BufferBuilder::build_from_mesh(&quad_mesh, render_context.gpu())
      .map_err(|e| format!("Failed to build quad vertex buffer: {:?}", e))?;

  let post_pipeline = RenderPipelineBuilder::new()
    .with_label("post-pipeline")
    .with_culling(CullingMode::None)
    .with_layouts(&[&post_layout])
    .with_buffer(quad_vertex_buffer, quad_mesh.attributes().to_vec())
    .build(
      render_context.gpu(),
      render_context.surface_format(),
      render_context.depth_format(),
      &post_pass,
      &self.post_vs,
      Some(&self.post_fs),
    );

  self.offscreen_pass =
    Some(render_context.attach_render_pass(offscreen_pass));
  self.offscreen_pipeline =
    Some(render_context.attach_pipeline(offscreen_pipeline));
  self.offscreen_target = Some(offscreen_target_id);

  self.post_pass = Some(render_context.attach_render_pass(post_pass));
  self.post_pipeline = Some(render_context.attach_pipeline(post_pipeline));
  self.post_bind_group =
    Some(render_context.attach_bind_group(post_bind_group));
  self.post_layout = Some(post_layout);
  self.quad_mesh = Some(quad_mesh);

  self.camera = Some(camera);
  (self.width, self.height) = surface_size;

  return Ok(ComponentResult::Success);
}
```

The first pass can now write to the offscreen color texture and the sampling
group can read that texture during the second. In the reference demo,
`on_detach` and `on_update` return `Ok(ComponentResult::Success)`. The
render and event callbacks in Steps 6 and 7 handle the frame and resize
operations.

### Step 5 — Fullscreen Quad Mesh <a name="step-5"></a>

The second pass must cover the surface with the completed scene image.
A fullscreen quad spanning −1 to +1 in clip space provides that coverage.
Its texture coordinates identify which part of the offscreen image each
fragment should sample.

Add the following mesh helper to `impl OffscreenPostExample`. Use the color
attribute to carry the texture coordinates expected by the post vertex shader.

```rust
fn build_fullscreen_quad_mesh() -> Mesh {
  let vertices: [Vertex; 6] = [
    VertexBuilder::new()
      .with_position([-1.0, -1.0, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([0.0, 0.0, 0.0])
      .build(),
    VertexBuilder::new()
      .with_position([1.0, -1.0, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([1.0, 0.0, 0.0])
      .build(),
    VertexBuilder::new()
      .with_position([1.0, 1.0, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([1.0, 1.0, 0.0])
      .build(),
    VertexBuilder::new()
      .with_position([-1.0, -1.0, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([0.0, 0.0, 0.0])
      .build(),
    VertexBuilder::new()
      .with_position([1.0, 1.0, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([1.0, 1.0, 0.0])
      .build(),
    VertexBuilder::new()
      .with_position([-1.0, 1.0, 0.0])
      .with_normal([0.0, 0.0, 1.0])
      .with_color([0.0, 1.0, 0.0])
      .build(),
  ];

  return vertices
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
}
```

The quad fills the post pass viewport and samples the entire scene image.
The camera can change the triangle's placement in Pass A while Pass B
continues to present the complete texture.

### Step 6 — Record Commands in `on_render` <a name="step-6"></a>

The post pass depends on the scene texture produced during the same frame.
If the physical target changes size, the offscreen texture and its sampling
group must agree before Pass A writes and Pass B reads. Preparing the camera
for an old size would also produce an incorrect projection.

Check the physical dimensions and required resources, replace the offscreen
target when necessary, and prepare the scene camera for the resulting
target size. Use the current surface rectangle for the post pass.

```rust
fn on_render(
  &mut self,
  render_context: &mut RenderContext,
) -> Vec<RenderCommand> {
  if self.width == 0 || self.height == 0 {
    return Vec::new();
  }

  let (Some(camera), Some(target)) =
    (&mut self.camera, self.offscreen_target)
  else {
    return Vec::new();
  };
  let surface_size = render_context.surface_size();
  let Some(layout) = &self.post_layout else {
    return Vec::new();
  };
  let Some(group) = self.post_bind_group else {
    return Vec::new();
  };
  if let Err(error) =
    Self::resize_target(render_context, target, layout, group)
  {
    logging::error!("Cannot resize offscreen pass: {}", error);
    return Vec::new();
  }

  let (width, height) = render_context.get_offscreen_target(target).size();
  let rectangle = ViewportBuilder::new().build(width, height);
  let Some((offscreen_viewport, bind_camera)) =
    camera.prepare(render_context, rectangle, 0)
  else {
    return Vec::new();
  };
  let surface_viewport =
    ViewportBuilder::new().build(surface_size.0, surface_size.1);

  return vec![
    RenderCommand::BeginRenderPassTo {
      render_pass: self.offscreen_pass.expect("offscreen pass not set"),
      viewport: offscreen_viewport,
      destination: RenderDestination::Offscreen(target),
    },
    RenderCommand::SetPipeline {
      pipeline: self.offscreen_pipeline.expect("offscreen pipeline not set"),
    },
    bind_camera,
    RenderCommand::Draw {
      vertices: 0..3,
      instances: 0..1,
    },
    RenderCommand::EndRenderPass,
    RenderCommand::BeginRenderPass {
      render_pass: self.post_pass.expect("post pass not set"),
      viewport: surface_viewport,
    },
    RenderCommand::SetPipeline {
      pipeline: self.post_pipeline.expect("post pipeline not set"),
    },
    RenderCommand::SetBindGroup {
      set: 0,
      group,
      dynamic_offsets: vec![],
    },
    RenderCommand::BindVertexBuffer {
      pipeline: self.post_pipeline.expect("post pipeline not set"),
      buffer: 0,
    },
    RenderCommand::Draw {
      vertices: 0..6,
      instances: 0..1,
    },
    RenderCommand::EndRenderPass,
  ];
}
```

In Pass A, `BeginRenderPassTo` selects the offscreen destination, the
camera group at set 0 supplies its projection, and the draw renders the
triangle. In Pass B, `BeginRenderPass` selects the window surface and the
post pipeline's set 0 supplies the scene texture and sampler to the
six-vertex quad. A failure during target or camera preparation suppresses
both passes until a later frame can produce a valid image.

### Step 7 — Resize Events and Resource Replacement <a name="step-7"></a>

If the window grows or shrinks, the offscreen texture from the previous
frame may have the wrong dimensions. Continuing to sample it could stretch
the image or leave the camera working with inconsistent viewport bounds.

Subscribe to window events and keep the reported physical dimensions.
Preserve zero dimensions so rendering can suspend while the window target
is unavailable.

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
```

During rendering, a usable size may require both a replacement target and
a replacement sampling group. The existing resource IDs identify these
objects in the render commands, so retain the IDs while updating their
contents.

Add the following helper to `impl OffscreenPostExample`. Compare the
actual target dimensions with the surface, build the replacement resources,
and replace the sampling group before the target.

```rust
fn resize_target(
  render_context: &mut RenderContext,
  offscreen_id: ResourceId,
  post_layout: &BindGroupLayout,
  bind_group_id: ResourceId,
) -> Result<(), String> {
  let surface_size = render_context.surface_size();
  let target_size = render_context.get_offscreen_target(offscreen_id).size();
  if target_size == surface_size {
    return Ok(());
  }

  let new_target = OffscreenTargetBuilder::new()
    .with_color(
      render_context.surface_format(),
      surface_size.0,
      surface_size.1,
    )
    .with_label("offscreen-post-target")
    .build(render_context.gpu())
    .map_err(|error| format!("Cannot create target: {error:?}"))?;
  let sampler = SamplerBuilder::new()
    .linear_clamp()
    .with_label("offscreen-post-sampler")
    .build(render_context.gpu());
  let new_bind_group = BindGroupBuilder::new()
    .with_layout(post_layout)
    .with_texture(1, new_target.color_texture())
    .with_sampler(2, &sampler)
    .build(render_context.gpu());

  render_context.replace_bind_group(bind_group_id, new_bind_group)?;
  return render_context.replace_offscreen_target(offscreen_id, new_target);
}
```

Both passes continue to reference stable resource IDs. A failure propagates
to `on_render`, which skips the frame and retries later. After a successful
replacement, the camera prepares the new offscreen target before the scene
is drawn.

### Step 8 — Main Entry Point <a name="step-8"></a>

The two passes and their resize handling are implemented. Register the
component with a windowed runtime so it can create the resources, receive
window events, and record both passes each frame.

```rust
fn main() {
  let runtime = ApplicationRuntimeBuilder::new("Offscreen Post Process")
    .with_window_configured_as(move |window_builder| {
      return window_builder
        .with_dimensions(1200, 600)
        .with_name("Offscreen Post Process");
    })
    .with_component(move |runtime, component: OffscreenPostExample| {
      return (runtime, component);
    })
    .build();

  start_runtime(runtime);
}
```

The runtime now renders the world-space scene into the offscreen texture
and presents that image on the surface. The camera affects the scene, while
the fullscreen quad presents the result.

## Validation <a name="validation"></a>

Compare the post-processed image with the directly rendered triangle.
Matching orientation and proportions verify that the first pass projects
the scene and the second pass presents its texture correctly.

- Build: `cargo build -p lambda-demos-render --bin offscreen_post`
- Run: `cargo run -p lambda-demos-render --bin offscreen_post`
- Compare with `cargo run -p lambda-demos-render --bin triangle` at the same
  physical dimensions. The centered triangle points down in both demos.
- Resize through wide and tall windows, then minimize and restore. The full
  texture remains visible, correctly oriented and free of stretching or
  stale-size artifacts.

## Notes <a name="notes"></a>

- The color format MUST agree across the target and associated pass and
  pipeline. Both use `render_context.surface_format()` in the demo.
- Camera set 0, binding 0 belongs to the scene pipeline. Texture binding 1
  and sampler binding 2 belong to the post pipeline’s set 0.
- Rebuild the dependent sampling group from the new target before replacing
  the registered target. On error, the render path MUST skip both passes.
- A zero dimension MUST suspend the passes until the surface is usable.

## Conclusion <a name="conclusion"></a>

The scene is rendered into an offscreen texture before being presented on
the surface. This creates an opportunity for the second pass to process
the rendered image. The first pass controls world-space camera projection,
and the second controls image sampling and presentation.

## Exercises <a name="exercises"></a>

- Exercise 1: Apply a post effect
  - Modify the post fragment shader to invert colors or apply a grayscale
    conversion before writing `fragment_color`.
- Exercise 2: Render offscreen at half resolution
  - Change both creation and resize policy to create a half-resolution target.
    Prepare the camera using that target size, and keep the final pass at the
    physical surface size to upsample.
- Exercise 3: Add a debug border
  - Draw a second quad in the post pass that outlines the viewport to validate
    scissor and viewport behavior.
- Exercise 4: Add MSAA to the offscreen target
  - Enable multi-sampling on the offscreen target and ensure the pipeline and
    pass use the same sample count.
- Exercise 5: Add a second post pass
  - Render the first offscreen result into a second offscreen target, then
    sample the second target to the surface.
- Exercise 6: Sample with nearest filtering
  - Replace `.linear_clamp()` with nearest sampling and compare the result when
    rendering offscreen at reduced resolution.

## Changelog <a name="changelog"></a>

- 0.3.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.3.0 (2026-12-22): Apply the camera only to the offscreen scene and update target replacement and sampling orientation.
- 0.2.2 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.2.1 (2026-01-16): Replace `on_event` resize handling with `event_mask()` and `on_window_event`.
- 0.2.0 (2025-12-31): Update the tutorial to match the example’s `Default`,
  `on_attach`, `on_render`, and resize replacement structure.
- 0.1.0 (2025-12-29): Initial draft aligned with
  `demos/render/src/bin/offscreen_post.rs`.
