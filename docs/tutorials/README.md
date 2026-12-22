---
title: "Tutorials Index"
document_id: "tutorials-index-2025-10-17"
status: "living"
created: "2025-10-17T00:20:00Z"
last_updated: "2026-12-22T19:20:52Z"
version: "0.11.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0ec26712aacf138ec021fb096206455e9615809a"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["index", "tutorials", "docs"]
---

These tutorials teach practical rendering and physics tasks in `lambda-rs`
through incremental builds based on the runnable demos.

Start with [Basic Triangle](rendering/basics/basic-triangle.md) to understand
how a camera preserves a scene's shape across different window sizes.
Continue through the 2D tutorials to learn how multiple objects reuse that
camera while supplying their own transforms, colors, or textures.

For scenes with depth, [Uniform Buffers](rendering/resources/uniform-buffers.md)
introduces the perspective adapter used in the 3D examples. When a rendering
effect needs access to the completed scene image, [Offscreen Post](rendering/techniques/offscreen-post.md)
shows how to render the scene to a texture and present it in a second pass.

The physics tutorials use the same camera to display world-space simulation
state, from fixed-timestep motion to rigid bodies and collision transitions.

For interactive camera controls, see the [2D camera demo instructions](../../demos/README.md#2d-camera).
The [camera specification](../specs/rendering/camera-2d.md) describes the
public `Camera`, `Camera2DBuilder`, and `CameraBinding` interfaces.

## Rendering

### Basics

- Basic Triangle: Vertex‑Only Draw — [rendering/basics/basic-triangle.md](rendering/basics/basic-triangle.md)
- Immediates: Draw Multiple 2D Triangles — [rendering/basics/immediates-multiple-triangles.md](rendering/basics/immediates-multiple-triangles.md)

### GPU Resources

- Uniform Buffers: Build a Spinning Triangle — [rendering/resources/uniform-buffers.md](rendering/resources/uniform-buffers.md)
- Textured Quad: Sample a 2D Texture — [rendering/resources/textured-quad.md](rendering/resources/textured-quad.md)
- Textured Cube: 3D Immediates + 2D Sampling — [rendering/resources/textured-cube.md](rendering/resources/textured-cube.md)

### Techniques

- Indexed Draws and Multiple Vertex Buffers — [rendering/techniques/indexed-draws-and-multiple-vertex-buffers.md](rendering/techniques/indexed-draws-and-multiple-vertex-buffers.md)
- Instanced Rendering: Grid of Colored Quads — [rendering/techniques/instanced-quads.md](rendering/techniques/instanced-quads.md)
- Offscreen Post: Render to a Texture and Sample to the Surface — [rendering/techniques/offscreen-post.md](rendering/techniques/offscreen-post.md)
- Reflective Room: Stencil Masked Reflections with MSAA — [rendering/techniques/reflective-room.md](rendering/techniques/reflective-room.md)

Browse all tutorials under `rendering/`.

## Physics

### Basics

- Physics 2D: Falling Quad (Kinematic) — [physics/basics/falling-quad-kinematic.md](physics/basics/falling-quad-kinematic.md)
- Physics 2D: Rigid Bodies (No Collisions) — [physics/basics/rigid-bodies-2d.md](physics/basics/rigid-bodies-2d.md)
- Physics 2D: Collision Events — [physics/basics/collision-events-2d.md](physics/basics/collision-events-2d.md)

Browse all tutorials under `physics/`.

Changelog

- 0.11.1 (2026-12-22): Clarify the learning paths through the rendering and physics tutorials.
- 0.11.0 (2026-12-22): Link the shared camera tutorial and perspective path and synchronize the index with migrated demos.
- 0.10.0 (2026-04-01): Add the 2D collision events physics tutorial.
- 0.9.0 (2026-02-13): Add rigid bodies physics tutorial.
- 0.8.0 (2026-02-07): Add physics tutorial section and first physics demo.
- 0.7.1 (2026-02-07): Group tutorials by feature area in the index.
- 0.7.0 (2026-01-05): Rename push constants tutorial to immediates for wgpu v28; update metadata.
- 0.6.0 (2025-12-29): Add offscreen post tutorial; update metadata and commit.
- 0.5.0 (2025-12-16): Add basic triangle and multi-triangle push constants tutorials; update metadata and commit.
- 0.4.0 (2025-11-25): Add Instanced Quads tutorial; update metadata and commit.
- 0.3.0 (2025-11-17): Add Reflective Room tutorial; update metadata and commit.
- 0.2.0 (2025-11-10): Add links for textured quad and textured cube; update metadata and commit.
- 0.1.0 (2025-10-17): Initial index with uniform buffers tutorial.
