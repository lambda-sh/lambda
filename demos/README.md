---
title: "Demo Crates"
document_id: "demo-crates-readme-2026-02-04"
status: "draft"
created: "2026-02-04T00:00:00Z"
last_updated: "2026-12-31T23:30:37Z"
version: "0.4.14"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "68bcc827b264ba5ace9b5d24fb0f61c380618190"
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
  profiler/ # Component traces, event delivery and shutdown checks
  render/   # Rendering demos (validation flags, advanced passes)
  shared/   # Camera framing shared by rendering and physics demos
```

## Running Demos

The [minimal demo](minimal/src/bin/minimal.rs) opens a window and creates
a render context. Close the window to exit. Use the
[profiler demo](#profiler-demo) to exercise application probes.

```bash
cargo run -p lambda-demos-minimal --bin minimal
```

Audio demos (audio support enabled by default):

```bash
cargo run -p lambda-demos-audio --bin sine_wave
cargo run -p lambda-demos-audio --bin sound_buffer -- crates/lambda-rs-platform/assets/audio/tone_s16_mono_44100.wav
cargo run -p lambda-demos-audio --bin play_sound
```

The sound-buffer demo verifies audio completion and prints the decoded size
and byte budget. Pass an optional second argument in bytes to override the
128 MiB default. For example, passing `65536` limits the decoded payload to
64 KiB. A malformed or truncated input or an exceeded budget produces a
nonzero exit status.

For overlapping sounds, enable the demo's `audio-mixer` feature, which
forwards `lambda-rs/audio-mixer`. Fetch the Git LFS audio fixtures and
select a default output device that supports 48 kHz stereo.

```sh
cargo run -p lambda-demos-audio --features audio-mixer --bin audio_mixer
```

Listen for a quiet, low-pitched loop and four faster effects. The loop
pauses and resumes while the effects continue. Master volume drops for
both sounds. The last effect finishes after the loop stops. The demo
prints `All voices retired` when all slots are free.

Physics demos (requires `physics-2d`, enabled by default in the demo crate):

```bash
cargo run -p lambda-demos-physics --bin physics_falling_quad
cargo run -p lambda-demos-physics --bin physics_rigid_bodies_2d
cargo run -p lambda-demos-physics --bin physics_colliders_2d
cargo run -p lambda-demos-physics --bin physics_collision_events_2d
```

The `physics-2d` feature supplies the world. Fixed-step scheduling is
part of the standard runtime. Return a clock from
`create_fixed_step_scheduler` to opt in per component. The demo helper
uses the world's full timestep and runs at most four ticks per update.
It drops excess whole ticks and carries fractional time forward.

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

### Native profiling

Select engine features and a launch mode to record a regular demo.
Rendering and physics demos stay interactive in every mode. Close the
window normally to finish the recording before reading the summary.

```sh
LAMBDA_PROFILE=manual cargo run -p lambda-demos-render --bin triangle \
  --features lambda-rs/profiling
cargo run -p lambda-profile-tool -- summary latest
```

Choose `automatic` for intermittent stalls, `rolling` for the final
window or `continuous` for longer traces. Unset `LAMBDA_PROFILE` or set
it to `off` to disable recording. Sessions default to
`.cache/lambda/profiles`. Use `LAMBDA_PROFILE_DIR` to change the directory.
The [feature guide](../docs/features.md#profiling) covers
`LAMBDA_PROFILE_DETAIL`, GPU controls and individual audio and physics
examples. Use the [hitch example](../crates/lambda-rs/examples/profile_hitch.rs)
for a deliberate delay and the [benchmarks](#bounded-runs) for independent
frame timing.

To reproduce the [native checks](../scripts/testing/verify_native_profiling.py),
use a device with pass timestamps and audio output. Keep each of the
eight windows visible for a few seconds, then close it to start the next
check. Allow at least 90 updates in the final physics window. The audio
demo plays a two-second tone and exits on its own.

The script compares presentations, draws and pass timings with the actual
update count. It checks physics steps and audio callbacks, verifies that
inactive runs write no recordings and checks for injected stalls. A
30-second timeout and a 768 MiB sampled memory limit guard each process.
The script removes temporary recordings after each check.

```sh
cargo build -p lambda-demos-render --bin offscreen_post --bin instanced_quads \
  --features lambda-rs/profiling,lambda-rs/profiling-render-detail \
  --features lambda-rs/profiling-gpu-detail,lambda-rs/profiling-render-errors
cargo build -p lambda-demos-physics --bin physics_collision_events_2d \
  --features lambda-rs/profiling,lambda-rs/profiling-physics-detail
cargo build -p lambda-demos-audio --bin sine_wave \
  --features lambda-rs/profiling-audio
python3 -B scripts/testing/verify_native_profiling.py target/debug
```

### Profiler demo

The [profiler demo](profiler/src/bin/profiler.rs) exercises the runtime
without submitting draws. It requires a display and a graphics device.
The window stays blank. Run six updates without recording, then repeat
with the same simulation and a manual capture.

```sh
cargo run -p lambda-demos-profiler --bin profiler -- --smoke --frames 6
cargo run -p lambda-demos-profiler --bin profiler \
  --features lambda-rs/profiling-runtime -- --capture --frames 6
```

The second command prints `Saved session` and a directory. Set `session`
to that directory and check the saved trace against the summary.

```sh
cargo run -p lambda-rs-profiler --example verify_component_trace -- "$session"
```

Each successful update records a `profiler.simulation` scope, a
`profiler.steps` counter of four and a `profiler.catch_up` marker.
The verifier also accepts earlier captures with `minimal.*` probe names.

- Add `--fail-first-update` to both the capture and verification commands
  to check that rendering skips the failed update and resumes on frame two.
  The demo saves the session and exits with status 1 for the intentional
  failure. Run the verifier separately using the printed session directory.
- Pass `--two-components --fail-attach --frames 1` to exercise a failed
  startup. The simulation rejects attachment. The observer still attaches
  and detaches once. The process reports the error without running an
  update or draw and exits with a failure status.
- Add `--two-components` to the capture to check shutdown listener order.
  For individual event, attach and detach scopes, enable
  `lambda-rs/profiling-runtime-detail` and pass `--runtime-detail`.
  This option implies `--capture`.
- Use `--frames N` alone to exercise the empty runtime. Omit the limit
  to close the window manually. Invalid arguments fail before launch.

The [runtime profiling guide](../docs/features.md#profiling) covers the
recording options. Run the display-dependent tests to check that each
successfully attached component detaches once. The tests also check that
attachment and final update errors reach the caller after trace publication.
See the [window lifecycle guide](../docs/rendering.md#runtime-and-window)
for the startup sequence.

```sh
cargo test -p lambda-demos-profiler --features lambda-rs/profiling-runtime-detail \
  --test profiling -- --ignored --test-threads=1
```

### Camera resources

The 2D rendering and physics scenes use
[`lambda::render::camera::CameraBinding`](../crates/lambda-rs/src/render/camera/binding.rs)
for the view uniform. Add its layout when building a pipeline, upload
the current camera when the view changes, and record its bind command
before scene draws. The demos share a [framing helper](shared/camera.rs)
that adjusts zoom to fit a two-unit square during resize.

The perspective examples continue to demonstrate their explicit
model-view-projection data paths through the shared camera interface.

### Physics scenes

The camera fits the same two-unit square in every window. Resize while
the simulation runs. Motion and contacts stay in world units.

- The [falling quad](physics/src/bin/physics_falling_quad.rs) bounces
  at a center height of −0.8 and remains square.
- In [rigid bodies](physics/src/bin/physics_rigid_bodies_2d.rs), press
  Space to push both dynamic bodies up. The static body remains fixed
  while the kinematic body moves and rotates.
- In [colliders](physics/src/bin/physics_colliders_2d.rs), check that
  circles remain round, the purple compound shape moves together, and
  objects touch the sloped ramp. Press Space to compare the two densities.
- In [collision events](physics/src/bin/physics_collision_events_2d.rs),
  wait for the ball to settle and change color. Check the terminal for
  `Collision Started`. Press Space to launch it and verify `Collision Ended`.

### GPU text and picking

Run [North Harbor](render/src/bin/text_rendering.rs) to compare screen
labels, an upright player name anchored to the map, and a street name that
rotates and scales with its road.

```sh
cargo run -p lambda-demos-render --features text --bin text_rendering
```

The `lambda-demos-render` alias `text` forwards `lambda-rs/text` and
enables this binary. It defaults to off in debug and release. The demo
loads its fonts once, retains layouts, and allocates glyph pages on demand.
It renders one full-size offscreen image and samples it for both views.
The demo chooses its own display scale. Each screen label uses physical
pixels for its origin and the selected scale for its size. A click in the
inset maps back into the offscreen image before hit testing. See the
[rendering guide](../docs/rendering.md#placement-and-picking) to apply
the same convention to your own layouts.

Run `git lfs pull` in a source checkout to fetch the original font files.
North Harbor first looks for `assets/fonts` beside its executable. If
that directory is absent, it uses [the demo assets](render/assets/fonts)
in the checkout. For a standalone copy, place the 13 TrueType files,
notices, licenses and checksums from that directory in `assets/fonts`
beside the binary. The [font inventory](render/assets/fonts/SOURCES.txt)
lists the sources. Only tests and benchmarks use the reduced fonts in
`fixtures`.

- Press `F` or Right Arrow to cycle through Noto Sans, OpenMono, Gohufont,
  Geist Pixel Square, Grid, Circle, Triangle, Line, and Datatype. Left
  Arrow steps back. Both directions wrap around. The header names the
  active face and shows a large `Aa` when space permits.
- Compare Hello World in the bold faces of Noto Sans, OpenMono and
  Gohufont. The five Geist Pixel shapes use separate regular faces.
  Datatype uses its default weight. Arabic stays in Noto Sans Arabic.
- Drag across the Arabic and Latin radio message in either view. Both
  copies show the same caret and selection. Narrow the window to wrap
  the message. The panel clips any lines that no longer fit.
- Compare the literal source with the Spans and Markup rows. Both show
  a larger `Café` and a cyan `7` in every family.
  Press `S` to cycle through 1×, 1.5× and 2× scale. Enlarge
  the window if the panel clips the controls at higher scales.
- Press `1` for automatic selection, `2` for bitmap coverage or `3` for
  signed distance fields. Watch the outlines of the moving street name.
- Press Space to pause or resume the 960-update camera route and `R` to
  reset its view. The live counter continues while the camera is paused.

### 2D camera

The [camera demo](render/src/bin/camera_2d.rs) draws an origin cross,
an orange square, and a marker at the last clicked world point.

```sh
cargo run -p lambda-demos-render --bin camera_2d
```

- Before moving the camera, press R. The view should stay unchanged.
  For an 800 by 600 window at 2×, the square starts 150 physical pixels
  to the right of the cross.
- Click the square. The turquoise marker should appear under the cursor.
- Press Right repeatedly to pan until the square disappears. It should
  clip gradually at the left edge. Press Left to bring it back with
  the marker still attached.
- Press R to reset the view, Z to double the zoom, and Q to rotate the
  camera a quarter turn. The square should appear below the cross at
  twice its original distance.
- Resize the window, move the pointer, and click again. The square
  should stay square and the marker should still align with the click.

### Triangle scenes

The [single triangle](render/src/bin/triangle.rs) stays centered as
the window changes size. The [four triangles](render/src/bin/triangles.rs)
share a camera and keep their own colors, positions, and scales. Hold A
to move the small red triangle out from behind the white one. WASD
moves only the red triangle. The colors stay constant.

The [offscreen demo](render/src/bin/offscreen_post.rs) projects the
same triangle into a texture. Compare both windows at equal sizes.
The triangle should point down and stay centered after repeated resizes.
The final pass samples the whole texture without applying the camera again.

### Quad scenes

- [Indexed drawing](render/src/bin/indexed_multi_vertex_buffers.rs)
  combines separate position and color streams into a square.
- [Instanced drawing](render/src/bin/instanced_quads.rs) projects all
  100 instances through one view. Check for even spacing in both axes.
- [Textured quad](render/src/bin/textured_quad.rs) uses a centered square
  viewport. The checkerboard should stay centered and square on resize.

### Perspective scenes

The [uniform buffer triangle](render/src/bin/uniform_buffer_triangle.rs)
uses a [demo adapter](render/src/perspective.rs) for the existing
perspective settings. The triangle should spin about its center without
a jump at startup. Its pivot should stay fixed as the window resizes.

- [Immediate data](render/src/bin/immediates.rs) sends the same triangle
  transform through immediate data. Compare its pivot with the uniform demo.
- The [textured cube](render/src/bin/textured_cube.rs) keeps a checkerboard
  on each rotating face. Closer faces should hide farther ones.
- In the [reflective room](render/src/bin/reflective_room.rs), use I and K
  to change camera pitch. Press S twice to hide and restore the reflection.
  Check that the reflection stays on the floor as pitch changes.

### Input mapping

The [input mapping demo](render/src/bin/input_mapping.rs) requires the
`input-mapping` feature. Run it from the workspace root.

```sh
cargo run -p lambda-demos-render --features input-mapping --bin input_mapping
```

Resize the window. The track and counter should remain centered and
keep their proportions. Mouse logs use physical window coordinates.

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

## Bounded Runs

Pass `--frames N` to the [profiler demo](#profiler-demo) to stop after
`N` updates, including updates while hidden. Use the
[profiler benchmark](../crates/lambda-rs/benches/profiler_overhead/main.rs)
for repeatable simulation, physics or rendering measurements. The regular
rendering and physics demos do not parse benchmark arguments.

Run the supervisor from the workspace root with Python 3. Give it only
prebuilt executables that support `--frames`.

```bash
cargo build -p lambda-demos-profiler --bin profiler
python3 scripts/testing/run_benchmarks.py --frames 90 --timeout 30 --memory-mib 1024 \
  target/debug/profiler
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

- 2026-12-31 (v0.4.14) — Explain the physics demo clock and default catch-up limit.
- 2026-12-30 (v0.4.13) — Document the sound buffer demo byte budget.

- 0.4.12 (2026-12-26) — Document the opt-in audio mixer demo and device check.
- 0.4.11 (2026-12-25) — Update native demo checks and benchmark script paths.
- 0.4.10 (2026-12-25) — Use full font files and cycle all five Geist Pixel shapes.
- 0.4.9 (2026-12-25) — Document external font loading and demo distribution.
- 0.4.8 (2026-12-25) — Describe the demo subsets, weights and markup sample.
- 0.4.7 (2026-12-25) — Document the North Harbor font controls and fallback.
- 0.4.6 (2026-12-25) — Explain how North Harbor maps display and inset
  coordinates for picking.
- 0.4.5 (2026-12-24) — Document the text demo, controls and inset picking.
- 0.4.4 (2026-12-22) — Document the partial attachment check and link
  the window lifecycle guide.

- 0.4.3 (2026-12-22) — Explain the profiler demo's failure exit status
  and how to verify capture publication during shutdown.
- 0.4.2 (2026-12-22) — Restore interactive rendering and physics launches
  and document how to check them through normal window closure.
- 0.4.1 (2026-12-22) — Use native profiling for ordinary demos and separate
  explicit frame limits from recording modes.
- 0.4.0 (2026-12-22) — Move component profiling, launch options and
  shutdown verification from the minimal demo to the profiler demo.

- 0.3.1 (2026-12-21) — Document bounded profiler runs alongside the camera
  and input demos.

- 0.3.0 (2026-12-21) — Use the public camera binding in the 2D rendering,
  input, and physics scenes.

- 0.2.2 (2026-12-20) — Check startup and reset on scaled displays.

- 0.2.1 (2026-12-20) — Explain camera framing and controls in scene demos.
- 0.2.0 (2026-12-20) — Document the 2D camera demo and picking checks.
- 0.1.3 (2026-12-19) — Add the input mapping demo, controls, and loop
  policy options.
