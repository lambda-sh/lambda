---
title: "Viewport and Scissor"
document_id: "rendering-viewport-and-scissor-2026-12-23"
status: "living"
created: "2026-12-23T23:09:18Z"
last_updated: "2026-12-26T18:09:36Z"
version: "0.3.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "9c14dff06b4bee6ca6ee243c2bafdb2a849450ec"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["spec", "rendering", "viewport", "scissor"]
---

# Viewport and Scissor

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
  - [Behavior](#behavior)
  - [Validation and Errors](#validation-and-errors)
  - [Cargo Features](#cargo-features)
  - [Environment Variables](#environment-variables)
- [Constraints and Rules](#constraints-and-rules)
- [Performance Considerations](#performance-considerations)
- [Requirements Checklist](#requirements-checklist)
- [Verification and Testing](#verification-and-testing)
  - [Automated checks](#automated-checks)
  - [Benchmark checks](#benchmark-checks)
  - [Manual checks](#manual-checks)
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

A scrollable panel needs a fixed coordinate system while its clip changes.
Each pass has one viewport and one independent scissor. Starting a pass
sets both. Subsequent commands can change either rectangle or reset both.
The [rendering guide](../../rendering.md#viewport-and-scissor) shows how
to clip a draw.

## Scope

The contract covers surface and offscreen passes, indexed and non-indexed
draws, validation, and migration from older commands. Camera
projection, input routing, nested clip stacks, and simultaneous viewport
arrays are outside its scope.

## Terminology

- A **viewport** maps normalized device coordinates to a rectangle in
  physical pixels and maps depth into a specified range.
- A **scissor** limits which pixels a draw may update. It leaves the
  projection, depth mapping, and [camera picking](camera-2d.md) unchanged.
- The **destination** is the surface or offscreen target selected for
  this pass. Its top left is the origin for both rectangles.

## Architecture Overview

[Command dispatch](../../../crates/lambda-rs/src/render/mod.rs) and text
preparation decode the same updates. The
[pass encoder](../../../crates/lambda-rs/src/render/encoder.rs) validates
the entire update before issuing either setter on the
[platform pass](../../../crates/lambda-rs-platform/src/wgpu/render_pass.rs).

Both types live in the
[viewport module](../../../crates/lambda-rs/src/render/viewport.rs).
The render context resolves the destination for each pass and supplies
its physical dimensions through `RenderPassDestinationInfo`. It uses the
configured surface extent for a window pass and `OffscreenTarget::size()`
for an [offscreen pass](offscreen-render-targets-and-multipass.md).
The encoder checks the values against that extent before calling the
platform. This keeps backend types private and catches commands recorded
before a resize or target replacement.

## Design

### API Surface

Both pass commands take a `Viewport`. The `lambda::render::viewport`
module also provides a clip without depth fields.

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScissorRect {
  pub x: u32,
  pub y: u32,
  pub width: u32,
  pub height: u32,
}
```

`ScissorRect::from(&viewport)` copies only the pixel rectangle. The
`RenderCommand` variants own their values. Clone a viewport when the
caller needs to retain it.

| Variant                                        | Method on `RenderPassEncoder`         |
| ---------------------------------------------- | ------------------------------------- |
| `SetViewport { viewport: Viewport }`           | `set_viewport(&Viewport)`             |
| `SetScissor { rect: ScissorRect }`             | `set_scissor(&ScissorRect)`           |
| `SetViewportAndScissor { viewport: Viewport }` | `set_viewport_and_scissor(&Viewport)` |

Each method takes `&mut self` and returns `Result<(), RenderPassError>`.

### Behavior

Each pass MUST start with fresh state. For a viewport `V`, `rect(V)`
denotes its pixel rectangle without depth. A successful command takes
effect in order for subsequent `Draw` and `DrawIndexed` commands.

| Command                        | Viewport  | Scissor   |
| ------------------------------ | --------- | --------- |
| `BeginRenderPass` with V       | V         | rect(V)   |
| `BeginRenderPassTo` with V     | V         | rect(V)   |
| `SetViewport` with V           | V         | Unchanged |
| `SetScissor` with S            | Unchanged | S         |
| `SetViewportAndScissor` with V | V         | rect(V)   |
| Pipeline or resource change    | Unchanged | Unchanged |
| `EndRenderPass`                | Discarded | Discarded |

The viewport maps normalized corners `(-1, +1)` and `(+1, -1)` to the
top left and bottom right edges. Depth maps linearly from `[0, 1]` to
`[min_depth, max_depth]`. A new scissor replaces the previous clip
without changing either mapping. It MAY extend beyond the viewport
within the destination. Disjoint rectangles produce no covered pixels.
Neither rectangle restricts attachment clears at pass begin.

When `text-rendering` is enabled, [text preparation](text-rendering.md#behavior)
and encoding MUST observe the same rectangle changes in command order.
A text clip intersects the destination, viewport, and current scissor.
After drawing text, restore the caller's clip even if it differs from
the viewport.

For example, this command list selects a panel on an 800 × 600
surface. The pipeline generates a triangle covering the full viewport
from vertex indices. Moving the viewport to the right half preserves
the 200 × 400 clip at its original destination coordinates.

```rust
use lambda::render::{
  command::RenderCommand,
  viewport::{ScissorRect, ViewportBuilder},
  ResourceId,
};

/// Records a clipped triangle on an 800 × 600 surface.
///
/// # Arguments
/// - `render_pass` - Attached surface pass.
/// - `pipeline` - Attached full-viewport triangle pipeline.
///
/// # Returns
/// Commands that preserve the panel clip as the viewport moves.
pub fn panel(render_pass: ResourceId, pipeline: ResourceId) -> Vec<RenderCommand> {
  let surface = ViewportBuilder::new().build(800, 600);
  let right = ViewportBuilder::new().with_coordinates(400, 0).build(400, 600);
  let clip = ScissorRect { x: 500, y: 100, width: 200, height: 400 };

  return vec![
    RenderCommand::BeginRenderPass { render_pass, viewport: surface },
    RenderCommand::SetPipeline { pipeline },
    RenderCommand::SetScissor { rect: clip },
    RenderCommand::SetViewport { viewport: right },
    RenderCommand::Draw { vertices: 0..3, instances: 0..1 },
    RenderCommand::EndRenderPass,
  ];
}
```

Replacing `SetViewport` with `SetViewportAndScissor` in this example
allows the draw to cover the entire right half.

### Validation and Errors

The encoder MUST check the initial viewport and each update in every
build. These checks define which commands Lambda accepts. Perform them
before changing either rectangle, including for a combined update.

1. Require positive width and height for both rectangles. Compute right
   and bottom edges with checked addition or wider integers. Reject
   overflow or an edge beyond the destination. An exact fit is valid.
2. For a viewport, require finite values with
   `0.0 <= min_depth <= max_depth <= 1.0`. Equal endpoints are valid.
   A scissor has no depth check.

For [`SetScissors`](#compatibility-and-migration), check the slot and
entry count first. Validate only the pixel bounds of its single entry.

On failure return `RenderPassError::Validation` without applying any
part of that command. Identify the command, offending values, violated
rule, and destination dimensions. For example, a scissor starting at
`x = 60` with width 8 exceeds a 64 × 32 target by four pixels.

`RenderContext::try_render` MUST report the first encoding failure as
`RenderError::Configuration` and discard the entire command buffer,
including earlier passes in that list. No frame from the list is
presented. This does not undo separately queued uploads. `render` keeps
its existing error logging behavior. Rebuild the list against the
current target before retrying. If a panel has no visible area, omit its
draw instead of submitting a zero-sized scissor.

### Cargo Features

Rectangle checks require no Cargo feature. They are part of the command
contract, including in release builds with optional validation
disabled. The existing flags in the [feature catalog](../../features.md)
keep their current defaults.

| Existing feature in `lambda-rs`    | Debug / release default | Role and expected cost                                         |
| ---------------------------------- | ----------------------- | -------------------------------------------------------------- |
| `render-validation-encoder`        | Checks on / off         | Additional encoder checks per draw. No extra rectangle checks. |
| `render-validation-render-targets` | Checks on / off         | Attachment compatibility checks at pass and pipeline setup.    |
| `profiling-render-detail`          | Off / off               | Clock reads and one event per timed operation during capture.  |
| `text-rendering`                   | Off / off               | Text preparation tracks both rectangles and clips each batch.  |

The existing `text` umbrella includes `text-rendering`, which enables
`text-layout`. Neither text nor profiling is required to use the commands.
Both validation flags default to off in Cargo. `debug_assertions`
activates their checks. `render-validation` includes the target checks,
`render-validation-strict` adds the encoder checks, and
`render-validation-all` includes both. `profiling-all` includes
`profiling-render-detail`, which enables `profiling-render`.

With render detail recording active, retain one
`render.command.set_viewport` event at pass initialization. Separate
updates emit `render.command.set_viewport` or `render.command.set_scissor`.
An explicit combined update emits one
`render.command.set_viewport_and_scissor` event. The deprecated
`SetScissors` command emits `render.command.set_scissor`. Preserve
command order and pass attribution.

### Environment Variables

None.

## Constraints and Rules

- Coordinates increase rightward and downward. Pixel bounds are
  half-open, `[x, x + width) × [y, y + height)`. A scissor origin is
  absolute within the destination, even when the viewport has an offset.
- `ViewportBuilder` retains its default depth of `0.0..=1.0` and clamps
  each negative origin to zero without shrinking the size. The encoder
  validates the resulting value, including edits to public fields.
  It MUST NOT silently shrink or reposition rectangles to fit.
- Bounds apply to the active attachment in physical pixels, including
  depth-only and multisampled passes. Sample count does not scale the
  dimensions. A surface resize does not resize an offscreen target.
- Record updates inside the pass. The renderer continues to warn and
  ignore updates outside a pass. An empty command list or zero-sized
  surface still returns `Ok(false)` before encoding.

## Performance Considerations

Each singular command stores one rectangle inline. Validation MUST take
constant work per update and allocate no heap memory on success. Draws
MUST NOT repeat these checks. A pass stores its destination dimensions
once. Only the deprecated `SetScissors` command requires a vector.

## Requirements Checklist

- [x] Each surface or offscreen pass starts with both rectangles set to
  its own viewport, regardless of the previous pass or window size.
- [x] Moving a viewport preserves the clip. Changing a scissor preserves
  the coordinate and depth mapping. A combined update replaces both.
- [x] A text draw respects the active clip and restores it for the next
  draw, including when the viewport has moved.
- [x] Invalid updates leave both rectangles intact in every build.
  Callers can identify the error, correct the list, and retry without
  presenting or submitting any pass from the rejected list.
- [x] `SetScissors` changes only the clip for one entry at slot zero.
  Unsupported slots and entry counts produce actionable errors.
- [x] Render detail records each rectangle command once, in order under
  its pass.
- [x] Successful validation takes constant work per update, allocates
  nothing, and adds no checks to subsequent draws.
- [x] The [rendering guide](../../rendering.md#viewport-and-scissor) and
  Rustdoc show how to preserve or reset a clip. Existing callers and
  exhaustive command matches compile after migration.

## Verification and Testing

### Automated checks

- **Pass boundaries.** In the [renderer tests](../../../crates/lambda-rs/src/render/mod.rs),
  narrow the scissor in a 64 × 32 surface pass. Begin a 16 × 16 offscreen
  pass, then return to the surface. Check the first draw of each pass
  against its own initial viewport and matching scissor. A rectangle
  17 pixels wide at the origin must fail only on the smaller target.
  Repeat with multisampling and a depth-only pass where supported.
- **Independent updates.** Record the platform calls for the
  [panel example](#behavior). Moving the viewport must leave the
  200 × 400 clip at (500, 100). Replacing only the clip must leave the
  viewport and depth range intact. Switch pipelines between updates
  and check both indexed and non-indexed draws.
- **Visible pixels.** Use the [offscreen readback fixture](../../../crates/lambda-rs/src/render/text/batch/tests.rs)
  with a cleared 800 × 600 target and a contrasting full-viewport triangle.
  In the panel example, (600, 300) changes and (450, 300) stays clear.
  With `SetViewportAndScissor`, both change. Disjoint rectangles leave
  the entire target clear.
- **Text clipping.** With `text-rendering`, place a glyph across the
  panel edge after moving the viewport. Apply a narrower text clip.
  Compare [text preparation](../../../crates/lambda-rs/src/render/text/submission.rs)
  with the rendered intersection. Rebind the ordinary pipeline and draw
  again. The second draw must reach the original panel edge without
  crossing it or retaining the narrower text clip.
- **Rectangle limits.** In unit tests, accept a rectangle touching the
  right and bottom edges. Reject zero width or height, one pixel past
  either edge, and origins near `u32::MAX` whose sums overflow. Test both
  axes on initial and subsequent state. Confirm that a negative builder
  origin clamps to zero without changing the requested size.
- **Depth and atomicity.** Accept equal endpoints and the full unit
  range. Reject reversed, out-of-range, infinite, and NaN endpoints.
  Record both setters during a combined update with valid coordinates
  but invalid depth. Expect [a validation error](#validation-and-errors),
  no setter calls, and both previous values intact.
- **Rejection and retry.** Record two passes, then replace only the
  second target with a smaller one. Check that `try_render` reports
  `RenderError::Configuration` with the command, invalid bounds, and
  new target size. Neither pass may reach the render queue or present.
  Rebuild the stale rectangle and verify both passes submit on retry.
- **Legacy scissor.** Test `SetScissors` at slots zero and one with
  zero, one, and two entries. Only one entry at slot zero succeeds.
  Check that it changes only the clip even with invalid depth fields.
  Other combinations must report the slot and count before reading
  any entry.
- **Caller compatibility.** Compile the [public example](#behavior)
  through the [integration suite](../../../crates/lambda-rs/tests/integration.rs)
  and check both migration paths in Rustdoc. Build the
  [OBJ loader](../../../tools/obj_loader/src/main.rs) and exercise the
  [downstream command match](../../../crates/lambda-rs/tests/text_features/consumer.rs)
  with and without text in the consumer. Confirm that a caller using
  `SetViewports` fails to compile and its replacement compiles.
- **Render detail.** Capture pass initialization, each singular command,
  and `SetScissors` in one pass. Compare the ordered
  event names and parent scopes with the [profiling contract](#cargo-features).
  Expect one event per operation, including the combined update, and
  no command events when detail recording is off.

Use a source checkout with the text fixtures and a working graphics
adapter for the GPU runs. The
[workspace matrix](../../../.github/workflows/compile_lambda_rs.yml) and
[coverage job](../../../.github/workflows/coverage.yml) include text runs.
They do not establish release behavior with each validation flag in
isolation or verify the render detail trace.

```sh
cargo test -p lambda-rs
cargo test -p lambda-rs --release --no-default-features
cargo test -p lambda-rs --release --features render-validation-encoder
cargo test -p lambda-rs --release --features render-validation-render-targets
cargo test -p lambda-rs --release --features render-validation-all
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test -p lambda-rs --features text-rendering
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test -p lambda-rs --features text
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test -p lambda-rs --lib \
  --features profiling-render-detail \
  render_context_builder_renders_surface_and_offscreen_passes
cargo test --workspace
```

### Benchmark checks

Measure the [validation cost](#performance-considerations) for 1,000
successful updates of each singular command. A change in draw count
alone must never increase rectangle validation work.

Run `viewport_validation_cost` in isolation in release mode with a GPU.
Warm the validator, prebuild commands and verify the allocation counter
with a known allocation outside the measured interval.
Count allocations during validation only. In a separate instrumented
run, count validation calls for the same updates with one and then
100 draws between updates. Exclude pass setup from both counts.

```sh
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test -p lambda-rs --release --lib \
  viewport_validation_cost \
  -- --test-threads=1 --nocapture
```

Require zero allocations and identical validation counts across draw
counts. Any allocation or increase with more draws is a regression.
A missing counter, failed allocation control, skipped run, or filter
matching zero tests leaves the result unverified.

### Manual checks

Headless tests cannot show whether window resizing and display scaling
keep the presented scene aligned. Use a desktop with a GPU and a
resizable window. Run the [textured quad](../../../demos/render/src/bin/textured_quad.rs)
and [offscreen post-processing](../../../demos/render/src/bin/offscreen_post.rs)
demos in turn.

```sh
cargo run -p lambda-demos-render --bin textured_quad
cargo run -p lambda-demos-render --bin offscreen_post
```

1. Resize the textured quad window from wide to tall. The checkerboard
   must stay square and centered. The clear margins must move from the
   sides to the top and bottom.
2. Move the window to a display with a different scale, when available.
   The square must remain centered without cropping. Record the scale
   change as unverified if only one scale is available.
3. Close the first demo and resize the offscreen demo. The post pass
   must cover the current window without stale strips. Minimize and
   restore the window. The scene must resume without rectangle errors.

## Compatibility and Migration

Both commands that begin a pass retain their signatures and initialize
both rectangles. A pass supports one viewport at a time.

- `RenderCommand::SetViewports` has been removed. Replace a single
  slot-zero update with `SetViewportAndScissor { viewport }` to preserve
  its behavior. Use `SetViewport { viewport }` to retain an existing clip.
  Remove the old variant from exhaustive matches.
- The deprecated `SetScissors` command MUST change only the clip.
  Inside a pass it MUST require `start_at == 0` and exactly one entry.
  Reject other inputs with a validation error reporting the supplied
  slot and count. Migrate to `SetScissor { rect: ScissorRect::from(&viewport) }`.
- For multiple views, issue a state change followed by the corresponding
  draw for each view.
- Direct encoder callers MUST handle the new results. Switch existing
  `set_viewport` calls that also reset clipping to
  `set_viewport_and_scissor`. Convert the `set_scissor` argument to
  `ScissorRect` and pass it by reference.
- The [OBJ loader](../../../tools/obj_loader/src/main.rs) relies on the
  initial viewport and binds the pipeline inside the pass.

## Changelog

- 2026-12-26 (v0.3.0) — Remove `SetViewports` and document how to preserve
  its combined viewport and scissor update.
- 2026-12-25 (v0.2.0) — Document the implemented commands and verification.
- 2026-12-25 (v0.1.1) — Define observable outcomes and separate automated,
  benchmark, and manual checks. Cover clip restoration after text draws.
- 2026-12-23 (v0.1.0) — Propose independent viewport and scissor state,
  destination checks, and migration from plural commands.
