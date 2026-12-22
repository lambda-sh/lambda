---
title: "Offscreen Post: Render to a Texture and Sample to the Surface"
document_id: "offscreen-post-tutorial-2025-12-29"
status: "draft"
created: "2025-12-29T00:00:00Z"
last_updated: "2026-12-22T04:07:02Z"
version: "0.3.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "f9b0bf57cec9d0c99c692a28558db312ef85aac2"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "offscreen", "render-targets", "multipass", "post-processing", "texture", "sampler", "wgpu", "rust"]
---

## Overview <a name="overview"></a>

This tutorial renders a triangle into an offscreen render target, then samples
that target in a second pass to present the result on the window surface. The
implementation demonstrates multi-pass rendering, an orthographic camera
for the scene pass, bind groups for texture sampling, and resource
replacement during window resize.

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

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Imports and Shader Sources <a name="step-1"></a>

Import the render APIs and shared demo camera. The scene pass reuses
`demos/render/src/shaders/triangle.vert`, which declares the camera at set 0,
binding 0, and `crates/lambda-rs/assets/shaders/triangle.frag`.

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

The post vertex shader uses clip-space position directly because its job is
to present the already projected scene. Invert the Y texture coordinate so
texture row zero maps to the top of the rendered image.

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

The post fragment shader samples the rendered texture at set 0, binding 1
with the sampler at binding 2. Each pipeline uses its own set 0 layout.

### Step 2 — Component State <a name="step-2"></a>

Define the component with separate scene and post resources. Store one scene
camera and keep the post layout to rebuild its sampling group on resize.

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

Resource IDs identify attached resources. The camera binding prepares only
the scene pass.

### Step 3 — Compile Shaders in `Default` <a name="step-3"></a>

Compile the scene and post shaders in `Default`. Use the scene vertex
shader from the demo shader directory and the fragment shader from the
workspace asset directory.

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

The camera and resource IDs begin unset. Physical dimensions begin at zero
and will be initialized on attachment.

### Step 4 — Implement `Component` and Build Resources <a name="step-4"></a>

In `on_attach`, create the offscreen target at the current physical surface
size, then build a scene pipeline with the camera layout. Build the post
pipeline separately with the sampled texture and sampler layout. Use the
quad mesh helper from Step 5.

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

The registered offscreen color texture is available to the sampling bind
group, and both pipelines have compatible layouts. `on_detach` and `on_update`
return `Ok(ComponentResult::Success)` in the reference demo. Event and render
callbacks are described in Steps 6 and 7.

### Step 5 — Fullscreen Quad Mesh <a name="step-5"></a>

Create a fullscreen quad with coordinates from −1 to +1 in clip space. The
color attribute carries texture coordinates used by the post vertex shader.
Add this associated helper to `impl OffscreenPostExample`.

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

The quad covers the post pass viewport and samples the entire scene texture.
It is already in clip space, so changing the camera affects only the triangle
rendered in pass A.

### Step 6 — Record Commands in `on_render` <a name="step-6"></a>

Check for an empty physical target or missing resources. Resize the offscreen
target when needed, and prepare the camera against the target’s resulting
size (not a stale window extent). The surface pass uses the current surface
rectangle and its own sampling group.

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

In pass A, `BeginRenderPassTo` selects the offscreen color destination. Bind
camera set 0 and draw the triangle. In pass B, `BeginRenderPass` selects the
window surface. Bind the texture group at set 0 and draw the six-vertex
fullscreen quad without another projection. Either an invalid target or an
unsuccessful update suppresses both passes.

### Step 7 — Resize Events and Resource Replacement <a name="step-7"></a>

Subscribe to window events and preserve physical sizes, including zero.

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

`on_render` avoids recording commands until dimensions are usable. Add the
following associated function in `impl OffscreenPostExample`. It compares the
actual target size to the surface size, builds the replacement target and
sampling group, then replaces the group before the target.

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

This retains the stable resource IDs while the data behind them changes. Any
failure propagates to `on_render`, which skips both passes and retries on a
later frame. The camera refits to the replacement target before the next draw.

### Step 8 — Main Entry Point <a name="step-8"></a>

Start the runtime using the reference entry point.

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

The application renders the scene into an offscreen texture and presents the
sampled result on the window surface.

## Validation <a name="validation"></a>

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

This tutorial demonstrates a minimal multi-pass post path in `lambda-rs`:
render into an offscreen texture, then sample that texture to the surface using
a fullscreen quad and a bind group. The world-space camera is applied once
while drawing the scene.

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

- 0.3.0 (2026-12-22): Apply the camera only to the offscreen scene and update target replacement and sampling orientation.
- 0.2.2 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.2.1 (2026-01-16): Replace `on_event` resize handling with `event_mask()` and `on_window_event`.
- 0.2.0 (2025-12-31): Update the tutorial to match the example’s `Default`,
  `on_attach`, `on_render`, and resize replacement structure.
- 0.1.0 (2025-12-29): Initial draft aligned with
  `demos/render/src/bin/offscreen_post.rs`.
