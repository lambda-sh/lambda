---
title: "Cargo Features Overview"
document_id: "features-2025-11-17"
status: "living"
created: "2025-11-17T23:59:00Z"
last_updated: "2026-12-31T23:30:53Z"
version: "0.1.95"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "b32aa85a9ed546db3e414157061e7e11af83c4eb"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["guide", "features", "validation", "cargo", "audio", "physics", "input", "profiling", "text", "ui"]
---

## Overview
This guide covers rendering, validation, audio, physics, input, UI, and profiling.
Each crate lists its Cargo features, defaults, dependencies, and expected
runtime costs.

## Table of Contents
- [Overview](#overview)
- [Defaults](#defaults)
- [lambda-rs](#lambda-rs)
  - [UI features](#ui-features)
  - [Text features](#text-features)
  - [Profiling](#profiling)
- [lambda-rs-platform](#lambda-rs-platform)
  - [Text backend](#text-backend)
  - [Profiling probes](#profiling-probes)
- [lambda-rs-profiler](#lambda-rs-profiler)
- [Changelog](#changelog)

## Defaults

- [Fixed-step scheduling](specs/runtime/fixed-step-scheduling.md#api-surface)
  is part of `lambda-rs` in every build, including
  `--no-default-features`. It introduces no Cargo feature or change to
  the default set. The runtime asks each component once at startup.
  Only components returning `Ok(Some(clock))` incur scheduling work
  per frame. The clock defaults to four ticks and drops excess whole ticks.
  Physics, mapped input and profiling keep their independent settings.
- All profiling features default to **off in debug and release**. Enabling
  a feature compiles support for a measurement. Choose a launch mode or
  start a session in code. Heap tracking requires an allocator wrapper.
  The tables list costs while active unless they specify an idle cost.
- Workspace defaults prefer `wgpu` on supported platforms and `naga` for shader compilation.
- Debug builds enable all validations unconditionally via `debug_assertions`.
- Release builds enable only cheap safety checks by default; validation logs and per-draw checks MUST be enabled explicitly via features.
- Audio support in `lambda-rs` is opt-in (disabled by default) and incurs
  runtime cost only when an audio device is initialized and kept alive.
  - Linux builds that enable audio output devices MUST provide ALSA development
    headers and `pkg-config` (for example, `libasound2-dev` on Debian/Ubuntu).
- To minimize dependencies in headless or minimal environments, prefer
  `--no-default-features` and enable only the required features explicitly.

## lambda-rs

Rendering backends

The [graphics upgrade](rendering.md#dependency-migration) preserves the
existing features and defaults. Backend features are additive. The default
desktop instance considers Vulkan, Metal and DirectX 12. Use the
[explicit OpenGL check](WGPU.md#check-the-active-backend) to verify GL
independently. Backend aliases add no per-frame validation or profiling.

- `with-wgpu` (default): enables the `wgpu` platform backend via
  `lambda-rs-platform/wgpu`.
- Platform specializations:
  - `with-wgpu-vulkan`: enables the Vulkan backend via
    `lambda-rs-platform/wgpu-with-vulkan`.
  - `with-wgpu-metal`: enables the Metal backend via
    `lambda-rs-platform/wgpu-with-metal`.
  - `with-wgpu-dx12`: enables the DirectX 12 backend via
    `lambda-rs-platform/wgpu-with-dx12`.
  - `with-wgpu-gl`: enables the OpenGL/WebGL backend via
    `lambda-rs-platform/wgpu-with-gl`.
- Convenience aliases:
  - `with-vulkan`: alias for `with-wgpu` and `with-wgpu-vulkan`.
  - `with-metal`: alias for `with-wgpu` and `with-wgpu-metal`.
  - `with-dx12`: alias for `with-wgpu` and `with-wgpu-dx12`.
  - `with-opengl`: alias for `with-wgpu` and `with-wgpu-gl`.
  - `with-dx11` is a compatibility alias for `with-wgpu`. Lambda has no
    DirectX 11 backend.

Audio

- `audio` (umbrella, off in debug and release) includes
  `audio-output-device`, `audio-sound-buffer`, `audio-playback` and `audio-mixer`.
  The umbrella adds no independent runtime work.
- `audio-sound-buffer` (umbrella, disabled by default) enables
  `lambda::audio::SoundBuffer` loading APIs by composing the granular decode
  features below. This umbrella has no runtime cost unless a sound file is
  decoded and loaded into memory.
- `audio-mixer` (granular, off in debug and release) enables
  `audio-playback` and adds `lambda::audio::AudioMixer` for overlapping
  sounds on one output stream. `AudioContextBuilder::build_mixer` allocates
  a fixed voice pool. Callbacks scan the pool and mix active voices.
  `AudioContext::play_sound` still replaces the current sound and incurs
  no mixer work.
- `audio-output-device` (granular, disabled by default): enables audio output
  device enumeration and callback-based audio output via `lambda::audio`. This
  feature enables `lambda-rs-platform/audio-device` internally. Expected
  runtime cost is proportional to the output callback workload and buffer size;
  no runtime cost is incurred unless an `AudioOutputDevice` is built and kept
  alive.
- `audio-playback` (granular, disabled by default): enables single-sound
  playback through an `AudioContext` with basic transport controls
  (`SoundInstance::{play,pause,stop}`), state queries, and looping. This
  feature composes `audio-output-device` and `audio-sound-buffer` and has no
  runtime cost unless a context or mixer is built and kept alive.
- `audio-sound-buffer-wav` (granular, disabled by default): enables WAV decode
  support for `SoundBuffer`. This feature enables
  `lambda-rs-platform/audio-decode-wav` internally. Runtime cost is incurred at
  load time only (RIFF validation, bounded decode, and allocation). The
  default decoded sample budget is 128 MiB per buffer and can be overridden
  per load.
- `audio-sound-buffer-vorbis` (granular, disabled by default): enables OGG
  Vorbis decode support for `SoundBuffer`. This feature enables
  `lambda-rs-platform/audio-decode-vorbis` internally. Runtime cost is incurred
  at load time only (Ogg page validation, bounded decode, and allocation).
  The default decoded sample budget is 128 MiB per buffer and can be
  overridden per load.

Physics
- `physics-2d` (umbrella, disabled by default): enables the 2D physics world
  APIs (for example, `lambda::physics::PhysicsWorld2D`,
  `lambda::physics::RigidBody2D`, `lambda::physics::Collider2D`, and
  `lambda::physics::Collider2DBuilder`). This feature also covers collision
  event delivery (`PhysicsWorld2D::collision_events()`), per-collider
  collision filtering (`CollisionFilter`,
  `Collider2DBuilder::with_collision_filter()`), and read-only spatial queries
  (`PhysicsWorld2D::{query_point,query_aabb,raycast}`). This feature enables
  the platform physics backend via `lambda-rs-platform/physics-2d` (currently
  backed by `rapier2d`). Expected runtime cost depends on simulation workload,
  collider count, contact density, event buffering, and query frequency; no
  runtime cost is incurred unless a physics world is constructed, populated,
  stepped, or queried.

Input

Both [input features](specs/runtime/input-mapping-and-mouse-coordinates.md)
default to off in debug and release.

- `lambda-rs/input` is a convenience umbrella that enables only
  `input-mapping` and adds no independent runtime work.
- `lambda-rs/input-mapping` enables named actions, digital axes, and
  per-component input state. Participating components allocate binding
  and action storage at setup. The runtime validates subscriptions once
  at startup and updates affected actions on input. Axis queries check
  the bindings on each side. At frame end, the runtime visits components
  and clears each mapped action's transitions.

Render validation

Umbrella features (crate: `lambda-rs`)
- `render-validation`: enables common builder/pipeline validation logs (MSAA counts, depth clear advisories, stencil format upgrades, render-target compatibility) by composing granular validation features. This umbrella includes `render-validation-msaa`, `render-validation-depth`, `render-validation-stencil`, `render-validation-pass-compat`, and `render-validation-render-targets`.
- `render-validation-strict`: includes `render-validation` and enables per-draw SetPipeline-time compatibility checks by composing additional granular encoder features. This umbrella additionally enables `render-validation-encoder`.
- `render-validation-all`: superset of `render-validation-strict` and enables device-probing advisories and instancing validation. This umbrella includes all granular render-validation flags, including `render-validation-instancing`.

Granular features (crate: `lambda-rs`)
- `render-validation-msaa`: validates/logs MSAA sample counts; logs pass/pipeline sample mismatches. Behavior:
  - Builder APIs clamp invalid MSAA counts to `1`.
  - Pipelines align `sample_count` to the pass `sample_count`.
- `render-validation-depth`: logs when clamping depth clear to `[0.0, 1.0]`; adds depth usage advisories when a pass has depth but the pipeline does not.
- `render-validation-stencil`: logs when enabling stencil requires upgrading the depth format to `Depth24PlusStencil8`; warns about stencil usage mismatches.
- `render-validation-pass-compat`: SetPipeline-time errors when color targets or depth/stencil expectations do not match the active pass.
- `render-validation-device`: device/format probing advisories (if available via the platform layer).
- `render-validation-encoder`: additional per-draw/encoder-time checks; highest runtime cost.
- `render-validation-instancing`: instance-range and per-instance buffer binding validation for `RenderCommand::Draw` and `RenderCommand::DrawIndexed`. Behavior:
  - Validates that `instances.start <= instances.end` and treats `start == end` as a no-op (draw is skipped).
  - Ensures that all vertex buffer slots marked as per-instance on the active pipeline have been bound in the current render pass.
  - Adds per-draw checks proportional to the number of instanced draws and per-instance slots; SHOULD be enabled only when diagnosing instancing issues.
- `render-validation-render-targets`: validates compatibility between offscreen `RenderTarget`s, `RenderPass` descriptions, and `RenderPipeline`s. Behavior:
  - Verifies that pass and pipeline color formats and sample counts match the selected render target.
  - Emits configuration logs when a pass targets an offscreen surface with significantly different size from the presentation surface or when a target lacks the attachments implied by pass configuration.
  - Expected runtime cost is low to moderate; checks run at builder time and at the start of each pass, not per draw.

Always-on safeguards (debug and release)
- Clamp depth clear values to `[0.0, 1.0]`.
- Align pipeline `sample_count` to the active pass `sample_count`.
- Clamp invalid MSAA sample counts to `1`.
- In `lambda-rs`, validate [viewport and scissor](specs/rendering/viewport-and-scissor.md)
  bounds and viewport depths at pass start and on updates. `SetScissor`
  checks only pixel bounds. Validation takes constant work per update,
  allocates nothing on success and adds no per-draw checks. It runs
  independently of `render-validation-encoder` and
  `render-validation-render-targets`. No new feature is required.

Behavior by build type
- Debug (`debug_assertions`): all validations active regardless of features.
- Release: validations are active only when the corresponding feature is enabled; safeguards above remain active.

Usage examples
- Enable common validations in release:
  - `cargo build -p lambda-rs --features render-validation`
- Enable strict compatibility checks in release:
  - `cargo run -p lambda-rs --features render-validation-strict`
- Enable all validations, including device advisories and instancing validation, in release:
  - `cargo test -p lambda-rs --features render-validation-all`
- Enable only MSAA validation in release:
  - `cargo test -p lambda-rs --features render-validation-msaa`

### UI features

All `lambda-rs` UI features default to **off in debug and release**.

- `ui` (umbrella) enables `ui-core` with no additional runtime cost.
- `ui-core` enables `text-layout` and exposes geometry, `Widget`,
  `UiRecorder` and `UiContext` in `lambda::ui`. A context owns one root
  widget. It allocates storage on mount and checks handles in constant
  time. Recording costs CPU time per draw and retains references to
  textures and shaped text. Clearing the recorder reuses its capacity.

The [UI framework specification](specs/ui/ui-framework.md#cargo-features)
also defines two features that are not yet available in Cargo.

- `ui-rendering` enables `ui-core` and `text-rendering`. Preparing and
  submitting visible draws uses CPU time, graphics resources and GPU time.
- `ui-runtime` enables `ui-core` and optional runtime registration. A
  registered context tracks display changes and routes input before
  gameplay. It works with or without the existing `input-mapping` feature.

### Text features

All `lambda-rs` text features default to **off in debug and release**.

- `text` (umbrella) enables `text-layout`, `text-rendering` and
  `text-markup`. Its cost comes from those members.
- `text-layout` enables `lambda::text` and platform `text-shaping`.
  Applications [supply their own fonts](rendering.md#text-in-a-color-pass).
  The engine's text features do not compile in the demo's typefaces.
  Applications can group font styles, shape literal text or typed spans
  with fallback, set the language and direction, wrap at word or
  grapheme boundaries and align text within a box without a graphics
  context. Line, baseline and ink measurements include alignment.
  Width constraints may require reshaping at breaks.
  Layout construction uses CPU time and stores the visible string,
  lines, positioned glyphs, retained fonts and indexed caret stops.
  Picking and selection use these indices without reshaping text.
  Clones share the layout, paint and original font storage. Recoloring
  a nonempty range copies only the per-glyph paint.
- `text-rendering` enables `text-layout` and platform `text-rasterization`.
  `lambda::render::text` places layouts on screen, at a world anchor or
  in a 2D scene. Draws retain layouts and snapshot camera values. Batches
  share storage until modified. Coordinate queries use CPU transforms.
  Layouts retain glyph bounds to avoid decoding outlines during redraws.
  `RenderContextBuilder::with_text_limits` sets the per-context atlas
  budget and the visible glyph limit across all passes. The defaults
  are 16 MiB and 65,536 instances. Preparation culls against the target,
  viewport, scissor and draw clip before reserving atlas space. Each
  visible glyph uses 60 bytes of instance data plus planning scratch.
  `RenderCommand::DrawText` draws a batch inside a surface or offscreen
  color pass. The device creates pipelines and atlas pages on demand.
  A miss costs image generation and a padded region upload. Each
  visible run with the same page, technique and clip costs one draw.
  Rebind ordinary graphics state after visible text. Exhaustive command
  matches must cover the new variant even when a different dependency
  enables this feature through Cargo feature unification.
- `text-markup` enables `text-layout` and adds `build_markup`. Parsing
  styled strings takes CPU time and temporary span storage on request.
  Ordinary strings and typed spans bypass the parser.

Automatic selection uses bitmaps for screen and anchored text and signed
distance fields (SDFs) for 2D world text. Bitmap rounding affects
rasterization and caching only. The [rendering guide](rendering.md#text-in-a-color-pass)
explains display scale, picking, atlas budgets and error recovery.
The [text overlay example](../crates/lambda-rs/examples/text_overlay.rs)
submits a scene and label together. The [GPU text specification](specs/rendering/text-rendering.md)
defines the layout and rendering contract.

Text features leave profiling disabled. Combine `text-rendering` with
`profiling-render` and select the render stream to time `text.layout`
and `render.text.prepare`. Preparation includes `render.text.place`
for atlas reservations. Device setup, mask generation, distance conversion
and transfers have separate `render.text.resources`, `render.text.rasterize`,
`render.text.distance` and `render.text.transfer` scopes. Recording adds
per-phase clock reads and event writes.

The `render.text.` counters report completed `layouts` at their call
sites, unique `misses`, `rasterizations` including masks used by distance
fields, completed `fields` and actual `evictions`. Sum `glyph_bytes`
including gutters and `instance_bytes` independently. These counters
include work performed before a failed submission. Only accepted lists
contribute to `render.draws` and `render.instances`. Use the maximum
`render.text.atlas_bytes` to track peak allocated page storage. Select
`profiling-allocation-scopes` with an installed `ProfilingAllocator`
to measure allocations inside preparation and its nested scopes.

### Profiling

Choose a bundle for broad coverage or select individual probes.

- `profiling-all` includes `profiling`, `profiling-runtime-detail`,
  `profiling-render-detail`, `profiling-gpu-detail`, `profiling-render-errors`,
  `profiling-physics-detail`, `profiling-audio-detail`, `profiling-allocator`,
  `profiling-allocations`, `profiling-allocation-scopes`,
  `profiling-allocation-stacks`, and `profiling-heap-baseline`.
- `profiling` includes `profiling-core`, `profiling-runtime`, `profiling-render`,
  `profiling-gpu`, `profiling-physics`, `profiling-audio`, `profiling-resources`,
  and `profiling-continuous`.
- `profiling-core` alone supports manual recording with application scopes,
  counters, and markers.

Compiled-out probes skip argument evaluation. When no session is active,
compiled probes check a shared flag and skip thread-local lookups, clock
reads, and argument evaluation. During recording, probes check thread
registration and copy events into a fixed buffer. The session uses the
macOS uptime clock where available and Rust's monotonic `Instant` elsewhere.
The consumer aggregates counters using the latest observed
value unless the application selects another rule with
[`ProfilerBuilder::with_counter`](specs/runtime/profiler.md#optional-application-measurements).

Enable `lambda-rs/profiling` or individual probes on an existing Lambda
dependency. Launch the application with `LAMBDA_PROFILE=manual` to record
a bounded trace. No application changes are required. Lambda starts before
renderer setup or on first standalone native use and finishes on normal
exit. Sessions go to `.cache/lambda/profiles` unless you set
`LAMBDA_PROFILE_DIR`.

- Unset `LAMBDA_PROFILE` or use `off` for an inactive run.
- Use `rolling` to retain a final window, `automatic` with `profiling-runtime`
  to save slow frames, or `continuous` with `profiling-continuous` to write
  segments. Windowless workloads without frame boundaries cannot trigger
  slow-frame captures.
- For a Lambda-owned launch, set `LAMBDA_PROFILE_DETAIL=render,physics`
  to inspect draw commands and physics substeps. Each selection needs its
  compiled detail feature and the underlying subsystem. See
  [launch settings](specs/runtime/profiler.md#launch-settings-and-ownership)
  for all choices.

Attach a profiler explicitly for snapshots or application control.
`ProfilerBuilder::new()` ignores the environment. `from_env()` reads
mode and directory, which explicit setters can override. Attached manual
profilers still require `start()`. An attached profiler controls its own
detail and errors. Lambda leaves caller-started sessions under caller control.

Try the [hitch example](../crates/lambda-rs/examples/profile_hitch.rs)
with a visible window. Update 721 simulates an 80 ms asset load. The game
exits after 1,080 updates. The commands below isolate this run in a new
local recording directory.

```sh
mkdir -p .cache/lambda
export LAMBDA_PROFILE_DIR="$(mktemp -d .cache/lambda/game.XXXXXX)"
LAMBDA_PROFILE=automatic cargo run -p lambda-rs --release \
  --example profile_hitch --features profiling
cargo run -p lambda-profile-tool -- summary latest
unset LAMBDA_PROFILE_DIR
```

Find `game.hitch` in the retained trace. Its `game.load` scope is nested
under `game.update`. The final summary subtracts the load from update
self time, even if earlier updates have left rolling history. When a
required child is missing, self time stays unknown. Use the
[synthetic traces](specs/runtime/profiler.md#investigating-an-80-ms-frame)
for a reproducible comparison without a display.

```rust
use lambda::profiling::{CaptureMode, ProfileStream, ProfilerBuilder};

let profiler = ProfilerBuilder::from_env()
  .with_streams(&[ProfileStream::Application])
  .build()?;
if profiler.mode() == CaptureMode::Manual {
  let recording = profiler.start()?;
  lambda::profiling::marker!("level.loaded");
  recording.stop()?.wait()?;
}
```

`with_streams` selects a nonempty set of compiled sources. The default
excludes heap tracking and includes application probes, runtime timings with `profiling-runtime`,
CPU rendering with `profiling-render`, pass results with `profiling-gpu`,
physics measurements with `profiling-physics` and `physics-2d`, enabled
audio paths with `profiling-audio`, and process sampling with
`profiling-resources`. Omitted application probes skip
argument evaluation. Omitting the GPU stream skips its query request
and readback queue. Use `with_limits(RecordingLimits { ... })` to change
the defaults of 16 threads, 1,024 queued events per thread, and 65,536
retained events. The builder checks the thread registry limit of 4,096,
positive sizes, and address space limits before recording starts.

`start_runtime` waits on return for recordings stopped or dropped on the
runtime thread, including when the runtime returns an error. A retained
recording remains under application control. Stop it explicitly and call
`wait()` outside callbacks to obtain the saved path or the write error.
Direct `run()` also waits for Lambda-owned sessions. Callers manage
completion handles for recordings they start themselves.

Use `CaptureMode::Rolling` for repeatable saves during a single session.
Set the duration and per-window byte limit with `with_history`. The
defaults are five seconds and 16 MiB. The event limit also applies. Each
entry reserves space for the largest permitted pass label, so host-only
traces can reach the entry limit before using all the bytes. The worker
reserves one rolling buffer. One additional frozen window and bounded
serialization storage are needed during a save.

Windowless callers can use `recording.save_recent()` after `start()`.
For a runtime-owned session, retain a clone of the attached profiler and
call `profiler.save_recent()` on the recording thread. Both return a
`CaptureCompletion`. A pending save rejects a second request immediately.
Wait outside callbacks to obtain the capture directory. If the application
started the session before launch, it still owns the stop request.

Each accepted save writes `captures/<number>/trace.json` under its session.
The `lambda.window` object records requested and actual half-open ranges
in nanoseconds from session start. A negative requested start means the
session began inside the requested interval. Normal eviction shortens
available history without adding losses. Check `lambda.gaps` for missing
observations. Stopping completes pending saves and writes `summary.json`.
Explicitly managed rolling sessions discard unsaved detail at stop.

For a gradual slowdown, launch with `LAMBDA_PROFILE=continuous`. Code
that needs a narrower interval can select `CaptureMode::Continuous` and
call `start()` and `stop()` itself.

The consumer rotates after `min(max_events, 4096)` records and flushes a
partial segment at stop. Four batches can wait behind the disk writer.
When the queue fills, the consumer discards a batch and reports losses by
thread and stream. Counters and frame trends continue to update. Inspect
`ProfileSnapshot::dropped` during play and `continuous_output()` on the
final snapshot for written bytes, records, segments, queue losses, and
records left `unsaved` by a storage failure.

Use `with_segment_byte_limit(bytes)` to cap the total size of continuous
segments, including headers and checksums. The value must be positive.
The default allows up to 65,536 segments without a separate byte cap.
Reserve additional space for the session index and summary. If the next
segment would exceed the budget or a write fails, the writer stops saving
detail. The completion error names the file and last saved range. Keep a
profiler handle to read the final snapshot even if the disk is full.

After an interruption, call `SessionReader::recover(directory)`. Check
`issues()` for gaps and `last_saved()` for the last verified range before
inspecting frames with `frame(number)`. Recovery reads each complete
segment independently, including files beyond an older index. It leaves
the originals unchanged and skips partial files.

Use `ProfilerBuilder::with_session_context` to supply the application build,
workload, hardware, resolution, and presentation mode for comparisons.
The recorder adds platform, stream selections, sampling policy, and limits.
Each finalized session contains `summary.json` and `index.json`. The index
links frame ranges to completed traces or binary segments. Open the
session directory with
`lambda::profiling::SessionReader::open` and call `snapshot()` to query the
final publication without loading events. Use `frame(session, frame)` to
inspect retained scopes, counters, markers, and GPU passes.

Use `frame_trends()`, `frame_peak()`, and `frame_percentile(99)` on live
or saved snapshots. A lookup decodes one trace at a time, with a 128 MiB
limit per JSON trace. The consumer bounds the history at 128 buckets and
65,536 duration entries. Compacted percentile estimates have at most
0.2% relative error over observed frames. Check `estimated` and stream
coverage separately. The peak time and frame number stay exact.
`SessionReader::exact_frame_percentile` reads complete retained detail.
When detail expires, the summary still provides the peak and distribution.

Automatic capture uses the same history limits. By default a complete
frame of at least 50 ms saves five seconds of history and two seconds
after the hitch. Keep the runtime stream enabled. For a lower threshold
or a longer tail, configure the attached handle before launching.

```rust
use std::time::Duration;

use lambda::profiling::{CaptureMode, ProfilerBuilder};

let profiler = ProfilerBuilder::new()
  .with_mode(CaptureMode::Automatic)
  .with_hitch_threshold(Duration::from_millis(35))
  .with_capture_tail(Duration::from_secs(3))
  .build()?;
```

`Poll` measures consecutive update starts. `Wait` and `WaitUntil` subtract
measured idle time. If the wait duration is unavailable or inconsistent,
Lambda uses active frame work and marks `runtime.wait_unknown`. The runtime
reuses frame timestamps and queues one fixed-size reason per hitch.
The worker copies history and retains an active part and at most one
automatic part being written. Each part bounds observations and reasons
by the history entry limit. Repeated hitches can increase disk use.

Inspect `lambda.window.automatic` in each trace. Group parts by session
and `capture`, then follow `previous_part` back through the numbered
directories. A true `continues` means the current tail needed another
part. A later overlapping hitch can still extend a completed capture.
Each part contributes distinct events and `reasons` even when timestamps
overlap. Check the final actual end for a tail cut short by shutdown.

With `profiling-core`, the caller of `Profiler::start` already has a
producer. Pass a profiler clone to each additional worker and keep
`let _worker = profiler.register_thread()?;` in scope during its work.
Registration allocates a bounded scope stack and claims a prepared queue.
Register outside measured callbacks and release the guard before stop.
Unregistered probes appear as `unregistered_thread` gaps.

With `profiling-core`, call `Profiler::snapshot()` on any clone to read
a `ProfileSnapshot` without waiting. The worker publishes aggregate
measurements every 100 ms and after the final device drain. The first
pending device result can trigger an earlier publication. Session and
sequence numbers distinguish restarts from skipped updates. A snapshot
exposes stream coverage, dropped measurements, counters, scope timings,
and pass totals. Check `gpu_pending()` before treating results as complete.
Exclusive scope time requires final reconciliation of child timings.

Use `snapshot.buffers()` to inspect sampled producer queue peaks and
the active detail store. The consumer checks occupancy as it drains each
queue. The reserved byte counts cover those buffers and exclude other
profiler costs.

Use `SnapshotWindow::Cumulative` for totals and `SnapshotWindow::Recent`
for results processed since the previous publication. A late pass counts
when resolved. Its trace still identifies the originating frame.
Snapshots retain aggregate data only. The worker copies aggregates on
publication and keeps one current version. Readers may hold three distinct
versions across clones. A read can return `None` before publication, during
replacement, or at this limit. Release an old version and retry on a later
update. Recording continues while a reader holds a view.

With `profiling-runtime`, each recorded update assigns a frame identifier
and measures active work, component updates, and render preparation.
Each measured phase adds clock reads and a buffered event. A failed
update skips render preparation. Active work excludes time between updates.
Each submitted list and surface presentation adds a timestamped marker.
Match the `submission` field of `runtime.presented` to `runtime.submitted`
and the GPU timings. Offscreen lists have no presentation number.

`runtime.startup` measures setup before the event loop. The next update
closes `runtime.interval_ns` for the preceding frame. The first start,
the final partial interval, and time across suspension contribute no
partial samples. The trace marks suspension and resume. Wait durations
use `runtime.wait_ns` for event-driven sleep, `runtime.deadline_wait_ns`
for a scheduled wake, and `runtime.cancelled_wait_ns` for an earlier event.

Compare `runtime.updates`, `runtime.submissions`, and
`runtime.presentations` to distinguish updates without draws from
multiple surface presentations. Counts include completed operations in
each update. `ProfileSnapshot::presentation_rate` divides presentations
by elapsed seconds. It returns no rate for missing or lost runtime data.

Standard recording batches event counts and dispatch time between
updates as `runtime.events` and `runtime.dispatch_ns`. Individual event
timings require `profiling-runtime-detail`. Request them with
`LAMBDA_PROFILE_DETAIL=runtime` or, for an explicit handle,
`ProfilerBuilder::with_detail(&[ProfileStream::Runtime])`. Detail is off
by default, even in `profiling-all`. Each event adds a category scope.
Each listener, attach, or detach callback adds a component scope. Instance
numbers start at one in component registration order.

To check a manual capture, run the [profiler demo](../demos/README.md#profiler-demo)
for six updates. Set `session` to the directory printed after `Saved session`
before running the verifier. Omit `--frames N` to close the window manually.
Append `--fail-first-update` to both commands to verify the error path.
The demo then exits with status 1 after saving the session. The verifier
should still succeed.
For a control run, use `--smoke` and leave `LAMBDA_PROFILE` unset.

```sh
cargo run -p lambda-demos-profiler --bin profiler \
  --features lambda-rs/profiling-runtime -- --capture --frames 6
cargo run -p lambda-rs-profiler --example verify_component_trace -- "$session"
```

Compare the two shutdown listeners with and without `--runtime-detail`.
Both runs preserve listener order. Only the detailed run records separate
`runtime.component.event` scopes. Both components return empty command
lists, so each update has zero presentations.

```sh
cargo run -p lambda-demos-profiler --bin profiler \
  --features lambda-rs/profiling-runtime-detail -- \
  --capture --frames 6 --two-components --runtime-detail
```

Enable `profiling-render` to measure acquisition, encoding, queue
submission, and presentation on the CPU. Compare `render.attempts` with
`render.skipped`, `render.rejected`, and `render.encoded_draws`.
Only nonempty draws in lists handed to the queue without a known error
contribute to `render.draws` and `render.instances`. These counts cannot
establish GPU completion.

Enable `profiling-render-detail` and select
`ProfilerBuilder::with_detail(&[ProfileStream::Render])` to time individual
CPU commands. Each named pass shares its label with the recorder. Find
`render.pass/<label>` or the unnamed `render.pass` in a trace. Match its
`lambda.scope` to each command's `lambda.parent` on that thread, then sort
commands by `lambda.scope` to recover entry order even when timestamps tie.
Use `lambda.component` to identify the component that issued the commands.

Each `render.command.*` or `render.upload.*` scope adds clock reads and
one event. A timed draw can still fail validation. Use the standard
counters to check how much work reached the queue. Immediate data uploads
occur within a pass. Buffer and texture uploads during component setup can
precede the first frame.

Add `profiling-render-errors` and call
`ProfilerBuilder::with_render_error_tracking(true)` to check encoding and
submission for backend errors. Checks are off by default. Look for
`render.backend_checks` alongside `render.backend_errors`. An unresolved
check produces a gap. A reported error excludes that list from handoff
counts and identifies the phase and error category.

To inspect a grid of 100 instances, enable render detail. Keep the window
visible for a few seconds and close it to save the recording.

```sh
LAMBDA_PROFILE=manual LAMBDA_PROFILE_DETAIL=render \
  cargo run -p lambda-demos-render --bin instanced_quads --features \
  lambda-rs/profiling-render-detail,lambda-rs/profiling-runtime
```

Look for the viewport, pipeline, buffer bindings and one
`render.command.draw_indexed` per update under `render.pass/instanced-grid`.
For diagnostics, add `lambda-rs/profiling-render-errors` to the features
and set `LAMBDA_PROFILE_DETAIL=render,render-errors`.

For timing comparisons, use the `instanced` and `offscreen` benchmark
scenes. Run `--mode off` in a default build, then `--mode inactive`,
`--mode rolling`, and `--mode automatic` with `profiling-render` and
`profiling-runtime`. Use `--mode errors` with `profiling-render-errors`
for a rolling run with diagnostics. Use `--mode detail` with
`profiling-render-detail` to measure command timings separately.

Keep the benchmark window visible. Each run uses
`RenderContext::try_render` to verify 256 warmup presentations and every
subsequent update, even in a compiled-out control. An occluded surface,
skipped presentation, or rendering error invalidates the run. Repeat the
matched runs together. The extra update closes the last measured interval.
A presentation means the renderer called `present`. It cannot confirm
that the display showed the frame.

Enable `profiling-gpu` to measure render passes independently of CPU
phase timing. Launch the two-pass demo and close its window after a few
seconds.

```sh
LAMBDA_PROFILE=manual cargo run -p lambda-demos-render --bin offscreen_post \
  --features lambda-rs/profiling-gpu,lambda-rs/profiling-runtime
```

Inspect `gpu` in `summary.json` for counts and total nanoseconds per label.
In `trace.json`, `lambda.gpu_passes` links each duration to its session,
frame, submission, and pass. A device duration alone cannot place the
pass on the CPU timeline. Check `Recording::pending_gpu_passes()` during
recording. The worker allows up to 250 ms for final readbacks and reports
timeouts, invalid results, exhausted queries, and failed maps separately.
A full handoff queue or capture buffer produces a gap.

For a CPU-only comparison, omit `profiling-gpu` and enable
`profiling-render`. An explicitly attached profiler can use
`ProfilerBuilder::with_gpu_timestamps(false)` to report disabled timing
on a GPU-enabled build. An adapter without timestamp support reports
unsupported passes. Set `LAMBDA_PROFILE=off` to run without recording.

Enable `profiling-gpu-detail` and select `gpu` detail to time individual
draws on supported devices. The feature enables `profiling-gpu`. The
runtime requests the extra capability at device creation.

```sh
LAMBDA_PROFILE=manual LAMBDA_PROFILE_DETAIL=gpu \
  cargo run -p lambda-demos-render --bin offscreen_post \
  --features lambda-rs/profiling-gpu-detail
```

Read `PassStatistics::draw_support` through `ProfileSnapshot::gpu_pass`,
or look for `draw_support` alongside each pass in the summary and trace.
Without a detail request the field is absent. A pass-only device reports
`unsupported` alongside its measured pass duration. Disabling timestamps
reports `disabled`. An unusable clock reports `invalid_period` and a label
with different reports across devices shows `mixed` in aggregates.
`available` confirms device support. Only valid pairs contribute to
measured durations.

Use `snapshot.gpu_draw("geometry", 2, SnapshotWindow::Cumulative)` to
inspect the second nonempty draw in passes labeled `geometry`. Numbering
starts at one in each pass and includes indexed draws. Check `measured`
and `missing` before dividing `total_ns` by the measured count. For a
single frame, inspect `FrameInspection::draws`. Trace exports store the
same results in `lambda.gpu_draws`.

The [draw budget](specs/runtime/profiler.md#native-draw-timing) covers
64 draws across the passes in one submission. Further draws still render.
The parent pass reports `exhausted_draws` and keeps its own timing.
Preparing a capable device for draw timing adds 128 KiB of resolve and
readback buffers plus query storage. Each recorded draw also consumes
one event in the capture. Disable detail to keep pass timing alone.

[Diagnostic replay](specs/runtime/profiler.md#diagnostic-replay-on-apple-silicon)
remains a separate experiment.

The [CPU runner checks](specs/runtime/profiler.md#cpu-runner-checks) use
the same granular features on software adapters. Compare those timings
only within the same runner and workload.

Keep the two-pass demo visible during release comparisons. On macOS,
prefix the benchmark command with `caffeinate -d` to prevent display
sleep during the run. Check every run for render errors, including the
inactive and compiled-out controls. If the renderer reports
`Surface(Occluded)`, discard the comparison and repeat with the window
visible. The runtime can finish all updates without submitting any GPU
work. For a supported recording of `N` updates, verify `N` measured
durations for each pass and zero gaps before comparing frame intervals.

Enable `profiling-physics` alongside `physics-2d` to time each public
`PhysicsWorld2D::step`. Neither profiling feature enables the simulation.
Each step adds one to `physics.steps` and counts new contact starts and
ends in `physics.collisions` before the application reads them.
`physics.bodies` reports the latest live count for the world that stepped,
including fixed and sleeping bodies. It stays at two if the same two
bodies advance four times in one update.

Enable `profiling-physics-detail` and set `LAMBDA_PROFILE_DETAIL=physics`
or call `.with_detail(&[ProfileStream::Physics])` to time each backend
substep, point query, bounding box query and raycast.

```sh
LAMBDA_PROFILE=manual LAMBDA_PROFILE_DETAIL=physics \
  cargo run -p lambda-demos-physics --bin physics_collision_events_2d \
  --features lambda-rs/profiling-physics-detail,lambda-rs/profiling-runtime
```

The demo advances by elapsed time. Press Space once the ball settles to
inspect the contact and separation events. Close the window, then check
for four `physics.substep` spans per `physics.step` and compare the number
of steps across updates. Automatic mode keeps the same controls and timing.

For a repeatable headless comparison, run the `profiler_overhead` benchmark
with `--scene physics --frames 10000`. Build with `physics-2d` for
`--mode off`, add `profiling-physics` for `--mode inactive` and
`--mode recording`, then add `profiling-physics-detail` for `--mode detail`.
After 256 warmup steps, each interval covers one step with four substeps,
a raycast, and event delivery. Check the final state checksum, collision
count, and recording gaps before comparing the intervals.

Enable `profiling-audio` with the audio paths your application uses.
Neither audio profiling feature enables a decoder or opens a device.

- With `audio-sound-buffer-wav` or `audio-sound-buffer-vorbis`, inspect
  `audio.decode_wav` and `audio.decode_ogg`. Timings include failed decode
  attempts. Reads from disk precede decoding.
- With `audio-output-device`, inspect `audio.enumerate_devices` and
  `audio.device_init`. The **Audio callbacks** track records each completed
  buffer's duration and budget. The summary reports the maximum
  `audio.callback_ns`, latest `audio.budget_ns`, total `audio.callbacks`,
  and total `audio.overrun_risks`. A 480-frame stereo buffer at 48,000
  frames per second allows 10 ms. Exceeding that budget signals risk.
  Confirm an underrun separately with the output backend.
- With `audio-playback`, `audio.plays` counts accepted play and resume
  commands. `audio.queue_failures` counts rejected commands, including
  best-effort controls. Enable `profiling-audio-detail` and use
  `LAMBDA_PROFILE_DETAIL=audio` or `.with_detail(&[ProfileStream::Audio])`
  to time volume, pitch, looping, and transport controls.

The callback checks one flag while inactive. While recording, it reads
the clock twice and publishes a fixed-size record. The worker computes
the budget and updates the counters. Each session can hold 128 pending
buffer records shared across devices. Full storage drops a measurement
and reports an audio gap. Four separate buffers allow a new session to
begin while older sessions drain. If all four are busy, wait for a
previous recording to finish before starting another.

Record the two-second 440 Hz tone without a window. Device enumeration
starts the session. Lambda includes device setup and callback timings in
the same recording and publishes it at normal exit. Inspect the saved
session with `lambda-profile summary latest`.

```sh
LAMBDA_PROFILE=manual cargo run -p lambda-demos-audio --bin sine_wave \
  --features lambda-rs/profiling-audio
```

Enable `profiling-resources` to sample process memory without installing
an allocator wrapper. The recorder requests a sample at startup and waits
one second after each result by default. Adjust the interval with
`ProfilerBuilder::with_process_memory_interval`. The minimum is one
millisecond. Shorter intervals increase system calls and trace volume.
Selecting streams without `ProfileStream::Resources` skips the worker.

`ProfileSnapshot::process_memory()` reports the platform metric, bytes,
interval, and age at publication. A reading older than one interval is
stale. A pending first query, an unavailable reading, or an unsupported
platform has no byte value. A failed query leaves earlier counter samples
in the trace. The worker handles one query at a time so a slow call
cannot block frame processing or trigger a burst of overdue samples.

macOS reports resident size, Linux reports the resident set from
`VmRSS`, and Windows reports the process working set. Compare the same
measure across runs. These values can include shared pages and memory
outside the allocator. Adding them to heap totals would double count
some memory.

The same stream counts logical storage created on the recording thread
during the session. Read `memory.logical.tracked_bytes` through
`ProfileSnapshot::counter` with `SnapshotWindow::Cumulative`. The
`memory.logical.partial` flag is 1 because preexisting allocations and
other threads are outside this count. Start recording before building the
renderer to include startup resources. Check for resource gaps before
using a total.

The gauges under `memory.logical` distinguish `buffer_bytes` (initialized
payload), `texture_bytes` (sampled textures), `resolve_bytes` (single-sample
color targets), `color_bytes` (color attachments), and `depth_bytes`.
The profiler estimates four bytes per depth sample, including stencil
when present. These sizes exclude driver padding and physical residency.

Creation and final release update the affected gauge and total. Views and
cloned handles share one charge. A bind group retains its tracked backing
handles until its last clone drops. Recording adds metadata to the
resource handles and retains the relevant binding lists. It never scans
resources during a frame. A restart excludes releases from older sessions.

Enable `profiling-allocator` to wrap the application's global allocator.
If the application already installs one, wrap that allocator in its existing
declaration. For example, an application using Rust's system allocator
can install the wrapper once at crate scope.

```rust
use std::alloc::System;
use lambda::profiling::ProfilingAllocator;

#[global_allocator]
static ALLOCATOR: ProfilingAllocator<System> =
  ProfilingAllocator::new(System);
```

The installed wrapper checks activity while idle. During recording, it
guards against recursive observation with fixed thread-local storage
and forwards every request to the inner allocator. The wrapper alone
does not collect allocation totals or stacks.

Enable `profiling-allocations` to count successful heap requests across
threads. Call `ProfilerBuilder::with_allocation_totals(true)` or include
`ProfileStream::Allocations` in an explicit stream list. Both standard
and zeroed requests count once. A successful resize releases the old size
and allocates the new size. Failed requests leave the counts unchanged.

Start recording outside time-sensitive callbacks. Heap capture waits for
the profiler's worker threads to initialize before counting requests.
Rolling and automatic heap captures reuse a prepared writer so saving a
window does not start a new thread during measurement.

Run the [level buffer example](../crates/lambda-rs/examples/profile_level.rs)
to record a one-mebibyte allocation and release.

```sh
cargo run -p lambda-rs --example profile_level --features profiling-allocations
```

Read `ProfileSnapshot::allocation_totals()` for cumulative requests, frees,
and bytes. The `heap` field in `summary.json` preserves integer counts.
On-demand tracking leaves the starting and ending balances unknown.
Freeing storage allocated before recording can make the net change negative.
Before starting, check `Profiler::allocator_diagnostic()`. A message means
the selected heap streams need a request through `ProfilingAllocator`.
If the wrapper is missing, install it around the global allocator and
restart the application. The affected streams report unsupported coverage.
Process memory and logical resources continue recording independently.
The diagnostic returns `None` if no heap stream needs the wrapper or the
profiler has observed a wrapped request.

The hook updates fixed atomic counters. The worker publishes cumulative
`heap.*` trace counters when totals change. Their timestamps identify
the observation of a batch. Check `skipped` and the stream gaps for
incomplete observations. Four sessions can retain counters while their
workers finish. Wait for an earlier completion if all four are busy.

To find where allocations originate, enable `profiling-allocation-scopes`,
install the wrapper, and select `ProfileStream::AllocationScopes` with
`with_streams`. Selecting that stream alone keeps application timing, heap
totals, and stack tracing off. Bind the result of `profiling::scope!` until
the work finishes. Standard phases of compiled runtime, rendering, audio,
and physics probes also supply scope names with their timing streams off.

Read `ProfileSnapshot::allocation_scopes()` for cumulative counts and
requested bytes by subsystem and label. For example, if a loader requests
32 bytes, its child requests 128 bytes, and the loader then requests 64
bytes, the loader accounts for 96 bytes and the child for 128. Each
successful resize counts its new size once. A free on another thread adds
no allocation. Requests outside a registered scope share an unscoped group.

The profiler reserves 256 distinct subsystem and label pairs per session.
It assigns a slot on scope entry, then reads the thread-local slot during
allocation. Invalid labels or an exhausted registry cause visible gaps.
Inspect `dropped(ProfileStream::AllocationScopes)` for missing observations.
The session summary and full manual trace preserve `allocation_scopes`.
A shorter rolling window omits these session-wide aggregates.

To identify individual allocation sites, enable
`profiling-allocation-stacks`, install the wrapper, and select
`ProfileStream::AllocationStacks`. By default, this samples the first
request in each block of 1,024 eligible requests. For a focused capture,
use a policy to walk every request of at least 64 KiB inside a texture
loader. Include the stack stream in any explicit stream list.

```rust
use lambda::profiling::{AllocationStackPolicy, ProfilerBuilder};

let profiler = ProfilerBuilder::new()
  .with_allocation_stacks(AllocationStackPolicy {
    every: 1,
    minimum_bytes: 64 * 1024,
    scope: Some("game.texture"),
    ..Default::default()
  })
  .build()?;
```

The allocator excludes audio callbacks and filters successful requests by
size and innermost scope before sampling. The zero-based sample position
is `seed % every` in each block. Concurrent requests can arrive in different
orders. Scope filtering works with timing and attribution disabled.
Enabling stacks leaves heap totals independent.

Each recording allows up to 256 attempts and 32 frames per walk. Lower
`capacity` or `depth` to reduce work. Further selections increment
`dropped` without walking. A worker resolves symbols and preserves raw
addresses when names are unavailable. Only macOS on Apple Silicon has a
verified walker. Other targets report unsupported selections.

Inspect `ProfileSnapshot::allocation_stacks()` for eligibility, selected
requests, truncated samples, failures, and excluded callbacks. The summary
and full manual trace store the policy and samples in `allocation_stacks`.
Keep these files local because addresses and symbol names can identify
application code. Rolling windows omit session-wide stack samples.

To track live requested bytes between recordings, enable
`profiling-heap-baseline` and opt in when installing the global allocator.
This feature works independently of `profiling-allocations`.

```rust
use std::alloc::System;
use lambda::profiling::ProfilingAllocator;

#[global_allocator]
static ALLOCATOR: ProfilingAllocator<System> =
  ProfilingAllocator::new(System).with_startup_accounting();
```

Read `ALLOCATOR.startup_heap()` even when no session is running.
`StartupHeap::Live(bytes)` counts storage requested through the wrapper
across all threads, including the Rust runtime and profiler. Each successful
operation updates the balance, including calls between captures. A wrapper
created without the startup option returns `StartupHeap::Disabled`.

With allocation totals enabled, `starting_bytes` records the balance on
entry to `Profiler::start`, before recorder setup. `ending_bytes` adds the
observed session change to that balance. This excludes setup, background
recorder work, and teardown from the change. A session starting at 500 MB
that allocates 80 MB and frees 100 MB ends at 480 MB. Earlier allocation
sites remain unknown.

A missed operation or invalid balance makes `startup_heap()` return
`StartupHeap::Incomplete` for the rest of the process. Affected snapshots
and saved totals set `startup_incomplete` and leave both balances unknown.
Session counts remain available. Check `skipped` for gaps during capture.

For the simulation benchmark, run `profiler_overhead` with `--mode off`
in the default build. Build with `profiling-runtime` to compare
`--mode inactive` and `--mode recording` using the same inputs. This
workload measures one application scope per simulation step. Compare
absolute times alongside percentage changes when a clock tick represents
a significant fraction of the step.

The [standard recording targets](specs/runtime/profiler.md#performance-considerations)
of 1% additional median frame time and 3% additional 99th percentile
frame time are advisory. Valid comparisons require complete measurements
and zero unexpected event loss.

Applications enable `profiling` for standard measurements or select
individual features. Each profiling feature automatically enables
`profiling-core` through its Cargo dependencies. Each detail feature also
enables the corresponding standard feature. For example, selecting
`profiling-render-detail` also enables `profiling-render` and `profiling-core`.

The profiler measures central processing unit (CPU) time, graphics
processing unit (GPU) time, and memory. Audio and physics probes apply
only to subsystems already enabled by the application. Allocation totals,
scope attribution, call stacks, and startup accounting each enable
`profiling-allocator` independently. See the
[profiler specification](specs/runtime/profiler.md#cargo-features)
for the complete feature relationships.

| Feature                       | Purpose                                                                                             | Expected runtime cost                                      |
| ----------------------------- | --------------------------------------------------------------------------------------------------- | ---------------------------------------------------------- |
| `profiling-all`               | Combine `profiling`, `profiling-render-errors`, all detail features, and all allocator features.    | Selected constituent costs only.                           |
| `profiling`                   | Combine standard probes, resource tracking, and continuous recording support.                       | Selected constituent costs only.                           |
| `profiling-core`              | Capture controls, application probes, snapshots, short traces. Enables `lambda-rs-profiler/record`. | Per-event recording and background aggregation.            |
| `profiling-runtime`           | Frame intervals, waits, component phases.                                                           | Clock reads and events per phase.                          |
| `profiling-runtime-detail`    | Individual dispatches and operations.                                                               | Additional timings per operation.                          |
| `profiling-render`            | CPU rendering phases, draws, instances.                                                             | Phase timings and count updates.                           |
| `profiling-render-errors`     | Check encoding and submission for backend errors via `profile-render-errors`.                       | Error scopes and checks per phase when requested.          |
| `profiling-render-detail`     | Draw encoding, state, uploads.                                                                      | Events per command and upload.                             |
| `profiling-gpu`               | Pass timings via `profile-gpu-timestamps`.                                                          | Query pairs, pooled storage, asynchronous readback.        |
| `profiling-gpu-detail`        | Time nonempty draws through `profile-gpu-draw-timestamps`.                                          | Up to 64 pairs and records per submission.                 |
| `profiling-physics`           | Step, body, and collision statistics with `physics-2d`.                                             | Per-step timings and counts.                               |
| `profiling-physics-detail`    | Substep and spatial query timings.                                                                  | Extra events per substep and query.                        |
| `profiling-audio`             | Decode, device, callback, and playback statistics for enabled audio paths.                          | Timing and bounded callback summaries.                     |
| `profiling-audio-detail`      | Individual playback operation timings.                                                              | Additional events per operation.                           |
| `profiling-resources`         | Process sampling via `profile-process-memory` and logical resource accounting.                      | Periodic sampling and resource lifetime updates.           |
| `profiling-allocator`         | Expose the opt-in global allocator wrapper.                                                         | Dispatch and activity checks only when installed.          |
| `profiling-allocations`       | Count requests, frees, and bytes.                                                                   | Updates per allocator operation.                           |
| `profiling-allocation-scopes` | Attribute allocation volume to the active scope.                                                    | Scope tracking and lookup per allocation.                  |
| `profiling-allocation-stacks` | Collect selected stacks via `profile-stack-capture`.                                                | Filtering and potentially expensive stack walks.           |
| `profiling-heap-baseline`     | Optional live byte totals from startup.                                                             | Accounting on every operation, including between sessions. |
| `profiling-continuous`        | Enable `lambda-rs-profiler/segments` for continuous recording.                                      | Queue memory and sustained background disk writes.         |

## lambda-rs-platform

This crate provides platform and dependency abstractions for `lambda-rs`.
Applications MUST NOT depend on `lambda-rs-platform` directly.

Rendering backend
- `wgpu` (default): enables the `wgpu` backend.
- `wgpu-with-vulkan`: enables Vulkan support.
- `wgpu-with-metal`: enables Metal support.
- `wgpu-with-dx12`: enables DirectX 12 support.
- `wgpu-with-gl`: enables OpenGL/WebGL support.

Shader backends
- `shader-backend-naga` (default): uses `naga` for shader handling.

Audio
- `audio` (umbrella, disabled by default): enables platform audio support by
  composing granular platform audio features. This umbrella includes
  `audio-device`, `audio-decode-wav`, and `audio-decode-vorbis`.
- `audio-device` (granular, disabled by default): enables the internal audio
  backend module `lambda_platform::audio::cpal` backed by `cpal =0.17.1`.
- `audio-decode-wav` (granular, disabled by default): enables internal WAV
  decoding helpers in `lambda_platform::audio::symphonia` backed by
  `symphonia =0.5.5`. Validates RIFF structure and complete frames while
  applying the decoded byte limit. Work occurs only at load time.
- `audio-decode-vorbis` (granular, disabled by default): enables internal OGG
  Vorbis decoding helpers in `lambda_platform::audio::symphonia` backed by
  `symphonia =0.5.5`. Validates Ogg pages and complete single-stream packet
  decoding while applying the decoded byte limit. Work occurs only at load
  time.

Physics
- `physics-2d` (umbrella, disabled by default): enables the internal 2D physics
  backend (currently backed by `rapier2d`). Applications MUST NOT depend on
  `rapier2d` directly via this crate.

### Text backend

The following internal `lambda-rs-platform` features default to **off in
debug and release**.

- `text` (umbrella) enables `text-shaping` and `text-rasterization`.
  Its cost comes from those members.
- `text-shaping` loads standalone outline fonts, reads glyph paths and
  scaled metrics, and analyzes UTF-8 text. It retains font bytes and
  parsed tables. Analysis uses CPU time and temporary storage for
  grapheme boundaries, break opportunities and directional runs.
  Contextual shaping adds font table caches and CPU work for glyph
  selection, advances, positioning and ligature carets.
- `text-rasterization` enables `text-shaping` and `wgpu`. It converts
  shaped glyph outlines into linear coverage masks or signed distance
  fields. Rasterization uses CPU time and temporary outline and pixel
  storage on demand. A distance field also needs a temporary distance
  per texel. Its generation cost is independent of display scale.
  Each allocated atlas page uses 1 MiB of linear texture storage.
  Updating a region stages one byte per texel, including gutters.

The platform pins `icu_segmenter` and `icu_segmenter_data` 2.4.0
for Unicode 18.0 graphemes, the stable Unicode 15.1 line rules and
the compiled Thai dictionary. The data uses Common Locale Data
Repository (CLDR) 49.0. `unicode-bidi` 0.3.18 provides Unicode 16.0
directional classes. `language-tags` 0.3.2 parses language tags.
`harfrust` 0.16.2 shapes each run. `read-fonts` 0.47.0 provides
access to ligature carets. The engine requires no installed language
packs.

`ab_glyph_rasterizer` 0.1.10 draws quadratic and cubic outlines.

### Profiling probes

The internal `profile-gpu-timestamps` feature enables `wgpu` and lets the
engine request pass timestamps with `GpuBuilder::with_pass_timestamps(true)`.
The `profile-gpu-draw-timestamps` feature enables `profile-gpu-timestamps`.
With pass timing enabled, `GpuBuilder::with_draw_timestamps(true)`
requests in-pass support. Inspect `Gpu::draw_timestamps()` separately.
The `profile-probes` bundle enables `profile-gpu-timestamps`,
`profile-gpu-draw-timestamps`, `profile-render-errors`,
`profile-process-memory`, and `profile-stack-capture`. All six features
default to **off in debug and release**. The `profile-render-errors`
feature requires `wgpu`. Each requested check opens three error scopes
and polls each result once without waiting for the device.
The `profile-process-memory` probe reads process memory in bytes on a
dedicated worker during recording.

The builder checks required rendering features first. If the adapter lacks
timestamp support, rendering continues and `Gpu::pass_timestamps()` returns
`Unsupported`. A supported request reports nanoseconds per device tick or
`InvalidPeriod` for an unusable clock. Without a request, the result is
`Disabled` and the builder skips the clock lookup. A supported request
reserves eight batches of 32 pass pairs per device. Each batch uses a
query set and two 512-byte buffers. Lambda resolves all written pairs in
one batch per submission. On Metal, resolving in the render command buffer
can read an earlier frame's end timestamp. The worker waits for a queue
completion callback before it submits a separate resolve and copy on Metal.
It polls without blocking and maps the results asynchronously. If all
slots are busy, rendering proceeds and the profiler reports the gap.

On Apple silicon running macOS, `profile-stack-capture` lets a caller
record up to 32 return addresses in a prepared slot. An extra address
detects truncation. A worker resolves symbols later, outside the allocator.
A missing frame chain reports `Unavailable`. Other targets report
`Unsupported` until their walkers pass the allocator checks. Without the
feature, capture reports `Disabled`. Compiling the walker alone does not
install an allocator or initiate sampling.

Run the isolated [allocator test](../crates/lambda-rs/tests/profiling/stack_capture.rs)
with both features to check the known site, full slots, and thread exit.

```sh
cargo test -p lambda-rs --test profiling_stack_capture \
  --features profiling-allocator,lambda-rs-platform/profile-stack-capture
```

On macOS, run the [debugger commands](../crates/lambda-rs/tests/profiling/stack_capture.lldb)
with `lldb -b -s crates/lambda-rs/tests/profiling/stack_capture.lldb -- <binary>`.
Use the test binary path Cargo printed. Confirm both observation boundaries
stop once and both native breakpoint groups resolve with zero hits. The
first group checks allocation functions and the second checks locks and
waits. Repeat on each newly supported system.

| Feature                       | Purpose                                               | Expected runtime cost                     |
| ----------------------------- | ----------------------------------------------------- | ----------------------------------------- |
| `profile-probes`              | Compose available platform probes.                    | Selected constituent costs only.          |
| `profile-render-errors`       | Check for backend errors during a render phase.       | Three error scopes per checked phase.     |
| `profile-gpu-timestamps`      | Measure pass durations with optional queries.         | Pooled queries and asynchronous readback. |
| `profile-gpu-draw-timestamps` | Write and resolve in-pass timestamp pairs.            | Query sets and 128 KiB of buffers.        |
| `profile-process-memory`      | Process memory measurement.                           | Platform calls at the sample interval.    |
| `profile-stack-capture`       | Bounded platform stack walker.                        | Work proportional to sampled stack depth. |

## lambda-rs-profiler

The shared crate reads summaries without linking the engine or starting
a recorder. All three features default to **off in debug and release**.
Enabling `record` compiles the recorder. Creating it reserves one fixed
buffer and per-stream loss counters for each configured thread slot.
The consumer runs on one background thread. A full buffer rejects events
and reports the count and timestamps without delaying the producer.

Manual capture also reserves space for retained events. At the event limit,
the recorder counts further losses by thread and stream. When recording
stops, the consumer sorts and aggregates the events, encodes JavaScript
Object Notation (JSON), and writes the files. Wait for completion outside
callbacks before opening
`summary.json` or the Chrome Trace file `trace.json`.

| Feature      | Purpose                                            | Expected runtime cost                        |
| ------------ | -------------------------------------------------- | -------------------------------------------- |
| `record-all` | Combine `record` and `segments`.                   | Selected constituent costs only.             |
| `record`     | Collect events from registered threads.            | Fixed buffers, atomics, and a worker thread. |
| `segments`   | Extend `record` with the binary writer.            | Encoding, queue memory, and disk writes.     |

Continuous mode uses a second worker and at most six batches of record
storage, including the batch under construction and the one being written.
Each `segments/<number>.lps` file carries its own metric and thread
dictionary, session identity, time and frame bounds, ordered measurements,
and Adler-32 checksum. Open one with `Segment::open` or read the session
through `SessionReader` without enabling any recorder features.

The segment writer also indexes the latest counter times for each thread
and metric. It retains up to 65,536 lookup entries across the session.
This costs memory and work on the writer thread and reduces the number
of segment files decoded for a narrow export. Readers scan older segments
when a recording lacks this lookup or exceeds the entry budget.

## Changelog

- 0.1.95 (2026-12-31) — Document standard fixed-step scheduling and
  per-component opt-in with unchanged Cargo defaults.
- 0.1.94 (2026-12-30) — Document bounded WAV and Ogg Vorbis decoding with
  verified completion.
- 0.1.93 (2026-12-27) — Describe widget ownership and recording costs.
- 0.1.92 (2026-12-27) — Document the initial UI feature set.
- 0.1.91 (2026-12-27) — Catalog the UI features and their costs.
- 0.1.90 (2026-12-26) — Add the audio mixer to the audio umbrella and
  document its behavior and cost.
- 0.1.89 (2026-12-26) — Describe the proposed audio mixer, its runtime
  cost and the existing playback behavior it preserves.
- 0.1.88 (2026-12-26) — Remove the slot check for the retired `SetScissors` command.
- 0.1.87 (2026-12-26) — Clarify the remaining slot check for `SetScissors`.
- 0.1.86 (2026-12-25) — Record the always-on viewport and scissor checks.
- 0.1.85 (2026-12-25) — Distinguish the proposed rectangle checks from
  the existing optional encoder and render target checks.
- 0.1.84 (2026-12-25) — Clarify that the demo owns its comparison fonts.
- 0.1.83 (2026-12-25) — Document bundled font access with `text-layout`.
- 0.1.82 (2026-12-25) — Clarify how unified text features affect command
  matches and link the application guide.
- 0.1.81 (2026-12-24) — Describe text profiling phases, work counts and peak storage.
- 0.1.80 (2026-12-24) — Document text command submission and device costs.
- 0.1.79 (2026-12-24) — Document text limits, visible instances and retained bounds.
- 0.1.78 (2026-12-23) — Document text placement, picking and shared batches.
- 0.1.77 (2026-12-23) — Record single-channel atlas storage and upload costs.
- 0.1.76 (2026-12-23) — Describe distance field generation and temporary storage.
- 0.1.75 (2026-12-23) — Document optional rasterization and mask storage.
- 0.1.74 (2026-12-23) — Document the optional text markup parser.
- 0.1.73 (2026-12-23) — Describe typed spans and the cost of recoloring a layout.
- 0.1.72 (2026-12-23) — Document retained caret and selection geometry.
- 0.1.71 (2026-12-23) — Describe text alignment and ink measurements.
- 0.1.70 (2026-12-23) — Document language, direction and wrapping controls.
- 0.1.69 (2026-12-23) — Describe contextual shaping and retained layout costs.
- 0.1.68 (2026-12-23) — Record the platform's text analysis data and costs.
- 0.1.67 (2026-12-23) — Link the proposed text features to the draft
  specification and distinguish their costs from available features.
- 0.1.66 (2026-12-23) — Document retained fonts and style variants
  under the engine text features.
- 0.1.65 (2026-12-23) — Document opt-in platform font loading,
  outline decoding and measurement.
- 0.1.64 (2026-12-23) — Catalog proposed text layout, rendering, markup,
  and platform features and their expected costs.
- 0.1.63 (2026-12-22) — Clarify backend selection, OpenGL verification
  and the DirectX 11 compatibility alias.

- 0.1.62 (2026-12-22) — Clarify the expected exit status when testing
  a failed component update.
- 0.1.61 (2026-12-22) — Remove historical profiler measurements and retain
  the benchmark instructions and advisory targets.
- 0.1.60 (2026-12-22) — Use interactive window closure for rendering and
  physics recordings. Keep fixed run lengths in profiler workloads.
- 0.1.59 (2026-12-22) — Run ordinary demos with native launch settings,
  optional diagnostics and explicit frame limits.
- 0.1.58 (2026-12-22) — Describe launch modes and selection of standard and
  detailed native probes without application setup.
- 0.1.57 (2026-12-22) — Run component capture and event timing checks
  through the dedicated profiler demo.

- 0.1.56 (2026-12-22) — Document bounded counter indexing costs for continuous
  sessions and the fallback for older recordings.

- 0.1.55 (2026-12-21) — List profiler bundles before individual probes,
  include render error tracking in `profiling-all`, and clarify how
  capture modes affect startup.

- 0.1.54 (2026-12-21) — Include input mapping, startup validation, and the
  costs of axis queries and frame cleanup alongside profiling.

- 0.1.53 (2026-12-21) — Document worker registration, producer queue
  sampling and per-submission and presentation markers.

- 0.1.52 (2026-12-21) — Describe individual draw measurements, query
  capacity, storage costs and pass-only fallback.

- 0.1.51 (2026-12-21) — Distinguish software timestamp checks from
  physical GPU timing measurements.
- 0.1.50 (2026-12-21) — Show automatic hitch capture and explain how
  expired and missing child scopes affect self time.
- 0.1.49 (2026-12-21) — Clarify the advisory timing targets and required
  data quality checks for profiler benchmarks.
- 0.1.48 (2026-12-20) — Describe continuous storage budgets, unsaved records,
  and read-only segment recovery.
- 0.1.47 (2026-12-20) — Describe continuous launch, segment rotation, bounded
  writer queues, and offline inspection.
- 0.1.46 (2026-12-20) — Document finalized session lookup, frame trends,
  bounded percentile estimates, and exact trace queries.
- 0.1.45 (2026-12-20) — Explain how to check allocator availability before
  recording and which measurements remain usable without the wrapper.
- 0.1.44 (2026-12-20) — Document opt-in allocation stack sampling, size
  and scope filters, bounded storage, and platform support.
- 0.1.43 (2026-12-20) — Document exclusive allocation counts and bytes by scope,
  independent stream selection, and attribution limits.
- 0.1.42 (2026-12-20) — Document opt-in startup heap accounting, session
  balances, and incomplete coverage.
- 0.1.41 (2026-12-20) — Document on-demand allocation totals, resize accounting,
  and the level buffer example.
- 0.1.40 (2026-12-20) — Explain logical resource gauges, shared storage,
  and partial coverage on late activation.
- 0.1.39 (2026-12-20) — Document process memory sampling, platform measures,
  query intervals, and stale or missing readings.
- 0.1.38 (2026-12-20) — Document audio timings, callback budgets, queue failures,
  and the manual sine wave recording.
- 0.1.37 (2026-12-20) — Document physics step and query probes, the automatic
  collision capture, and the fixed physics benchmark.
- 0.1.36 (2026-12-20) — Explain optional GPU draw negotiation and the
  independent fallback to whole-pass timings.
- 0.1.35 (2026-12-20) — Document render detail selection, command order,
  pass labels, upload timings, and the instancing demo.
- 0.1.34 (2026-12-20) — Describe CPU rendering phases, draw counts, and
  optional backend diagnostics.
- 0.1.33 (2026-12-20) — Describe frame intervals, wait accounting, actual
  presentations, and opt-in dispatch timings.
- 0.1.32 (2026-12-20) — Document automatic hitch capture, timing controls,
  runtime costs, and linked trace parts.
- 0.1.31 (2026-12-20) — Describe rolling launch, bounded history, asynchronous
  capture saves, and retained coverage.
- 0.1.30 (2026-12-20) — Describe live snapshots, publication cadence, reader
  limits, and final timing reconciliation.
- 0.1.29 (2026-12-20) — Document launch settings, stream selection, storage
  limits, and recording ownership at runtime exit.
- 0.1.28 (2026-12-20) — Document bounded stack collection, platform coverage,
  and the isolated allocation and lock checks.
- 0.1.27 (2026-12-19) — Document opt-in allocator installation, forwarding,
  and the cost of idle and active checks.
- 0.1.26 (2026-12-19) — Document GPU pass recording, pooled readback,
  Metal completion ordering, and two-pass demo verification.
- 0.1.25 (2026-12-19) — Document optional pass timestamp negotiation,
  capability reports, and the initial platform probe bundle.
- 0.1.24 (2026-12-19) — Describe idle probe checks, session clocks, runtime
  component timings, fixed-length demo captures, and measured scope costs.
- 0.1.23 (2026-12-19) — Describe manual application probes, counter aggregation,
  and the initial profiling bundles.
- 0.1.22 (2026-12-19) — Document manual capture limits and background output costs.
- 0.1.21 (2026-12-19) — Describe thread buffer costs and the recording features
  enabled by the current shared crate.
- 0.1.20 (2026-12-19) — Group profiling features by crate and clarify
  automatic dependencies and runtime activation.
- 0.1.19 (2026-12-19) — Document profiler features, defaults, dependencies,
  and runtime costs.
- 0.1.18 (2026-03-25): Expand `physics-2d` documentation to include collision
  events, collision filtering, and spatial queries.
- 0.1.17 (2026-03-14): Update `physics-2d` coverage to include 2D colliders.
- 0.1.16 (2026-02-13): Document 2D rigid bodies under `physics-2d` and update
  metadata.
- 0.1.15 (2026-02-10): Document `audio-playback` in `lambda-rs` and update
  metadata.
- 0.1.14 (2026-02-06): Document 2D physics feature flags in `lambda-rs` and
  `lambda-rs-platform`.
- 0.1.13 (2026-02-02): Document `SoundBuffer` decode features for WAV and OGG
  Vorbis in `lambda-rs` and the corresponding platform decode features.
- 0.1.11 (2026-01-30): Make `lambda-rs` audio features opt-in by default.
- 0.1.10 (2026-01-30): Document Linux system dependencies required by the
  default audio backend.
- 0.1.9 (2026-01-30): Clarify workspace default audio behavior after enabling
  `lambda-rs` audio features by default.
- 0.1.8 (2026-01-30): Enable `lambda-rs` audio features by default and update
  audio feature defaults in documentation.
- 0.1.7 (2026-01-30): Group features by crate and document audio feature flags.
- 0.1.6 (2026-01-25): Remove the deprecated legacy shader backend
  documentation.
- 0.1.5 (2025-12-22): Align `lambda-rs` Cargo feature umbrella composition with
  the documented render-validation feature set, including `render-validation-pass-compat`
  and `render-validation-render-targets`.
- 0.1.4 (2025-11-25): Document `render-validation-render-targets`, record its inclusion in the `render-validation` umbrella feature, and update metadata.
- 0.1.3 (2025-11-25): Rename the instancing validation feature to `render-validation-instancing`, clarify umbrella composition, and update metadata.
- 0.1.2 (2025-11-25): Clarify umbrella versus granular validation features, record that `render-validation-all` includes `render-instancing-validation`, and update metadata.
- 0.1.1 (2025-11-25): Document `render-instancing-validation` behavior and update metadata.
- 0.1.0 (2025-11-17): Initial document introducing validation features and behavior by build type.
