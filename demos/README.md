---
title: "Demo Crates"
document_id: "demo-crates-readme-2026-02-04"
status: "draft"
created: "2026-02-04T00:00:00Z"
last_updated: "2026-12-19T20:59:25Z"
version: "0.1.3"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "0866429912b15e2385e83d0d7c1c8be22c7e671c"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["demos", "guide"]
---

# Demos

## Overview

This directory contains runnable demo crates that showcase `lambda-rs`.

Demo crates are included in the workspace `members` but excluded from
`default-members`. This keeps `cargo build` fast while keeping demos available
via the `-p <package>` flag.

Minimal reference examples remain in `crates/lambda-rs/examples/` for
documentation and rustdoc usage.

## Layout (Target)

```
demos/
  audio/    # Audio-focused demos (output device, decoding)
  minimal/  # Smallest window + render context demo
  physics/  # Physics demos (2D rigid bodies, colliders)
  render/   # Rendering demos (validation flags, advanced passes)
```

## Running Demos

Minimal demo:

```bash
cargo run -p lambda-demos-minimal --bin minimal
```

Audio demos (audio support enabled by default):

```bash
cargo run -p lambda-demos-audio --bin sine_wave
cargo run -p lambda-demos-audio --bin sound_buffer
cargo run -p lambda-demos-audio --bin play_sound
```

Physics demos (requires `physics-2d`, enabled by default in the demo crate):

```bash
cargo run -p lambda-demos-physics --bin physics_falling_quad
cargo run -p lambda-demos-physics --bin physics_rigid_bodies_2d
cargo run -p lambda-demos-physics --bin physics_colliders_2d
```

Render demos:

```bash
cargo run -p lambda-demos-render --bin triangle
cargo run -p lambda-demos-render --bin triangles
cargo run -p lambda-demos-render --bin immediates
cargo run -p lambda-demos-render --bin indexed_multi_vertex_buffers
cargo run -p lambda-demos-render --bin instanced_quads
cargo run -p lambda-demos-render --bin textured_quad
cargo run -p lambda-demos-render --bin textured_cube
cargo run -p lambda-demos-render --bin uniform_buffer_triangle
cargo run -p lambda-demos-render --bin offscreen_post
cargo run -p lambda-demos-render --bin reflective_room
```

Render demos with validation enabled (feature passthrough to `lambda-rs`):

```bash
cargo run -p lambda-demos-render --bin triangle --features validation
cargo run -p lambda-demos-render --bin triangle --features validation-strict
cargo run -p lambda-demos-render --bin triangle --features validation-all
```

### Input mapping

The [input mapping demo](render/src/bin/input_mapping.rs) requires the
`input-mapping` feature. Run it from the workspace root.

```sh
cargo run -p lambda-demos-render --features input-mapping --bin input_mapping
```

- Hold D or Right to move the marker right. Add A or Left to stop. Release
  the rightward key to move left.
- Hold Space and click the left mouse button. The counter increments once.
  Release both controls before starting another selection.
- Drag across the window. Each press and release in the log should match
  the preceding movement sample in physical pixels.
- Switch windows while holding a movement key and release it outside the
  demo. The marker should remain still when the window regains focus.

The default loop uses `Poll`. Append `-- wait` to update on events or
`-- wait-until` to request 60 updates per second. In `Wait` mode, check
selection on each wakeup. Continuous motion requires regular updates.

## Workspace Behavior

- `cargo build` at the repository root MUST NOT build demo crates.
- `cargo build -p <demo-package>` MUST build the selected demo crate.

## Changelog

- 0.1.3 (2026-12-19) — Add the input mapping demo, controls, and loop
  policy options.
