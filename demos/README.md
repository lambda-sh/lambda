---
title: "Demo Crates"
document_id: "demo-crates-readme-2026-02-04"
status: "draft"
created: "2026-02-04T00:00:00Z"
last_updated: "2026-12-21T00:41:00Z"
version: "0.1.3"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "097a6d9326988c5db3b12ed0ac04c8681aaae39c"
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

## Bounded Runs

Pass `--frames N` to a physics, rendering, or minimal demo to stop after
`N` update cycles. Hidden windows still count updates. A frame limit
overrides the collision demo's automatic 90-update default. Without the
flag, the demo keeps its normal interactive or scripted behavior.

On macOS and Linux, run batches from the workspace root with Python 3.
Build first and pass the executable paths directly so the supervisor
can measure and stop the processes that own the windows.

```bash
cargo build -p lambda-demos-physics --bins
python3 scripts/run_benchmarks.py --frames 90 --timeout 30 --memory-mib 1024 \
  target/debug/physics_falling_quad target/debug/physics_rigid_bodies_2d \
  target/debug/physics_collision_events_2d
```

The runner permits one batch per workspace. It waits for each process
to exit before starting another. By default it allows 120 seconds and
1,024 mebibytes of resident memory per process. It samples memory about
every 100 milliseconds, so a process can briefly exceed the limit.
A timeout, memory limit, monitoring failure, or interruption stops the
active process group. Any failed run ends the batch.

For a prebuilt `profiler_overhead` binary, also pass `--scene` and
`--mode`. The runner prints its diagnostics to standard error, keeping
standard output available for benchmark data. Keep measured rendering
windows visible so the benchmark can verify every presentation.

## Workspace Behavior

- `cargo build` at the repository root MUST NOT build demo crates.
- `cargo build -p <demo-package>` MUST build the selected demo crate.

## Changelog

- 0.1.3 (2026-12-21) — Document frame limits and supervised benchmark runs.
