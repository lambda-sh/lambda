---
title: "Textured Quad: Sample a 2D Texture"
document_id: "textured-quad-tutorial-2025-11-01"
status: "draft"
created: "2025-11-01T00:00:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.5.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["tutorial", "graphics", "textures", "samplers", "rust", "wgpu"]
---

## Overview <a name="overview"></a>

Vertex colors can give a quad a smooth gradient, but a detailed checkerboard
would require many additional vertices to represent every square. Sampling
a texture lets the fragment shader obtain that detail from an image while
the geometry remains a simple quad.

Generate checkerboard pixels on the central processing unit (CPU), upload
them to a graphics processing unit (GPU) texture, and sample the image
through a texture and sampler bind group. Use a separate camera group so the
quad maintains its shape as the window resizes.

Reference implementation: `demos/render/src/bin/textured_quad.rs`.

## Table of Contents

- [Overview](#overview)
- [Goals](#goals)
- [Prerequisites](#prerequisites)
- [Requirements and Constraints](#requirements-and-constraints)
- [Data Flow](#data-flow)
- [Implementation Steps](#implementation-steps)
  - [Step 1 — Runtime and Component Skeleton](#step-1)
  - [Step 2 — Vertex and Fragment Shaders](#step-2)
  - [Step 3 — Mesh Data and Vertex Layout](#step-3)
  - [Step 4 — Build a 2D Texture (Checkerboard)](#step-4)
  - [Step 5 — Create a Sampler](#step-5)
  - [Step 6 — Bind Group Layout and Bind Group](#step-6)
  - [Step 7 — Create the Render Pipeline](#step-7)
  - [Step 8 — Record Draw Commands](#step-8)
  - [Step 9 — Handle Window Resize](#step-9)
- [Validation](#validation)
- [Notes](#notes)
- [Conclusion](#conclusion)
- [Putting It Together](#putting-it-together)
- [Exercises](#exercises)
- [Changelog](#changelog)

## Goals <a name="goals"></a>

- Render a world-space quad textured with a procedurally generated checkerboard.
- Define GLSL shader stages that pass texture coordinates (UV) and sample a 2D texture with a sampler.
- Create a `Texture` and `Sampler`, bind them in a layout, and draw using Lambda’s builders.

## Prerequisites <a name="prerequisites"></a>

- Workspace builds: `cargo build --workspace`.
- Run the minimal demo to verify setup: `cargo run -p lambda-demos-minimal --bin minimal`.

- Complete [Basic Triangle](../basics/basic-triangle.md) for the shared camera.

## Requirements and Constraints <a name="requirements-and-constraints"></a>

- Binding indices MUST match between Rust and shaders: set 0, binding 1 is the 2D texture; set 0, binding 2 is the sampler.
- The camera uses set 1, binding 0 and MUST follow the texture layout.
- The example uses `TextureFormat::Rgba8UnormSrgb` so sampling converts from sRGB to linear space before shading. Rationale: produces correct color and filtering behavior for color images.
- The CPU pixel buffer length MUST equal `width * height * 4` bytes for `Rgba8*` formats.
- The vertex attribute at location 2 carries the UV in `.xy` (the example reuses the color field to pack UV for simplicity).

## Data Flow <a name="data-flow"></a>

Rendering the image requires two independent inputs. The camera places the
mesh in the window, and the texture group supplies the image sampled by
each fragment. Organize them into two bind groups so the camera can update
with the viewport while the checkerboard stays available.

```
CPU pixels → TextureBuilder → GPU texture
SamplerBuilder → GPU sampler
Set 0: sampled texture (binding 1) + sampler (binding 2)
Set 1: camera view-projection uniform (binding 0)

World quad → camera → clip space
Render pass → SetPipeline → SetBindGroup (0) → SetBindGroup (1)
  → BindVertexBuffer → Draw (fragment samples texture)
```

The shader locations and pipeline layout order connect these two groups to
the stages that consume them.

## Implementation Steps <a name="implementation-steps"></a>

### Step 1 — Runtime and Component Skeleton <a name="step-1"></a>

The quad's mesh, texture, and sampler remain useful between frames, while
the camera responds to the size of the render target. Keep the resources
in component state so the renderer can reuse them whenever it draws.

Create the example component and import the shared demo camera.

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
      BindGroupLayoutBuilder,
    },
    buffer::BufferBuilder,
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
    texture::{
      SamplerBuilder,
      TextureBuilder,
      TextureFormat,
    },
    vertex::{
      ColorFormat,
      Vertex,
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
    ApplicationRuntime,
    ApplicationRuntimeBuilder,
  },
};
use lambda_demos_render::camera::SceneCamera;

pub struct TexturedQuadExample {
  shader_vs: Shader,
  shader_fs: Shader,
  mesh: Option<Mesh>,
  render_pipeline: Option<ResourceId>,
  render_pass: Option<ResourceId>,
  bind_group: Option<ResourceId>,
  /// Fitted view and its shared uniform, initialized on attachment.
  camera: Option<SceneCamera>,
  /// Current physical target width. Zero suspends the pass.
  width: u32,
  /// Current physical target height. Zero suspends the pass.
  height: u32,
}

impl Default for TexturedQuadExample {
  fn default() -> Self {
    let mut shader_builder = ShaderBuilder::new();
    let shader_vs = shader_builder.build(VirtualShader::Source {
      source: VERTEX_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Vertex,
      entry_point: "main".to_string(),
      name: "textured-quad".to_string(),
    });
    let shader_fs = shader_builder.build(VirtualShader::Source {
      source: FRAGMENT_SHADER_SOURCE.to_string(),
      kind: ShaderKind::Fragment,
      entry_point: "main".to_string(),
      name: "textured-quad".to_string(),
    });

    return Self {
      shader_vs,
      shader_fs,
      mesh: None,
      render_pipeline: None,
      render_pass: None,
      bind_group: None,
      camera: None,
      width: 0,
      height: 0,
    };
  }
}
```

The `Default` constructor creates the shader objects described in Step 2 and
initializes the physical dimensions to zero. Register the component with
a windowed runtime so attachment can take place once the GPU and surface
are ready.

```rust
fn main() {
  let runtime: ApplicationRuntime =
    ApplicationRuntimeBuilder::new("Textured Quad Example")
      .with_window_configured_as(|builder| {
        builder.with_dimensions(800, 600).with_name("Textured Quad")
      })
      .with_component(|runtime, example: TexturedQuadExample| {
        (runtime, example)
      })
      .build();

  start_runtime(runtime);
}
```

After `on_attach` creates the GPU resources, the component can use its
retained state to render the textured quad and respond to resize events.

### Step 2 — Vertex and Fragment Shaders <a name="step-2"></a>

To associate an image with geometry, each vertex needs texture coordinates
(UV), which identify a location in the texture. The vertex shader projects
the position and passes UV to the fragment shader, allowing each fragment
to sample the corresponding part of the image.

Define the shaders in `textured_quad.rs`. Reserve set 0, bindings 1 and 2,
for the texture and sampler. The camera occupies set 1, binding 0, so these
resources can be configured independently.

```rust
const VERTEX_SHADER_SOURCE: &str = r#"
#version 450
layout(set = 1, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout (location = 0) in vec3 vertex_position;
layout (location = 2) in vec3 vertex_color; // uv packed into .xy

layout (location = 0) out vec2 v_uv;

void main() {
  gl_Position = camera.view_projection * vec4(vertex_position, 1.0);
  v_uv = vertex_color.xy;
}

"#;

const FRAGMENT_SHADER_SOURCE: &str = r#"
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

The shader declarations now describe the resources that the pipeline
expects. At the start of `on_attach`, obtain the physical surface
dimensions, create the shared camera and render pass, and compile the
shaders for pipeline construction.

```rust
logging::info!("Attaching TexturedQuadExample");

// Build render pass and shaders
(self.width, self.height) = render_context.surface_size();
let camera = SceneCamera::new(render_context)?;

let render_pass = RenderPassBuilder::new()
  .with_label("textured-quad-pass")
  .build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
  );

let mut shader_builder = ShaderBuilder::new();
let shader_vs = shader_builder.build(VirtualShader::Source {
  source: VERTEX_SHADER_SOURCE.to_string(),
  kind: ShaderKind::Vertex,
  entry_point: "main".to_string(),
  name: "textured-quad".to_string(),
});
let shader_fs = shader_builder.build(VirtualShader::Source {
  source: FRAGMENT_SHADER_SOURCE.to_string(),
  kind: ShaderKind::Fragment,
  entry_point: "main".to_string(),
  name: "textured-quad".to_string(),
});
```

Keep `camera`, `render_pass`, `shader_vs`, and `shader_fs` in scope
through Steps 3–7. The next steps supply the geometry and texture
resources expected by these shaders.

### Step 3 — Mesh Data and Vertex Layout <a name="step-3"></a>

The fragment shader can sample the checkerboard only when it receives the
correct coordinates across the quad. Give each corner a world-space
position and matching UV so interpolation covers the texture between the
corners.

Build two triangles to form the quad. The mesh type carries texture
coordinates in the `.xy` components of the color attribute at location 2.

```rust
// Quad vertices (two triangles), uv packed into vertex.color.xy
let vertices: [Vertex; 6] = [
  VertexBuilder::new()
    .with_position([-0.5, -0.5, 0.0])
    .with_normal([0.0, 0.0, 1.0])
    .with_color([0.0, 0.0, 0.0])
    .build(), // uv (0,0)
  VertexBuilder::new()
    .with_position([0.5, -0.5, 0.0])
    .with_normal([0.0, 0.0, 1.0])
    .with_color([1.0, 0.0, 0.0])
    .build(), // uv (1,0)
  VertexBuilder::new()
    .with_position([0.5, 0.5, 0.0])
    .with_normal([0.0, 0.0, 1.0])
    .with_color([1.0, 1.0, 0.0])
    .build(), // uv (1,1)
  VertexBuilder::new()
    .with_position([-0.5, -0.5, 0.0])
    .with_normal([0.0, 0.0, 1.0])
    .with_color([0.0, 0.0, 0.0])
    .build(), // uv (0,0)
  VertexBuilder::new()
    .with_position([0.5, 0.5, 0.0])
    .with_normal([0.0, 0.0, 1.0])
    .with_color([1.0, 1.0, 0.0])
    .build(), // uv (1,1)
  VertexBuilder::new()
    .with_position([-0.5, 0.5, 0.0])
    .with_normal([0.0, 0.0, 1.0])
    .with_color([0.0, 1.0, 0.0])
    .build(), // uv (0,1)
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
```

The resulting mesh contains six vertices and their attribute descriptors.
Keep it available until pipeline creation in Step 7, then store it on the
component for drawing.

### Step 4 — Build a 2D Texture (Checkerboard) <a name="step-4"></a>

The quad now describes where to sample an image, but it needs actual
pixel data. A procedurally generated checkerboard provides a recognizable
pattern that makes it easy to verify texture orientation and filtering.

Generate a 64 × 64 checkerboard on the CPU and upload it as an sRGB texture.

```rust
// Create a small checkerboard texture
let tex_w = 64u32;
let tex_h = 64u32;
let mut pixels = vec![0u8; (tex_w * tex_h * 4) as usize];
for y in 0..tex_h {
  for x in 0..tex_w {
    let i = ((y * tex_w + x) * 4) as usize;
    let checker = ((x / 8) % 2) ^ ((y / 8) % 2);
    let c = if checker == 0 { 40 } else { 220 };
    pixels[i] = c; // R
    pixels[i + 1] = c; // G
    pixels[i + 2] = c; // B
    pixels[i + 3] = 255; // A
  }
}

let texture = TextureBuilder::new_2d(TextureFormat::Rgba8UnormSrgb)
  .with_size(tex_w, tex_h)
  .with_data(&pixels)
  .with_label("checkerboard")
  .build(render_context.gpu())
  .expect("Failed to create texture");
```

The texture builder uploads four bytes for each pixel. Choosing an sRGB
format allows sampling to decode the stored color values into linear
space for rendering.

### Step 5 — Create a Sampler <a name="step-5"></a>

As the quad grows or shrinks on screen, several fragments can sample
between the texture's pixels. A sampler determines how those values are
filtered and what happens at the edges of the image.

Create a sampler using linear filtering and clamp-to-edge addressing.

```rust
let sampler = SamplerBuilder::new()
  .linear_clamp()
  .with_label("linear-clamp")
  .build(render_context.gpu());
```

Linear filtering interpolates neighboring samples when the image is
scaled. Clamping keeps samples near the boundary within the checkerboard.

### Step 6 — Bind Group Layout and Bind Group <a name="step-6"></a>

The texture and sampler exist as GPU resources, but the fragment shader
can access them only through the binding locations it declared in Step 2.
Create a layout describing the texture and sampler and a bind group
containing their actual resources.

```rust
// Layout: binding(1) texture2D, binding(2) sampler
let layout = BindGroupLayoutBuilder::new()
  .with_sampled_texture(1)
  .with_sampler(2)
  .build(render_context.gpu());

let bind_group = BindGroupBuilder::new()
  .with_layout(&layout)
  .with_texture(1, &texture)
  .with_sampler(2, &sampler)
  .build(render_context.gpu());
```

The two resources now occupy set 0, bindings 1 and 2. Reserve set 1 for the
camera's separate layout so updating the camera can leave the sampling
group in place.

### Step 7 — Create the Render Pipeline <a name="step-7"></a>

The pipeline needs to know how the GPU will receive both kinds of data for
the draw. Assemble the mesh layout, render pass, and compiled shaders,
then provide the texture layout first and the camera layout second to
match their declared set indices.

Attach the resources and retain the camera to complete `on_attach`.

```rust
let pipeline = RenderPipelineBuilder::new()
  .with_culling(CullingMode::None)
  .with_layouts(&[&layout, camera.layout()])
  .with_buffer(
    BufferBuilder::build_from_mesh(&mesh, render_context.gpu())
      .expect("Failed to create vertex buffer"),
    mesh.attributes().to_vec(),
  )
  .build(
    render_context.gpu(),
    render_context.surface_format(),
    render_context.depth_format(),
    &render_pass,
    &shader_vs,
    Some(&shader_fs),
  );

self.render_pass = Some(render_context.attach_render_pass(render_pass));
self.render_pipeline = Some(render_context.attach_pipeline(pipeline));
self.bind_group = Some(render_context.attach_bind_group(bind_group));
self.mesh = Some(mesh);
self.shader_vs = shader_vs;
self.shader_fs = shader_fs;

self.camera = Some(camera);
return Ok(ComponentResult::Success);
```

The pipeline now accepts the texture group at set 0 and the camera group
at set 1. The component retains the mesh, shader handles, and registered
resources so each frame can select them by ID.

### Step 8 — Record Draw Commands <a name="step-8"></a>

A rectangular target could stretch a quad if its horizontal and vertical
scales differed. This demo uses a centered square render area within the
physical surface so its sampling demonstration stays centered on either
a wide or tall window.

Calculate the square using the smaller physical dimension. Prepare the
camera for that target, including its offset, and allow an empty surface
to suspend rendering. Bind set 0 for sampling and set 1 for the camera
before drawing the quad.

```rust
fn on_render(
  &mut self,
  render_context: &mut lambda::render::RenderContext,
) -> Vec<RenderCommand> {
  let side = self.width.min(self.height);
  let target = ViewportBuilder::new()
    .with_coordinates(
      ((self.width - side) / 2) as i32,
      ((self.height - side) / 2) as i32,
    )
    .build(side, side);
  let Some((viewport, bind_camera)) =
    self.camera.as_mut().and_then(|camera| {
      return camera.prepare(render_context, target, 1);
    })
  else {
    return Vec::new();
  };

  let pipeline = self.render_pipeline.expect("pipeline not set");
  return vec![
    RenderCommand::BeginRenderPass {
      render_pass: self.render_pass.expect("render pass not set"),
      viewport,
    },
    RenderCommand::SetPipeline { pipeline },
    RenderCommand::SetBindGroup {
      set: 0,
      group: self.bind_group.expect("bind group not set"),
      dynamic_offsets: vec![],
    },
    bind_camera,
    RenderCommand::BindVertexBuffer {
      pipeline,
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

The camera projects the quad into the centered square target while the
fragment shader samples the checkerboard across its surface. The target
origin is accounted for by the camera and viewport, keeping the quad centered
as the window changes shape.

### Step 9 — Handle Window Resize <a name="step-9"></a>

The square viewport calculation depends on the current size of the surface.
When the user resizes the window, record the physical dimensions so the
next draw can recalculate the square and its center.

Subscribe to window events and retain the reported size.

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

Each frame can now prepare the camera for the new centered target. If the
target temporarily becomes empty, the component returns no draw commands
until a usable size is available again.

## Validation <a name="validation"></a>

The checkerboard makes texture orientation, filtering, and the quad's aspect
ratio easy to inspect. Compare the scene across window sizes to verify the
camera and sampling groups work together.

- Build: `cargo build -p lambda-demos-render --bin textured_quad`
- Run: `cargo run -p lambda-demos-render --bin textured_quad`
- Expect a centered square quad with a gray checkerboard. Resize through
  portrait and landscape sizes, then minimize and restore. The checkerboard
  keeps its square aspect ratio, stays centered, and filters smoothly.

## Notes <a name="notes"></a>

- sRGB vs linear formats: `Rgba8UnormSrgb` SHOULD be used for color images so sampling converts to linear space automatically. Use non‑sRGB formats (for example, `Rgba8Unorm`) for data textures like normal maps.
- Binding indices: The `BindGroupLayout` and `BindGroup` indices MUST match shader `set` and `binding` qualifiers. Mismatches surface as validation errors.
- Vertex attributes: Packing UV into the color slot is a simplification for the example. Defining a dedicated UV attribute at its own location is RECOMMENDED for production code.
- Filtering and addressing: `linear_clamp` sets linear min/mag and clamp‑to‑edge. Pixel art MAY prefer `nearest_*`. Tiling textures SHOULD use `Repeat` address modes.
- Pipeline layout: Include all used layouts via `.with_layouts(...)` when creating the pipeline; otherwise binding state is incomplete at draw time.

## Conclusion <a name="conclusion"></a>

A simple six-vertex mesh now displays a detailed checkerboard through a
texture and sampler group. The sampling resources determine the image's
appearance, while the camera and centered square viewport determine where
the quad appears. Those responsibilities remain separate when the window
resizes.

## Putting It Together <a name="putting-it-together"></a>

- Full reference: `demos/render/src/bin/textured_quad.rs`
- Minimal differences: the example includes empty `on_detach` and `on_update` hooks and a log line in `on_attach`.

## Exercises <a name="exercises"></a>

- Exercise 1: Nearest filtering
  - Replace `linear_clamp()` with `nearest_clamp()` and observe sharper scaling.
- Exercise 2: Repeat addressing
  - Change UVs to extend beyond `[0, 1]` and use repeat addressing to tile the checkerboard.
- Exercise 3: Load an image file
  - Decode a PNG into RGBA bytes (any Rust image decoder) and upload with `TextureBuilder::new_2d`.
- Exercise 4: Vertical flip
  - Flip UV.y to compare conventions; document expected orientation.
- Exercise 5: Dual‑texture blend
  - Bind two textures and blend them in the fragment shader based on UV.
- Exercise 6: Mipmap exploration (conceptual)
  - Discuss artifacts without mipmaps and how multiple levels would improve minification.

## Changelog <a name="changelog"></a>

- 0.5.1 (2026-12-22): Explain implementation problems, rationale, and observable outcomes throughout the tutorial.
- 0.5.0 (2026-12-22): Add camera set 1 while retaining the texture group and centered square viewport.
- 0.4.2 (2026-02-05): Update demo commands and reference paths for `demos/`.
- 0.4.1 (2026-01-16): Replace `on_event` resize handling with `event_mask()` and `on_window_event`.
- 0.4.0 (2025-12-15): Update builder API calls to use `render_context.gpu()` and add `surface_format`/`depth_format` parameters to `RenderPassBuilder` and `RenderPipelineBuilder`.
- 0.3.3 (2025-11-10): Add Conclusion section summarizing outcomes; update metadata and commit.
- 0.3.2 (2025-11-10): Add narrative explanations after each code block; clarify lifecycle and binding flow.
- 0.3.1 (2025-11-10): Align with example; add shader constants; attach resources; fix variable names; add missing section.
- 0.3.0 (2025-11-01): Initial draft aligned with `demos/render/src/bin/textured_quad.rs`.
