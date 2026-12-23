---
title: "Lambda graphics backend checks"
document_id: "wgpu-support-2025-09-24"
status: "living"
created: "2025-09-24T04:48:39Z"
last_updated: "2026-12-22T21:46:00Z"
version: "0.2.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "c65ec6aac41ba32aae2e43a0377c62886a910a65"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["guide", "rendering", "wgpu"]
---

# Lambda graphics backend checks

Lambda uses wgpu and naga by default. See the [rendering guide][guide]
for the dependency changelist, window lifecycle, GLSL examples and
render commands. Use the [feature catalog][features] to check backend
aliases and the cost of optional validation and profiling.

## Check the active backend

Build the [minimal example][minimal] to exercise the default desktop
adapter and run the [triangle demo][triangle] with validation enabled.

```sh
cargo run --locked -p lambda-rs --example minimal
cargo run --locked -p lambda-demos-render --features validation-all --bin triangle
```

The default desktop instance considers Vulkan, Metal and DirectX 12.
The platform's `InstanceBuilder::with_backends` restricts the candidate
set. For example, select `Backends::GL` explicitly to test OpenGL.
Enabling a backend feature alone can leave another adapter selected.

These tests require a graphics driver. The first selects GL and checks
the rendered pixels. The second uses a primary backend and checks
per-draw timings when the device supports them.

```sh
cargo test --locked -p lambda-rs-platform --features wgpu-with-gl \
  --lib gl_render_readback -- --ignored --nocapture
cargo test --locked -p lambda-rs-platform \
  --features profile-gpu-draw-timestamps \
  --lib wgpu::gpu::headless::headless_draw_clock \
  -- --exact --ignored --nocapture
```

Check that each command runs one test, prints the expected adapter and
reports a white reference row. An empty timing list is valid on adapters
without in-pass timestamps. Lambda still requires immediate data support
for device creation.

## Migrating platform integrations

Applications normally use `lambda::runtimes::ApplicationRuntimeBuilder`
or [direct window callbacks][direct]. For code that calls
`lambda-rs-platform` itself, the following interfaces changed.

- `LoopBuilder::build`, `run_forever` and `run_forever_with_policy` return
  results. Use `run_active` for initialization on first resume.
  `LoopPublisher::publish_event` returns the undelivered event on failure.
- Pass properties to `WindowHandleBuilder::new(properties)` and call
  `build(target)?` on the active loop. Query `target.primary_monitor()`
  or `target.available_monitors()` inside the callback. The window handle
  uses shared ownership so a surface can retain the native window.
- Borrow `Surface` mutably for `acquire_next_frame` so it can remember
  a lost surface until reconfiguration. `Gpu::submit` returns whether
  the queue accepted the work. Only present an acquired frame after a
  successful submission. `try_flush_pending_uploads` distinguishes an idle
  queue from a failed transfer.
- `ShaderCompiler::try_compile_into_binary` provides recoverable diagnostics.
  Use `ShaderBuilder::try_build` in application code.

## Changelog

- 2026-12-22 (v0.2.0) — Replace the experimental backend instructions
  with the current defaults, platform changes and explicit driver checks.

[guide]: rendering.md#dependency-migration
[direct]: rendering.md#direct-windows
[features]: features.md#lambda-rs
[minimal]: ../crates/lambda-rs/examples/minimal.rs
[triangle]: ../demos/render/src/bin/triangle.rs
