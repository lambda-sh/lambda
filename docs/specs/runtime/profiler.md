---
title: "Lambda Game Engine Profiler"
document_id: "runtime-profiler-2026-12-19"
status: "draft"
created: "2026-12-19T19:43:03Z"
last_updated: "2026-12-30T03:57:05Z"
version: "0.1.28"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "b32aa85a9ed546db3e414157061e7e11af83c4eb"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["spec", "runtime", "profiling", "rendering", "memory", "physics", "audio"]
---

# Lambda Game Engine Profiler

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
  - [Goals](#goals)
  - [Non-Goals](#non-goals)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
    - [Standard Application Setup](#standard-application-setup)
    - [Optional Application Measurements](#optional-application-measurements)
    - [Programmatic Control](#programmatic-control)
  - [Session Lifecycle](#session-lifecycle)
    - [Launch Settings and Ownership](#launch-settings-and-ownership)
  - [Capture Modes](#capture-modes)
  - [Frame Attribution](#frame-attribution)
  - [Engine Instrumentation](#engine-instrumentation)
    - [Runtime and Application](#runtime-and-application)
    - [CPU Rendering](#cpu-rendering)
    - [Physics](#physics)
    - [Audio](#audio)
    - [GPU Timing](#gpu-timing)
      - [Native Draw Timing](#native-draw-timing)
      - [Diagnostic Replay on Apple Silicon](#diagnostic-replay-on-apple-silicon)
  - [Memory Profiling](#memory-profiling)
    - [Resource Accounting](#resource-accounting)
    - [Heap Tracking Setup](#heap-tracking-setup)
    - [Heap Accounting](#heap-accounting)
    - [Stack Selection and Allocator Safety](#stack-selection-and-allocator-safety)
  - [Live and Historical Views](#live-and-historical-views)
  - [Recording Formats](#recording-formats)
    - [Session Metadata](#session-metadata)
    - [Lambda Session Files](#lambda-session-files)
    - [Chrome Trace Event Export](#chrome-trace-event-export)
  - [Offline Analysis](#offline-analysis)
    - [Choosing an Analysis Command](#choosing-an-analysis-command)
    - [Investigating an 80 ms Frame](#investigating-an-80-ms-frame)
  - [Validation and Errors](#validation-and-errors)
    - [Diagnostics and Recovery](#diagnostics-and-recovery)
    - [Expired History and Lost Events](#expired-history-and-lost-events)
  - [Cargo Features](#cargo-features)
  - [Environment Variables](#environment-variables)
- [Constraints and Rules](#constraints-and-rules)
- [Performance Considerations](#performance-considerations)
  - [Measurement Variability](#measurement-variability)
- [Requirements Checklist](#requirements-checklist)
- [Implementation Milestones](#implementation-milestones)
  - [Deferred Overlay](#deferred-overlay)
- [Verification and Testing](#verification-and-testing)
  - [Release Evidence](#release-evidence)
  - [CPU Runner Checks](#cpu-runner-checks)
  - [Unit and Integration Tests](#unit-and-integration-tests)
  - [Build Matrix](#build-matrix)
  - [Manual Checks](#manual-checks)
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

Twenty minutes into a game, one frame takes 80 ms. By the time the
developer notices the hitch, the game is running smoothly again. With
automatic capture enabled, Lambda saves the seconds around that frame.
The developer can see whether a component ran extra simulation steps, a
render pass took longer, or a burst of allocations coincided with the hitch.

Lambda records application and engine work together so game developers
and engine contributors can investigate the same frame. They can follow
work across the central processing unit (CPU) and graphics processing unit
(GPU), inspect memory use, and compare the result with an earlier build.

The first release provides a Rust application programming interface (API),
launch settings, and an offline command-line interface (CLI). The same
data will support an overlay once Lambda has a native user interface (UI).
The [requirements checklist](#requirements-checklist) links each
capability to its implementation or verification checks.

## Scope

### Goals

- Make standard measurements useful without changes to game logic. Allow
  developers to add timed scopes, counters, and markers on the same timeline.
- Support manual, rolling, and automatic captures. Enable detailed probes per
  subsystem and four independent memory measurements.
- Keep recording bounded and nonblocking. Compile profiling out by default
  and allow a prepared application to start and stop it at runtime.
- Retain local summaries, selected traces, and optional continuous recordings.
  Use the Chrome Trace Event format to export selected time ranges as
  JavaScript Object Notation (JSON).
  Share compact performance baselines through version control.
- Expose live snapshots, historical comparisons, graph data, and frame lookup
  before the engine can render the overlay.

### Non-Goals

- Shipping the native overlay in the first release or requiring a window.
- Changing component callbacks, event delivery, simulation, or presentation
  policy to collect measurements.
- Inferring physical GPU residency from resource sizes or reconstructing
  allocation sites from activity before tracking began.

## Terminology

- **Session** means one interval from start to stop with a unique identifier.
  A **capture** retains detail for a selected interval within a session.
- **Stream** means a selectable source of measurements. **Coverage** records
  which intervals and measurements are available, sampled, or incomplete.
- **Frame** means a logical runtime update and the work it initiates. A
  presentation counts a call that hands a rendered surface frame to the
  platform. Display scanout time is outside this definition.
- **Scope** measures elapsed time between entry and exit on one thread.
  **Self time** excludes the union of that scope's direct child intervals.
- **Baseline** means a portable performance summary. A **startup heap total**
  means live bytes observed by the allocator wrapper since process startup.
- The capitalized terms MUST, MUST NOT, SHOULD, and MAY follow
  [RFC 2119](https://www.rfc-editor.org/rfc/rfc2119).

## Architecture Overview

```text
Application scopes + engine probes + platform measurements
                       |
              bounded producer buffers
                       |
               background consumer
                /                 \
    immutable snapshots       summaries + captures + segments
              |                            |
          live reader          shared session reader and analysis
              |                     /                  \
         future overlay <---- history              offline CLI
```

- **`lambda-rs`.** Expose `lambda::profiling`, wire the runtime and subsystem
  probes, and translate platform capabilities into Lambda types.
- **`lambda-rs-platform`.** Negotiate device support and encapsulate GPU
  queries, process memory sampling, and platform stack collection.
- **`crates/lambda-rs-profiler`.** Own event definitions, bounded
  collection, aggregation, recording formats, readers, comparisons, and export.
  Depend on neither engine crate.
- **`tools/lambda_profile`.** Build `lambda-profile-tool` with binary
  `lambda-profile` using `lambda-rs-args` and the shared reader. Keep
  windowing, audio, and GPU dependencies out of the CLI.

The public API MUST hide dependency types. The engine MUST use an optional
path and version dependency on the shared crate. The CLI and future overlay
MUST use the same metric definitions, aggregation, and comparison rules.

## Design

### API Surface

#### Standard Application Setup

Enable `profiling` on the application's existing `lambda-rs` dependency
or compile just the probes you need. Launch the same executable with
`LAMBDA_PROFILE=manual` to capture a short run. For example, to inspect
an existing game that uses Lambda's runtime, run

```sh
LAMBDA_PROFILE=manual cargo run --release --features lambda-rs/profiling
```

The [application runtime](../../../crates/lambda-rs/src/runtimes/application/mod.rs)
MUST handle setup before creating the renderer, including negotiation of
supported GPU timestamps. A windowless tool can record a physics world
or audio playback through the same launch settings. Neither path requires
an import, a builder change, a marker, or a call to start or stop recording.

Leave `LAMBDA_PROFILE` unset or set it to `off` for an ordinary launch.
Use [programmatic control](#programmatic-control) for custom capture
boundaries, snapshots, worker registration or heap measurements.

Run the [windowed example](../../../crates/lambda-rs/examples/profile_hitch.rs)
using the [feature guide](../../features.md#profiling). It adds an 80 ms
delay to update 721, marks the delay with `game.hitch`, and submits one
named background pass. Compare `game.load` against `game.background` to
distinguish the simulated CPU delay from the GPU work.

#### Optional Application Measurements

Standard timing can show that an update took 39 ms. An application counter
can distinguish a single slow simulation step from several catch-up steps.
The following helper runs inside an existing recording. It adds no session
setup to the update loop.

```rust
use lambda::profiling;

fn simulate(steps_this_frame: u32, mut simulate_step: impl FnMut()) {
  let _scope = profiling::scope!("game.simulation");
  for _ in 0..steps_this_frame {
    simulate_step();
  }
  profiling::counter!("game.steps", steps_this_frame);
  if steps_this_frame > 1 {
    profiling::marker!("game.catch_up");
  }
}
```

- `scope!` returns a thread-bound guard that closes on normal or early exit.
  `counter!` records a number and `marker!` records an instant. Give each
  definition a stable name, kind, unit, and aggregation rule. Here,
  `game.steps` counts steps per update.
- Use static labels or identifiers registered before the hot path.
  Lambda MUST select enabled or inert macro definitions inside its crate.
  Compiled-out macros MUST skip argument evaluation so instrumentation
  adds no work and downstream crates need no matching feature flags.

The thread that starts a recording can emit probes immediately. Other
application workers MUST call `Profiler::register_thread()` on a clone
of that profiler before their first measured task. Registration claims a
bounded queue and prepares thread-local storage. Keep the returned
`ThreadRegistration` guard on the worker until its last scope closes.
Join workers or release their guards before stopping. Register again for
each session. A duplicate registration or a full registry returns an error.

An active application stream counts rejected worker probes without
evaluating their arguments. Look for `unregistered_thread` in `gaps`.
Thread zero groups these rejections because the workers have no assigned
identifier. A rejected sample makes the affected interval incomplete.

By default, `counter!(name, value)` MUST report the **last observed
value** in the selected interval. Use the sample timestamp to determine
which observation came last. A counter with no samples has no value.
For example, if successive updates report 4, 2, and 3 steps, the summary
shows 3. The trace retains all three samples.

The default unit is `count`. A developer MAY specify a unit and aggregation
rule once on the builder. For example, each upload reports its own size,
so the following configuration adds the sizes to get the total bytes
uploaded during the interval.

```rust
use lambda::profiling::{CounterAggregation, ProfilerBuilder};

let builder = ProfilerBuilder::new()
  .with_counter("game.uploaded", "bytes", CounterAggregation::Sum);
```

Use `Last` for the latest measurement, `Sum` for accumulated values,
`Maximum` for the peak, or `Count` for the number of samples. Store the
unit and rule with the metric definition. A conflicting definition MUST
fail validation before recording starts.

#### Programmatic Control

A game that binds capture to a shortcut can pass `profiler.clone()` to the
builder and keep the original handle. A windowless application can use the
handle directly. The application only needs explicit start and stop calls
when it owns the session.

- `ProfilerBuilder` selects mode, streams, detail, thresholds, history,
  capture tail, sample rates, memory and disk limits, and output directory.
  `build` validates the settings. The handle reports available capabilities
  and any changes after device creation. Call
  `Profiler::allocator_diagnostic()` before starting to check whether
  requested heap streams have seen a wrapped allocation. A missing
  wrapper leaves process and logical resource measurements available.
- `Profiler::start` registers the caller and returns a `Recording`. In
  rolling mode, `Recording::save_recent` saves the recent window while
  recording continues. `Recording::stop` ends the session.
- Saving and stopping return completion handles with status, errors, and
  an explicit `wait` operation. Wait only outside engine callbacks so disk
  activity cannot delay a frame. `Profiler::snapshot` returns the latest
  published snapshot if available.

### Session Lifecycle

1. **Prepare.** Allocate bounded buffers, register threads and metrics, and
   request supported device features before use. Registration MUST occur
   outside timing, allocation, and audio callbacks.
2. **Start.** Admit one active recording per process so custom events and
   allocator observations have one destination. Reject a competing start with
   `ProfilerError::Busy`. Assign a fresh session identifier and clock origin.
3. **Record.** Gate each stream on compiled support and runtime selection.
   Apply changes at a recorded boundary. Preserve the enabled intervals so a
   newly selected stream makes no claim about earlier work.
4. **Stop.** Close admission, drain accepted data in the background, and bound
   the wait for outstanding GPU results. Report incomplete scopes and queries.
   A late guard or callback MUST NOT write into a subsequent session.
5. **Finalize.** Publish the summary, capture index, and completion status.
   Finalize on normal exit and runtime errors before the consuming
   [runtime entry point](../../../crates/lambda-rs/src/runtime.rs) exits.
   The host MAY wait outside latency-sensitive paths.

#### Launch Settings and Ownership

With `profiling-core`, Lambda MUST resolve session ownership outside
measured work. Compiling a probe makes it available. Launching with an
active mode selects the compiled standard streams for enabled systems.
Heap tracking still requires the application to install the allocator
and select its streams. A build without the recorder ignores these settings.

- **Application control.** An explicitly attached profiler takes precedence
  over implicit launch settings, even when off or waiting for a manual start.
  `ProfilerBuilder::new()` ignores the environment. `from_env()` reads mode
  and directory, and explicit setters override them. An attached manual
  handle waits for `start()`. Lambda MUST reuse an existing recording on
  its owner thread and MUST NOT stop a recording started by the caller.
- **Runtime control.** Without an explicit handle or active owner, read
  launch settings once before the event loop. Component construction MUST
  NOT start a competing standalone session. Stop and wait on success and
  ordinary errors. Surface configuration and publication failures without
  hiding a runtime failure.
- **Standalone control.** Without a runtime, initialize once at native setup
  on the calling thread, before building a physics world, opening or
  enumerating audio devices, decoding audio, or creating a render context.
  Share one recording across subsequent operations. If the same thread
  enters a runtime, hand ownership to it. Otherwise publish on normal
  process exit. Report failures on standard error and preserve native API
  results. Forced termination can leave an unfinished session.
- **Hot paths.** Never read launch settings or initialize a recorder from
  a physics step, draw, allocator hook or audio callback. The caller's
  thread supplies ordinary probes and the audio callback retains its
  dedicated buffer. Additional application threads need explicit registration.
  Frame triggers and frame-linked GPU timings require runtime frames.

`LAMBDA_PROFILE_DIR` overrides `.cache/lambda/profiles`. The following
`LAMBDA_PROFILE` values describe Lambda-owned launches. Starting a
recording automatically is independent of the hitch trigger.

| Mode             | Result on normal shutdown                                |
| ---------------- | -------------------------------------------------------- |
| Unset or `off`   | No implicit recorder, query requests or session files.   |
| `manual`         | One bounded trace from setup through shutdown.           |
| `rolling`        | Summary and the most recent window within limits.        |
| `automatic`      | Summary and triggered windows with `profiling-runtime`.  |
| `continuous`     | Summary and segments with `profiling-continuous`.        |

For implicit launches, `LAMBDA_PROFILE_DETAIL` selects a comma-separated
subset of `runtime`, `render`, `gpu`, `physics`, `audio` and `render-errors`.
Validate each request against the corresponding [Cargo features](#cargo-features)
and enabled systems. Omission selects standard probes. An inactive launch
ignores detail and output settings. Explicit handles select their own
detail and diagnostic options.

### Capture Modes

- **Manual.** Start before loading a level and stop after the first playable
  frame to measure a repeatable operation. Preserve detail between requests
  within configured limits and report truncation.
- **Rolling.** Keep recent events within time and byte limits while testing
  a game. If a camera pan stutters, press a bound shortcut to save the
  preceding seconds. Recording continues as the oldest unsaved events expire.
- **Automatic.** Arm rolling history for an intermittent hitch during a long
  playtest. With `profiling-runtime` and the runtime stream enabled, a
  complete frame lasting at least 50 ms triggers a save by default. Use
  `with_hitch_threshold` for a positive threshold and `with_capture_tail`
  for the time after each hitch. The default tail is two seconds. Zero
  ends the window at the trigger. Retain the frame, history, and tail.
- **Continuous.** Stream the entire session to recoverable segments to
  investigate gradual memory growth or a slowdown with no clear trigger.
  Maintain a separate summary. Budget disk space for sustained writes.
  Streaming ends when the session stops or reaches its storage limit.

For a trigger at 47 seconds with five seconds of history and a two-second
tail, the requested range is `[42 s, 49 s)`. Report actual bounds if
history expired, recording started late, or the application stopped early.
A second hitch at 48 seconds extends the tail to 50 seconds. Preserve
both reasons, including the frame, trigger time, raw interval, measurement
basis, measured duration, threshold, and tail. Use start-to-start time
under `Poll` and active work under `Wait` and `WaitUntil` when idle time
is unknown. A suspension breaks the interval.

Overlapping requests MUST form one logical capture. Split full buffers
into bounded parts and link each continuation to its predecessor. If a
hitch at 52 seconds requests `[47 s, 54 s)` after publication through
50 seconds, append only `[50 s, 54 s)` with the same capture identifier.
Keep published files immutable. Each observation and reason belongs to
one part even if a split falls between events at the same timestamp.
Adjacent windows without overlap start separate captures. Preserve the
session summary when recording stops before the requested end.

A save or trigger MUST NOT copy an unbounded window on the caller's thread.
A windowless application can use elapsed time and manual requests.

### Frame Attribution

In the [application loop](../../../crates/lambda-rs/src/runtimes/application/mod.rs),
each `AboutToWait` starts one update across the component stack. The
runtime calls `on_update` on each component. After a successful update,
when presentation rules allow rendering, it calls `on_render` and sends
that component's commands to the
[renderer](../../../crates/lambda-rs/src/render/mod.rs). Empty command
lists skip rendering. A surface frame is presented only if one was acquired
and the render path reaches presentation.

With [fixed-step scheduling](fixed-step-scheduling.md#behavior),
a component opts in by returning a clock after attachment. That setup
precedes the first frame and MUST NOT count as a tick. The runtime MUST
preserve the component's original index when it wraps the component.
Only participants receive fixed callbacks and reports. Include both in
the existing component update scope under the original frame identifier.
A tick MUST NOT start a profiler frame.

A component with no clock keeps its ordinary update scope. Count physics
steps only at the world, even when a callback steps several worlds or
the scheduler drops overdue time. The [frame test](../../../crates/lambda-rs/src/runtimes/application/fixed_step_tests.rs)
checks both the physics-only trace and the runtime update ancestry.

One update can therefore produce no presentations or several. An editor
might update its selection without drawing, while two components might
each submit a surface pass. Treating updates as displayed frames would
give the wrong presentation rate in both cases.

1. **Identify work at the start.** Assign a frame identifier before the
   first component runs. Every component and submission from that update
   can then carry the same identifier, even if an update fails, skips
   rendering, or produces a GPU result several updates later.
2. **Close the interval at the next start.** If update 41 starts at 100 ms
   and update 42 starts at 180 ms, the 80 ms interval belongs to update 41.
   Lambda passes that elapsed time into update 42. Charging it to 42 would
   shift the hitch onto work that had yet to run. Closing at the last draw
   would miss intervening waits and fail for a frame with no draw.
3. **Keep only complete intervals.** Mark the recording edges, suspension,
   and resume. Exclude intervals missing either endpoint or spanning a
   suspension from pacing statistics so partial frames and time away from
   the application cannot distort percentiles.
4. **Separate pacing from work.** Record active time, raw start-to-start
   time, wait duration, and reason. An 80 ms interval with 75 ms of planned
   sleep can mean only 5 ms of work. Under `Wait` and `WaitUntil`, automatic
   triggers MUST exclude intentional sleep so an idle editor does not look
   stalled. If the wait is unknown, use measured active work for that
   trigger and label the fallback.
5. **Count activity at its source.** Track updates, submissions, and
   presentations separately. Divide actual presentations by elapsed
   seconds to report the presentation rate. Keep distinct identifiers for
   component instances, threads, submissions, passes, and presentations so
   a retry or late GPU result can be traced to its initiating frame.
   Preserve work outside frames by thread and time range.

   With `profiling-runtime`, each successful queue submission emits
   `runtime.submitted` with a session-wide `submission` number. Each
   surface handoff emits `runtime.presented` with that same number and
   a distinct `presentation` number. Both sequences start at one.
   `FrameEvent` exposes both links. For example, an offscreen list and
   two surface lists produce submissions 1, 2 and 3. Presentations 1 and 2
   refer to submissions 2 and 3. Acquisition retries consume neither
   number. GPU pass and draw results use the same submission number.

6. **Avoid double counting.** A 12 ms update containing 9 ms of physics
   has 3 ms of self time. Preserve per-thread nesting and subtract the
   union of direct child intervals once. Mark self time incomplete when
   child spans are missing. Worker threads and GPU passes can overlap the
   update, so summing their durations would overstate elapsed time.

Rolling, automatic, and continuous recording MUST account for scopes on
the consumer before a history window expires or a segment leaves memory.
Keep at most 16,384 unresolved parent and child links. Match by thread
and scope across publications. An expired trace can still have complete
session totals. If any call cannot be reconciled, leave that metric's
self time unknown. A measured zero means children covered the full span.
Use the finalized cumulative snapshot for comparison. Recent windows can
split a scope from its children.

### Engine Instrumentation

Standard recording MUST cover enabled subsystems without application probes.
Developers MAY select multiple detailed streams independently. Each detailed
stream includes its standard measurements.

| Subsystem | Standard                               | Detailed              |
| --------- | -------------------------------------- | --------------------- |
| Runtime   | Frame pacing, events, component phases | Individual operations |
| Rendering | Acquire, encode, submit, present       | Draws, state, uploads |
| GPU       | Named pass durations                   | Per-draw durations    |
| Physics   | Step durations, bodies, collisions     | Substeps and queries  |
| Audio     | Decode, device, callback, playback     | Playback operations   |

#### Runtime and Application

Measure startup once, then time dispatch, intentional waits, component
updates and `on_render` separately. Tag the last two with the component
instance. The update phase includes `on_update` and any scheduled work
described above. Detail adds individual event and operation timings.
Close the update scope on any failure, including a failed fixed callback,
before skipping that component's render.

#### CPU Rendering

Measure surface acquisition, command encoding, submission, and presentation
individually. A slow acquire can otherwise look like expensive command
encoding. Count surface acquisition attempts and retries separately. An
offscreen-only list MUST NOT report a surface acquisition or presentation.

**Standard CPU recording.** With `profiling-render`, count each draw that
reaches the [encoder](../../../crates/lambda-rs/src/render/encoder.rs)
as an attempt. Track validation rejections, empty ranges, and nonempty
draws issued after the enabled checks separately. Count instances by
range length. Publish submitted draws and instances only after a normal
queue handoff with no known failure. A failed list retains its attempted
and encoded counts. A retry MUST NOT duplicate submitted work. Backend
acceptance remains unverified. Keep existing validation settings and error
delivery unchanged in standard mode.

**Optional backend diagnostics.** Enable `profiling-render-errors` and
request `ProfilerBuilder::with_render_error_tracking(true)` with the
render stream. Check encoding and submission separately for validation,
internal, and out-of-memory errors. Record the phase and category and
surface the diagnostic through the renderer. A reported error prevents
crediting that batch as submitted. Count reports, never infer a number of
rejected draws from a batch error. Distinguish disabled, incomplete, and
checked phases. Never wait for device completion. Measure this extra cost
separately from standard recording.

For example, if a list attempts 100 draws and two have empty ranges,
98 nonempty draws can reach the queue. A backend error for that batch
does not identify which draw caused it. Neither a normal CPU return nor
an empty error scope proves that the GPU completed those 98 draws.
`profiling-render-detail` independently adds draw encoding times, state
changes, and uploads.

#### Physics

Time each [world step](../../../crates/lambda-rs/src/physics/mod.rs)
and count bodies, steps, and collisions per update. Count events from the
existing backend drain before the engine queues them. The profiler MUST NOT
step the world again or drain the application's events. Detail times each
substep and spatial query to distinguish a costly query from many ordinary
steps.

#### Audio

Measure decoding, device initialization, playback counts, and queue failures.
Compare [callback time](../../../crates/lambda-rs/src/audio/playback/callback.rs)
with the time available to fill the buffer. Divide sample frames by sample
rate to get that budget in seconds. For example, 480 frames at 48,000 frames
per second allow 10 ms. A longer callback indicates an overrun risk. Only
backend evidence confirms an underrun. Publish preallocated summaries and
optional playback operation timings without changing samples or scheduling.

#### GPU Timing

Timing a CPU submission only establishes when the CPU handed off the work.
Measure execution on the device to distinguish slow encoding from a slow
pass.

1. At [device creation](../../../crates/lambda-rs-platform/src/wgpu/gpu.rs),
   negotiate optional pass timestamps and in-pass timestamps separately.
   Preserve existing required device features. Unsupported profiling requests
   MUST leave rendering and CPU recording usable.
2. Pool query slots and readback buffers. Write timestamp pairs at supported
   [pass boundaries](../../../crates/lambda-rs-platform/src/wgpu/render_pass.rs)
   and, when requested and supported, around individual draws. Batch query
   resolution by submission and read back asynchronously.
3. Convert valid differences using the device timestamp period. Attach
   results to the original session, frame, submission, and pass even when
   later frames have finished. Mark pending, invalid, exhausted, or timed-out
   results explicitly. Never stall a frame to recycle a slot.
4. Without a verified mapping between clocks, expose a GPU duration linked to
   its work. Export it as duration metadata or a labeled measurement without
   inventing a CPU start time. With clock correlation, use distinct GPU tracks.

##### Native Draw Timing

Step 18b checks timestamp writes and readback on CPU runners. Step 18c
instruments Lambda draws on adapters that support in-pass timestamps.
Step 18d defers physical accuracy and overhead checks until compatible
hardware is available. A software renderer measures its own execution
on the CPU. Keep those observations separate from hardware baselines.

Enable `profiling-gpu-detail` and select
`ProfilerBuilder::with_detail(&[ProfileStream::Gpu])` before device
creation. This selects the optional `profile-gpu-draw-timestamps` path.
Standard GPU recording MUST request only pass timing. Disabling device
timestamps overrides both requests. The device MUST retain usable pass
timing when it cannot timestamp commands inside a pass.

Keep `draw_support` separate from each pass result in live statistics,
summaries, and trace metadata. Omit it when detail was not requested.
Older recordings without this field provide no evidence of draw support.

- `disabled` means device timestamps were turned off.
- `unsupported` means the adapter lacks a necessary timestamp capability.
- `invalid_period` means the clock cannot convert ticks to durations.
- `available` confirms negotiation only. Count a draw as measured only
  after receiving a valid pair for that draw.
- `mixed` identifies a summary combining different capability reports.

On capable devices, bracket each nonempty draw that passes validation,
including indexed draws. Preserve its one-based order within the pass
alongside the session, frame, submission, and pass identifiers. A missing
pair MUST leave the other draw identifiers and the pass measurement intact.
Keep CPU command timings separate. Never divide a pass duration among
draws or report a missing duration as zero.

Each submission can time 32 passes and up to 64 draws across those passes.
The [draw query pool](../../../crates/lambda-rs-platform/src/wgpu/timestamps/draw.rs)
uses separate query pairs so a busy pass cannot exhaust the pass budget.
A skipped or empty draw consumes no pair or position. If the first pass
encodes 65 eligible draws and the next encodes three, time the first 64.
Render all 68. Report one exhausted draw on the first pass and three on
the second. Count all four as gaps in GPU coverage. Both pass durations
remain eligible for measurement.

Resolve the used pairs into the same asynchronous readback as the passes.
The 64 submission slots require 128 KiB of additional resolve and readback
buffers on a device prepared for draw timing, plus device query storage.
Each retained draw consumes one record under the session's storage limits.
Invalid, lost and timed-out pairs MUST retain their positions. Exclude
them from measured counts and durations and report them as missing.

Use `ProfileSnapshot::gpu_draw` to look up a pass label and draw position
in a recent or cumulative window. Positions identify command order. A
different scene may submit a different object at the same position.
Inspect `FrameInspection::draws` for individual results. The offline
summary groups timings by label and position and reports
`exhausted_draws` separately on the pass. Older pass-only sessions
remain readable.

In trace metadata, `lambda.gpu_draws` accompanies `lambda.gpu_passes`
when draw records exist. A range export MUST select late results by the
original submission time and deduplicate overlapping windows by submission,
pass and draw within the session. Keep the device duration separate from
the host timestamp.

##### Diagnostic Replay on Apple Silicon

A developer who finds a slow pass may want to identify the draw that
contributes most to its cost. On devices limited to
[stage boundaries](https://developer.apple.com/documentation/metal/sampling-gpu-data-into-counter-sample-buffers),
a timestamp can cover work from several draws. Even a
[Metal 4 timestamp](https://developer.apple.com/documentation/metal/mtl4rendercommandencoder/writetimestamp%28granularity%3Aafter%3Acounterheap%3Aindex%3A%29)
can include later commands. Check the device capabilities individually.

Replay remains an investigation outside the live capture path. Any future
tool MUST require an explicit request and reproduce the original state,
resource contents, and dependencies on private targets. Verify the full
replay before varying it. Reject unsupported state or side effects.
Label isolated durations and signed omission deltas separately, retain
the original draw identity, and exclude these estimates from native
timings, baselines, and automatic triggers. A timing trace alone lacks
the resources needed for replay.

### Memory Profiling

The following four switches MUST work in any combination. A shared
observation hook MAY support multiple streams. Enabling one stream MUST NOT
silently enable reporting or stack collection for another.

| Stream                 | Measurement                | Wrapper required |
| ---------------------- | -------------------------- | ---------------- |
| Resource usage         | Process and resource bytes | No               |
| Allocation totals      | Counts, bytes, net change  | Yes              |
| Allocation attribution | Counts and bytes by scope  | Yes              |
| Allocation call stacks | Allocation sites and sizes | Yes              |

#### Resource Accounting

Sample process memory outside frame processing.
Label sample age, platform measures, and estimates. Track buffers and textures
from creation to final release. Count backing storage once across views and
bind groups. Include dimensions, format, mip levels, layers, and samples in
logical sizes. Account separately for resolve, color, and depth attachments.
On late activation, seed known live resources or mark coverage partial.
Avoid a per-frame resource scan. Process memory, tracked heap, and logical
GPU bytes can overlap and MUST remain separate.

#### Heap Tracking Setup

Resource monitoring works without an allocator wrapper. For heap totals,
enable `profiling-allocations` on `lambda-rs`. The following
standalone application wraps Rust's system allocator once and records
allocations while building a level buffer.

```rust
use std::alloc::System;

use lambda::profiling::{
  CaptureMode,
  ProfilerBuilder,
  ProfilerError,
  ProfilingAllocator,
};

#[global_allocator]
static ALLOCATOR: ProfilingAllocator<System> =
  ProfilingAllocator::new(System);

fn main() -> Result<(), ProfilerError> {
  let profiler = ProfilerBuilder::new()
    .with_mode(CaptureMode::Manual)
    .with_allocation_totals(true)
    .build()?;
  let recording = profiler.start()?;
  let level = vec![0_u8; 1_048_576];
  std::hint::black_box(&level);
  drop(level);
  recording.stop()?.wait()?;
  return Ok(());
}
```

Rust allows [one global allocator](https://doc.rust-lang.org/std/alloc/index.html#the-global_allocator-attribute).
If the application already declares one, wrap the existing allocator in
that declaration. Compiling a feature MUST NOT install or replace it.
The wrapper observes only requests routed through it. Inspect allocated
and freed bytes in `lambda-profile summary latest`. Releasing a large
buffer can leave a small net change despite high allocation volume.

By default, accounting starts with the recording. For live totals from
process startup, also enable `profiling-heap-baseline` and use
`ProfilingAllocator::new(System).with_startup_accounting()` in the static
initializer. Both calls MUST support constant initialization. Tracking
continues between sessions so a later capture can report the balance of
earlier allocations and frees. Earlier call sites remain unknown.

#### Heap Accounting

Count successful allocations, frees, and requested bytes. Group allocation
volume by subsystem or named scope when attribution is active.
Preserve the wrapped allocator's behavior for allocation, zeroing,
deallocation, and reallocation. Count a successful reallocation as the old
size released and the new size allocated once. Failure leaves the original
allocation intact. Attribute allocation volume to the originating scope
even with CPU timing disabled. A free on another thread gives no evidence
about which thread allocated the object. Keep unattributed requests visible.

For example, a session allocates 80 megabytes (MB) and frees 100 MB,
including allocations made before capture.

| Accounting mode                           | Net change | Ending heap |
| ----------------------------------------- | ---------- | ----------- |
| On demand                                 | −20 MB     | Unknown     |
| Startup accounting, 500 MB initially live | −20 MB     | 480 MB      |

#### Stack Selection and Allocator Safety

Use sampling to find frequent allocation sites. Filter by size to find a
large request or by scope to isolate a level loader. Full tracing attempts
every eligible allocation within the configured depth and capacity limits.
Apply filters before stack collection. Report the policy, eligible count,
samples, truncation, unsupported requests, failures, and drops. Sampling
MUST NOT change allocation totals.

The following constraints apply to instrumentation inside the allocator
hook. Always forward the original operation to the wrapped allocator.

- **Prevent recursion.** Formatting a log message, allocating a record, or
  resolving a symbol can call the allocator again. Use a preinitialized,
  allocation-free reentry guard. On reentry, bypass profiling and preserve
  the allocator result. Track any coverage gap without invoking the logger.
- **Avoid waits.** A lock can allocate or already be held by the calling
  thread. Use fixed counters and preallocated slots with a bounded,
  nonblocking write. If a slot is unavailable, count the drop separately
  and return immediately. Never wait for the reader.
- **Prevent unwinding.** A panic escaping the allocator violates Rust's
  [global allocator safety contract](https://doc.rust-lang.org/std/alloc/trait.GlobalAlloc.html#safety).
  Use fallible, nonpanicking operations. If tracking state is unavailable
  during startup or teardown, skip the observation and mark incomplete
  accounting when possible. Never turn a profiler error into an allocation
  failure.
- **Defer expensive work.** Stack walking can exceed an audio deadline.
  Skip real-time audio callbacks and use only a verified, bounded walker
  elsewhere. Store raw addresses in prepared slots. A worker resolves
  symbols and formats diagnostics later. If a safe walker is unavailable,
  disable that stream and report the reason.

### Live and Historical Views

The first release MUST publish bounded, immutable snapshots and expose a
session reader. The `ProfileSnapshot` and `SessionReader` use the
same definitions for time ranges, metric lookup, and coverage. Applications
can load a saved session or portable baseline through `lambda::profiling`
without depending directly on the shared crate.

- A snapshot includes session identity, sequence, interval, enabled streams,
  per-stream status, coverage, and recent and cumulative statistics. A slow
  reader MAY skip snapshots. It MUST NOT block recording or pin unlimited
  history. Identify provisional GPU measurements until finalized.
- Expose time buckets, counts, distributions, peaks, and retained frame
  identifiers for graphing. Merge distributions when compacting buckets and
  preserve the slowest frame and coverage. Never average percentiles.
- Compute frame-time percentiles by nearest rank. Keep exact values while
  the distribution fits its storage budget. After compaction, label
  estimates and bound their relative error to **0.2%** of the exact
  percentile over the observed intervals. Keep zero exact. A sampling gap
  still makes coverage incomplete, regardless of numerical precision.
- Preserve the exact peak duration and frame identifier, even when detail
  expires. When complete detail is available, the reader MUST support
  recomputing exact percentiles from the original intervals. Release
  benchmarks MUST use the independent timer's exact observations.
- Resolve a spike by session and frame to component scopes, passes, counters,
  markers, and available memory detail. If only the summary remains, return
  the peak with detail marked unavailable.
- Once Lambda provides native UI, render live statistics, historical graphs,
  comparisons, and frame inspection on the existing surface before
  presentation. The overlay MUST avoid a second presentation or waking an
  idle application solely to refresh a graph.

### Recording Formats

#### Session Metadata

1. **Measure elapsed time.** Use a monotonic origin so wall clock changes
   cannot reverse event order. Keep integer timestamps and record units
   explicitly to avoid rounding during aggregation and conversion.
2. **Identify the recording.** Version each persisted format so readers can
   reject layouts they cannot interpret. Give every session a unique
   identifier so a frame and its late GPU results cannot be confused with
   the same frame number in another run.
3. **Describe the workload.** Record build, scene or workload, hardware,
   resolution, and presentation mode. These fields help distinguish an
   engine regression from a change in rendering load or frame pacing.
4. **Describe coverage.** Store enabled streams, capture settings, sample
   rates, and gaps so a reader can distinguish an unobserved interval from
   zero activity and explain changes in measurement cost.
5. **Define each metric.** Save a stable key, definition, unit, and
   aggregation rule. This lets comparison tools match the same measurement
   even if registration order changes. Never match runs by session-local
   identifiers alone.

#### Lambda Session Files

Store local sessions under `.cache/lambda/profiles/<session>/` by default.
The repository [ignore rules](../../../.gitignore) already cover this root.
Applications overriding the root SHOULD exclude recordings from version
control. The following files serve distinct access patterns.

- **`summary.json`.** Versioned metadata, ranges, coverage, distributions, time
  buckets, peaks, and detail availability. Readable without loading event data.
  Frame distributions retain up to 128 time buckets and 65,536 distinct
  duration entries across buckets. Merge adjacent buckets by adding counts.
  If entries exceed the budget, group positive durations by power of two
  with 256 subdivisions per octave. Use integer nanoseconds for small
  values. The integer midpoint differs from a bin endpoint by at most
  1/512 of the lower endpoint, below the 0.2% limit. Merge compatible
  bins without rounding a previous estimate again.
- **Session index.** Completed captures and segments with relative locations,
  time and frame ranges, and completion state. A finalized continuous
  index MAY include `counter_tracks` in segment order. Each entry stores
  the producer, metric and latest sample time in nanoseconds. A producer
  without counters uses a null metric and the segment start to retain its
  thread name. The writer omits the lookup above 65,536 entries so the
  inventory still fits within 16 MiB. Readers MUST accept older indexes
  and scan earlier segments when the lookup is absent. Reject mismatched
  segment counts, invalid metric references and times outside the segment.
  For indexed exports, select preceding samples by time, breaking ties by
  file order. Check for missing files even when skipping their payloads.
  Verify the integrity of each segment used for the export.
- **Short capture.** Chrome Trace Event JSON with `traceEvents` and versioned
  Lambda metadata preserving frame links, stream status, and gaps.
- **Continuous segment.** Independently recoverable binary records with
  version, dictionary, lengths, time and frame bounds, count, and integrity
  check.
- **Portable baseline.** Explicitly exported summary with comparison settings
  and coverage. Omit raw events, local paths, stack addresses, and recording
  indexes. Version 1 includes named aggregates, measurement policies,
  coverage intervals, and streams with gaps. Reject path-like labels before
  publishing. Keep application labels suitable for sharing. Load the file
  through `PerformanceBaseline::open` in `lambda::profiling` and call
  `compare` on a live or reopened snapshot outside the frame loop.

#### Chrome Trace Event Export

The Lambda session is the source for history, comparison, and frame lookup.
For example, `summary.json` can identify a peak and its coverage even if
the detailed events have expired. A Chrome trace contains the individual
events needed to draw a timeline for a selected interval. A summary alone
cannot reconstruct those events.

Short captures already use [Chrome Trace Event JSON](https://perfetto.dev/docs/getting-started/other-formats#chrome-json-format).
Open them in Perfetto or Microsoft Edge DevTools. For continuous recordings,
`lambda-profile export` reads the relevant binary segments and writes one
trace file. Keep the session files for baselines, the full recording index,
and Lambda-specific fields that external viewers may ignore.

Write `traceEvents` entries with timestamps (`ts`) and durations (`dur`)
in microseconds. Encode scopes as complete events (`X`), markers as instant
events (`I`), counters as numeric values (`C`), and thread names as metadata
(`M`). Give parallel work distinct tracks. Preserve frame links, coverage,
and gaps in versioned Lambda metadata outside the numeric counter values.

A range export uses a half-open interval `[start, end)`. Include overlapping
scopes, clip them to the range, and mark clipped boundaries. Carry forward
the last known counter value with its original time when available. Preserve
gaps, event ordering per thread, and original frame links. Deduplicate
overlapping records across segment boundaries and include late GPU results
by their originating work.

`SessionReader::export_trace` accepts a range in session nanoseconds and
a writer. The output keeps the session clock origin. A clipped scope
records its original boundary in `original_start_ns` or `original_end_ns`.
A counter carried to the left edge retains `carried_from_ns` and its
original frame. A real sample on that boundary replaces the carried value.
Select device results by host submission time. For older traces without
that timestamp, use retained frame links. Preserve the original time range
and count of a partially overlapping gap, since the exact number of lost
events inside the window is unknown.

For rolling and automatic exports, intersect the requested interval with
the union of retained captures. Mark unsaved spans `expired` and missing
indexed files `lost`. Keep aggregate session coverage independent. Never
carry a counter across an interruption in its recorded history. Quiet
intervals between continuous segments can still have complete coverage.

Assign host events a session-wide ordinal before splitting or copying
history. Preserve that ordinal in linked parts so frame inspection and
export retain equal markers or counters from the same clock tick. Older
captures without ordinals use occurrence counts within each file. They
cannot always distinguish identical events split across linked parts.

Readers and writers MUST enforce the same serialized limits. A summary
and an index can each occupy 16 MiB. One short trace can occupy 128 MiB.
The builder rejects definitions that already exceed the summary budget.
The writer checks actual encoded sizes, including escaped labels, before
publishing each file. If runtime data exceeds the limit, completion
reports the file and limit. Reduce the capture or dictionary and retry.

Writers MUST publish completed files and index updates atomically where
supported. Readers MUST bound decoded lengths and validate versions, ranges,
and integrity before use. Recover completed segments after an interrupted
write. Identify corrupt or unsupported data by file and offset when known.

Continuous sessions publish a checkpoint after each power of two completed
segments and a final index on stop. This bounds total index rewriting while
preserving recent recovery points. A recovery scan MUST validate files beyond
the last checkpoint, skip partial files, and report missing record ranges.
Use the session, sequence number, and original record ordinal to reject
duplicates. Preserve terminal GPU results even when their submission
timestamps precede the current segment.

`ProfilerBuilder::with_segment_byte_limit` caps completed segment bytes.
Reserve space separately for metadata. Without a byte cap the index still
limits a session to 65,536 segments. Stop writing detail before exceeding
either bound. Keep aggregate measurements available in the final snapshot
and distinguish unsaved records from queue drops.

### Offline Analysis

The CLI operates on saved sessions. The running application owns capture
controls. For an application built with `profiling`, record a session
and inspect it from the same project directory.

```sh
LAMBDA_PROFILE=continuous ./my-game
lambda-profile summary latest
lambda-profile baseline latest --out profiles/baselines/game.json
lambda-profile compare latest profiles/baselines/game.json --strict
lambda-profile export latest --from 42s --to 49s --out spike.json
```

#### Choosing an Analysis Command

Use an explicit session directory to reproduce a result. `latest` searches
`LAMBDA_PROFILE_DIR` or the current project's `.cache/lambda/profiles/`.
The recorder publishes `summary.json` last. Select the newest summary by
modification time, breaking ties by the greatest directory path in lexical
order. Ignore checkpoints without a summary. Report an invalid selected
session so a damaged recording cannot silently change the result. Copying
or editing a summary can change this order.

`lambda-profile summary latest --json` writes one JSON report to standard
output. Both text and JSON modes print the session identifier and directory
to standard error. Rank scopes by decreasing self time, then inclusive
time. Place incomplete self times last. Preserve peak frame identifiers,
percentile precision, stream coverage, and loss counts without opening
event files.

- **Find a slow frame with `summary`.** After a playtest, check frame pacing,
  peak identifiers, hot scopes by inclusive and self time, pass durations,
  memory, application counters, and coverage. A summary can still locate
  spikes when the detailed trace has expired.
- **Save a reference with `baseline`.** After a stable run of a repeatable
  scene, export a portable summary before changing the engine. Teams MAY
  commit it under `profiles/baselines/` while keeping raw sessions local.
- **Check a change with `compare`.** Replay the scene after a renderer
  change. Match definitions, units, workloads, and equivalent time windows.
  Flag differences in build, hardware, resolution, or streams. Show absolute
  changes and percentages for nonzero baselines. Use `--strict` in automated
  checks to reject missing, incompatible, or incomplete required data.
  A slowdown alone does not fail this data validation.
- **Inspect a timeline with `export`.** To investigate a hitch 47 seconds
  into a long recording, extract seconds 42 through 49. Read only the
  selected detail and the context needed to reconstruct boundary events.
  Supply both bounds as whole numbers with a unit of `s`, `ms`, `us`, or
  `ns` from session start. Include `--from` and exclude `--to`. For example,
  `--from 47000ms --to 47080ms` isolates the slow frame. Write to a new
  file with `--out` and open it in a Chrome Trace viewer. If the interval
  is empty, exceeds the session, or has no retained detail, the command
  reports the problem and leaves the destination unpublished.

When a reference selects GPU detail, preserve the sum of measured draw
times and the draw count per pass label. Draw position alone cannot
identify the same object across builds. An unsupported or mixed device
capability, an empty or incomplete draw set, or an exhausted query budget
MUST fail strict validation. Keep comparable pass results available.
Recreate older detailed baselines that omit these aggregates. Pass-only
baselines still require only pass data.

For a full-session comparison, require a named workload. Match equal counts
of complete frame intervals so a slowdown can change elapsed time. When both
runs lack complete frames, require equal elapsed durations. A window or
workload mismatch prevents a meaningful delta. Match each reference value
by stable key, statistic, stream, unit, and aggregation. Require continuous
coverage of each reference stream under a matching measurement policy.
If one stream has a gap, report the gap and compare unaffected streams.

A build or capture mode change produces a warning. Differences in hardware,
platform, resolution, presentation, selected streams, detail, or sampling
settings fail strict validation. Normal mode reports these differences with
the available results. `compare --json` includes the observed value minus the
reference, with a null percentage when the reference is zero. Output files
must have a new destination to protect existing baselines and recordings.

Return 0 on success, 1 on input, validation, or execution failure, and 2
for invalid command syntax. Send diagnostics to standard error.

#### Investigating an 80 ms Frame

Open the synthetic [control](../../fixtures/profiler/control.json)
and [hitch](../../fixtures/profiler/hitch.json) traces directly in
Perfetto or Microsoft Edge DevTools. They use fixed session identifiers
and omit real application and machine data. These files are viewer
exports. Use the generated sessions below for CLI comparisons.

The [frame hitch example](../../../crates/lambda-rs-profiler/examples/frame_hitch.rs)
writes two frames through the continuous recorder using synthetic timestamps.
It runs without a display or a 49-second wait. Build the tools from the
workspace root, then run them in a fresh directory so `latest` selects only
the example sessions.

```sh
cargo build -p lambda-profile-tool
cargo build -p lambda-rs-profiler --features segments --example frame_hitch
tools="$PWD/target/debug"
mkdir -p .cache/lambda
(
  cd "$(mktemp -d .cache/lambda/hitch.XXXXXX)" || exit 1
  unset LAMBDA_PROFILE_DIR
  "$tools/examples/frame_hitch" --reference
  "$tools/lambda-profile" baseline latest --out reference.json
  "$tools/examples/frame_hitch"
  "$tools/lambda-profile" summary latest
  "$tools/lambda-profile" compare latest reference.json --strict
  "$tools/lambda-profile" export latest --from 42s --to 49s --out spike.json
  pwd
)
```

Open `spike.json` from the printed directory in Perfetto. The summary
identifies frame 2 as the peak. The trace shows how much of the delay
came from repeated simulation steps.

| Measurement                 | Earlier frame | Frame at 47 seconds |
| --------------------------- | ------------- | ------------------- |
| Update interval             | 16 ms         | 80 ms               |
| Component update, inclusive | 12 ms         | 39 ms               |
| Physics inside that update  | 9 ms          | 36 ms               |
| Component self time         | 3 ms          | 3 ms                |
| `game.steps`                | 1             | 4                   |
| `game.stream_assets`        | 4 ms          | 41 ms               |

The interval increased by 64 ms. Physics accounts for 27 ms of that change.
The component's self time is unchanged. Investigate the rest before
optimizing the physics solver.

1. Locate `game.catch_up` in the trace and inspect the preceding frames.
   Check whether earlier work left the simulation behind schedule. The
   four steps averaged 9 ms, so inspect individual spans for an outlier
   as well as the step count.
2. In the example, `game.stream_assets` grew from 4 ms to 41 ms outside
   the update. That accounts for the remaining 37 ms. In a real game, check
   other components, acquisition, submission, presentation, and waits on
   the frame timeline. Check GPU and memory activity for overlap. Do not
   add concurrent GPU durations to the CPU interval.
3. If the trace lacks the relevant events, repeat the scene with targeted
   detail or a longer history. An uncovered interval cannot establish a
   cause. Once a change is made, compare the same scene and settings to
   confirm that frame pacing improved without increasing missed deadlines.

### Validation and Errors

#### Diagnostics and Recovery

Errors MUST identify the affected setting, stream, or artifact and suggest a
recovery action. The application receives configuration and control errors
through `ProfilerError`. Asynchronous failures appear on completion handles
and in coverage reports. The CLI prints a diagnostic and preserves usable
results. Profiler failures MUST NOT panic or stall the application.

- **Invalid settings.** Reject unknown modes, invalid thresholds, sample
  rates, limits, or ranges before starting the affected operation. Show the
  supplied value and valid choices. For example, report that a range ends
  before it starts and suggest correcting `--from` and `--to`. A failed
  request MUST leave an existing recording intact.
- **Unavailable build feature.** Reject an explicit request for missing
  support, name the required Cargo feature, and suggest rebuilding or
  omitting that stream. Compiled-out application probes remain inert.
- **Busy recorder.** A second start returns `ProfilerError::Busy`. Keep the
  first session running. Tell the caller to reuse its handle or stop that
  recording before starting another.
- **Missing device capability, allocator, or stack walker.** Keep supported
  streams active. Show the affected stream as unavailable with a reason,
  never as zero. Suggest using a capable device, installing the wrapper
  before launch, or selecting a supported stack capture target.
- **Unregistered thread or metric.** Skip the event without blocking and
  count it. Report the missing registration, full registry, or conflicting
  definition separately. Register the producer before recording, reuse
  stable labels, increase the limit, or correct the unit as appropriate.
- **Full buffer or query pool.** Count losses outside the exhausted queue
  and resume when space returns. Report the affected interval, stream,
  and count so the developer can reduce detail or increase capacity and
  repeat the capture.
- **Late GPU result.** Mark a pending result until the finalization
  deadline. After timeout, report the missing query against its original
  work. Retry with fewer queries if the backlog persists. A later session
  MUST NOT inherit the result.
- **Storage limit or failed write.** Stop writing detail and retain completed
  segments and an in-memory summary when possible. Report the path, cause,
  and last saved range through the handle even if the disk cannot accept
  another write. Free space or select a writable directory for a new run.
- **Unreadable or unsupported recording.** Identify the path, offset or
  version, and last intact range. Recover only verified segments and mark
  gaps. Suggest a compatible reader or an intact copy. When a requested
  frame has no trace, show its summary if present and explain that another
  capture is needed for detail.
- **Incompatible comparison.** List the mismatched definitions, settings,
  or missing ranges. Show comparable values in normal mode. A strict
  comparison MUST exit with code 1 if required data is absent, incomplete,
  or incompatible. Repeat with matching settings or choose a suitable
  baseline.

#### Expired History and Lost Events

A five-second rolling buffer ending at 47 seconds normally covers
`[42 s, 47 s)`. Removing an event at 41 seconds keeps memory bounded and
fulfills the retention policy. Report the available bounds. That expiry
alone MUST NOT increment the lost-event count or invalidate a comparison
within the retained range.

Once a trigger accepts `[42 s, 49 s)`, that interval is part of a requested
capture. If the writer loses an event at 45 seconds, the trace can understate
a scope or hide the cause of a stall. Mark a gap, preserve remaining evidence,
and reject strict comparisons that require the lost measurement. If the
session began at 44 seconds, report the shorter history separately. It is
unavailable coverage, even when no event was dropped.

Keep disabled, unsupported, pending, intentionally sampled, expired, and
unexpectedly lost data distinct in snapshots, summaries, and exports.

### Cargo Features

In `lambda-rs`, selecting any profiling feature MUST automatically include
`profiling-core`. A direct or transitive dependency is sufficient. Callers
select only the measurement they need. For example, these
[Cargo feature dependencies](https://doc.rust-lang.org/cargo/reference/features.html)
let `profiling-render-detail` enable both rendering levels and the recorder.

```toml
[features]
profiling-core = ["dep:lambda-rs-profiler", "lambda-rs-profiler/record"]
profiling-render = ["profiling-core"]
profiling-render-detail = ["profiling-render"]
profiling-render-errors = ["profiling-render", "lambda-rs-platform/profile-render-errors"]
```

Each detail feature enables its corresponding standard feature.

| Standard feature    | Additional detail          |
| ------------------- | -------------------------- |
| `profiling-runtime` | `profiling-runtime-detail` |
| `profiling-render`  | `profiling-render-detail`  |
| `profiling-gpu`     | `profiling-gpu-detail`     |
| `profiling-physics` | `profiling-physics-detail` |
| `profiling-audio`   | `profiling-audio-detail`   |

- `profiling` composes `profiling-core`, the five standard features above,
  `profiling-resources`, and `profiling-continuous`. Continuous writing still
  requires an explicit runtime request.
- `profiling-all` composes `profiling`, the five detail features, and
  `profiling-render-errors`, `profiling-allocator`, `profiling-allocations`,
  `profiling-allocation-scopes`,
  `profiling-allocation-stacks`, and `profiling-heap-baseline`. Each of the
  latter four independently requires `profiling-allocator`.
- Reuse existing `with-wgpu` and `lambda-rs-platform/wgpu` support for GPU
  probes. Observe physics only with `physics-2d` and audio only on paths
  enabled by `audio-output-device`, `audio-playback`, `audio-sound-buffer-wav`,
  or `audio-sound-buffer-vorbis`. The existing `audio` bundle selects all
  audio paths. Profiler features MUST NOT enable optional audio or physics
  dependencies.

See the [public feature costs](../../features.md#profiling),
[platform probe costs](../../features.md#profiling-probes), and
[recorder costs](../../features.md#lambda-rs-profiler).

In the mapping below, `record` and `segments` belong to the optional
`lambda-rs-profiler` dependency. Its `record-all` umbrella composes both
features, and `segments` requires `record`. The shared crate has no default
features. Its reader, comparison logic, and exporter MUST work without
recording support.

The five `profile-` features belong to `lambda-rs-platform`. Its
`profile-probes` umbrella composes all five. The draw probe requires
`profile-gpu-timestamps`.

| Public feature                | Internal mapping              |
| ----------------------------- | ----------------------------- |
| `profiling-core`              | `record`                      |
| `profiling-continuous`        | `segments`                    |
| `profiling-render-errors`     | `profile-render-errors`       |
| `profiling-gpu`               | `profile-gpu-timestamps`      |
| `profiling-gpu-detail`        | `profile-gpu-draw-timestamps` |
| `profiling-resources`         | `profile-process-memory`      |
| `profiling-allocation-stacks` | `profile-stack-capture`       |

### Environment Variables

The existing [launch settings](#launch-settings-and-ownership) control
profiling in builds with `profiling-core`. Components choose their own
participation and tick limits independently of these settings. The
scheduler reads no environment variables.

| Owner       | Variable                | Status   | Accepted values                                                                 | Default                  | Purpose                                    |
| ----------- | ----------------------- | -------- | ------------------------------------------------------------------------------- | ------------------------ | ------------------------------------------ |
| `lambda-rs` | `LAMBDA_PROFILE`        | Existing | `off`, `manual`, `rolling`, `automatic`, `continuous`                           | `off`                    | Select a capture mode.                     |
| `lambda-rs` | `LAMBDA_PROFILE_DIR`    | Existing | Nonempty directory path                                                         | `.cache/lambda/profiles` | Choose the output root.                    |
| `lambda-rs` | `LAMBDA_PROFILE_DETAIL` | Existing | Comma-separated `runtime`, `render`, `gpu`, `physics`, `audio`, `render-errors` | Standard probes          | Select extra detail for implicit launches. |

Implicit launches read settings once at startup. An inactive launch
ignores directory and detail settings. Reject unknown modes, invalid
directory values and unsupported detail selections on active launches.
Explicit handles take precedence. See the launch settings above for
standalone ownership and builder overrides.

## Constraints and Rules

- **Keep the default build free of profiling work.** All profiler features
  MUST default to off in debug and release. Gate behavior on granular
  features. Umbrellas MUST only compose those features. This keeps recorder
  dependencies, clocks, buffers, threads, and file activity out of ordinary
  builds and lets developers isolate the cost of one probe.
- **Keep activation explicit.** A prepared, inactive profiler MUST emit no
  events. Only explicitly selected startup accounting keeps counting
  between sessions. This lets developers turn capture off without rebuilding
  and makes the cost of retaining a live heap total visible.
- **Bound storage and work.** Preallocate per-thread buffers. Limit threads,
  metrics, history, pending captures, queues, and query pools. Otherwise a
  burst of events could exhaust memory during the very hitch under study.
  Report limits, occupancy, and drops so developers can detect saturation
  and size the next run.

  `ProfileSnapshot::buffers()`, `summary.json` and `lambda-profile summary`
  expose producer queue peaks, capacity and reserved storage. The consumer
  samples a nonempty ring when it begins to drain it. Short bursts between
  observations can exceed the sampled peak. Use explicit loss reports to
  detect rejected events. Slot reuse retains its peak.

  Detail statistics cover the active manual store, rolling history or
  current continuous batch. Report its highest occupancy and reserved
  bytes separately from the producer rings. The byte counts exclude
  labels, pending writer jobs, frozen copies, thread stacks and device
  storage. They overlap process memory. Older sessions return `None` for
  buffer statistics. A full rolling history can evict old events without
  losing any promised detail.
- **Protect timing and audio deadlines.** Ordinary recording MUST avoid heap
  allocation, formatting, file access, and blocking synchronization. The
  application, render, and audio threads MUST NOT wait on readers, storage,
  the consumer, or device completion. The audio callback MUST also avoid
  profiler locks and stack walks. A profiler-induced pause could appear as
  a game hitch or interrupt playback.
- **Separate observation from analysis.** Move aggregation, serialization,
  disk access, and symbol resolution to background workers. Exclude their
  internal activity from recursive instrumentation and report profiler
  memory separately. This prevents the recorder from generating an
  expanding stream of its own events and obscuring application costs.

## Performance Considerations

Standard recording targets at most **1% additional median frame time**
and **3% additional 99th percentile (p99) frame time** relative to the
same workload built without profiling. The median describes typical cost.
The p99 measurement helps identify intermittent delays.

For the first release, both timing targets are **advisory**. The benchmark
MUST report each overrun by workload and mode. A timing overrun or an
inconclusive timing comparison alone does not block a commit or release.
A valid comparison still requires matching workloads, complete samples,
all required probes, and **zero unexpected event loss**. Missing data can
make a slow recorder appear fast, so validation MUST reject incomplete
runs. The offline CLI's `--strict` behavior remains unchanged.

1. **Control the workload.** Pin the revision, compiler, scene inputs,
   resolution, presentation mode, enabled streams, sample rates, and
   limits. Use physical hardware, release builds, the same warmup, and a
   timer independent of the profiler. This prevents startup, scene changes,
   and differences in the measuring code from biasing the comparison.
2. **Separate idle and active costs.** Alternate matched runs with profiling
   compiled out, compiled in but inactive, and actively recording. Alternating
   reduces the influence of changing machine load. The inactive run isolates
   residual checks. Include standard subsystem probes, supported GPU pass
   timings, and resource monitoring in the active run so the result reflects
   what a developer actually enables.
3. **Exercise periodic work.** Start with five paired comparisons of 10,000
   measured frames per rendering or simulation workload. This gives about
   100 frames in the slowest 1% per run. Extend runs to cover buffer wrap
   and flushes. Test rolling and armed automatic capture during normal play.
   Record actual presentation mode, active work, and frame intervals. Use
   uncapped runs where possible because waiting for display refresh can
   conceal extra CPU work.
4. **Evaluate each workload separately.** At each percentile compute
   `100 × (recording / compiled_out − 1)` for matched runs. Report the
   changes and their spread. If variation obscures the result, compare the
   compiled-out binary with itself and repeat with more frames. Retain the
   original measurements. Report unresolved variation as inconclusive.
   Never subtract control variation or average away a slower workload.
5. **Look beyond p99.** A stall every thousand frames can escape p99.
   Report worst frames and missed deadlines. Track peak process and
   profiler memory, buffer occupancy, lost samples, and disk throughput
   to distinguish a slow probe from a backlog. Retest each addition with
   the same streams before accepting a performance fix.
6. **Measure optional costs separately.** Measure the installed idle
   wrapper, startup accounting, each detail stream, heap tracking, stack
   selection, frequent saves, and continuous disk writing individually.
   These costs depend on allocation rate, event density, and storage
   speed. Separate results help developers choose the least expensive
   measurement that answers their question. Measure the overlay separately
   when available.

### Measurement Variability

Run the [benchmark driver](../../../scripts/testing/profiler_overhead.py) with
`--control-only` to compare the same compiled-out binary against itself.
If the spread overlaps a timing target, repeat the control and the
profiled workload with `--frames 100000`. Keep each run in a separate
output directory so reviewers can compare the raw samples.

Revisit enforcement once repeated identical-binary controls reliably
distinguish changes at both targets on the hardware used for release
testing.

## Requirements Checklist

Record [release evidence](#release-evidence) for the checks below.
Physical draw verification and both [overlay tasks](#deferred-overlay)
remain deferred.

- Functionality
  - [x] Resolve [runtime launch ownership](../../../crates/lambda-rs/src/profiling/native/tests.rs)
    while preserving explicit control and disabled behavior.
  - [x] Finalize [windowless audio and physics](../../../crates/lambda-rs/tests/profiling/standalone.rs)
    on normal exit without application setup.
  - [x] Verify [ordinary demo workloads](../../../scripts/testing/verify_native_profiling.py)
    across inactive, manual and automatic launches.
  - [x] Correlate [runtime callbacks](../../../crates/lambda-rs/src/profiling/active/runtime.rs),
    [render commands](../../../crates/lambda-rs/src/profiling/active/render.rs),
    and [GPU passes](../../../crates/lambda-rs-profiler/tests/gpu.rs) by
    session and frame. Preserve [physics event delivery](../../../crates/lambda-rs/tests/profiling/physics.rs)
    and [decoded audio](../../../crates/lambda-rs/tests/profiling/audio.rs)
    during standard and detailed measurement.
  - [x] Verify [in-pass queries and pixels](../../../crates/lambda-rs-platform/src/wgpu/gpu/headless.rs)
    on the Linux and Windows software renderers.
  - [x] Match [encoded draws](../../../crates/lambda-rs/src/render/encoder/draw_tests.rs)
    to their durations in live and saved data. Keep the same draw order in
    [overlapping captures and range exports](../../../crates/lambda-rs-profiler/tests/export.rs).
  - [ ] Measure native per-draw durations on compatible physical hardware.
    The [negotiation tests](../../../crates/lambda-rs-platform/src/wgpu/gpu/timestamp_tests.rs)
    cover the capability report. Step 18d requires physical hardware.
  - [x] Select all 16 combinations of the [four memory streams](../../../crates/lambda-rs/tests/profiling/memory.rs).
    Verify [startup balances](../../../crates/lambda-rs/tests/profiling/startup.rs)
    before, during, and between recordings.
  - [x] Preserve actual coverage for [manual](../../../crates/lambda-rs-profiler/tests/manual.rs),
    [rolling](../../../crates/lambda-rs-profiler/tests/rolling.rs),
    [automatic](../../../crates/lambda-rs-profiler/tests/automatic.rs),
    and [continuous](../../../crates/lambda-rs-profiler/tests/segments.rs)
    recordings.
  - [x] Support [recovery](../../../crates/lambda-rs-profiler/tests/recovery.rs),
    [range export](../../../crates/lambda-rs-profiler/tests/export.rs), and
    [portable comparisons](../../../tools/lambda_profile/tests/comparison.rs).
  - [x] Match final live and saved measurements after [history expiry](../../../crates/lambda-rs-profiler/tests/history_scopes.rs)
    and [segment rotation](../../../crates/lambda-rs-profiler/tests/continuous_scopes.rs).
    Preserve the [peak frame when detail expires](../../../crates/lambda-rs-profiler/tests/history.rs).
- API Surface
  - [x] Check core selection and optional dependencies with the
    [feature matrix](../../../scripts/testing/profiler_matrix.py). Build and run
    a [packaged consumer](../../../scripts/testing/test_profiler_packages.py)
    with recording enabled and compiled out.
  - [x] Expose [Rust controls and application probes](../../../crates/lambda-rs/src/profiling/mod.rs)
    without leaking platform types. Verify [launch modes and completion](../../../crates/lambda-rs/tests/profiling/launch.rs).
  - [x] Provide [summaries and trace export](../../../tools/lambda_profile/tests/summary.rs)
    and [strict comparisons](../../../tools/lambda_profile/tests/comparison.rs)
    through the [reader-only CLI](../../../tools/lambda_profile/Cargo.toml).
- Validation and Errors
  - [x] Check [worker registration and size limits](../../../crates/lambda-rs/tests/profiling/mod.rs),
    [linked capture identities](../../../crates/lambda-rs-profiler/tests/automatic.rs),
    [expired history](../../../crates/lambda-rs-profiler/tests/export.rs),
    and [required GPU detail](../../../crates/lambda-rs-profiler/src/baseline.rs).
  - [x] Verify [presentation links](../../../crates/lambda-rs/src/profiling/active.rs).
    Check [buffer occupancy](../../../crates/lambda-rs-profiler/tests/rolling.rs)
    against the [configured limits](../../../scripts/testing/test_profiler_overhead.py).
  - [x] Report [invalid settings and unavailable streams](../../../crates/lambda-rs/tests/profiling/launch.rs)
    while permitting supported measurements.
  - [x] Isolate [late results](../../../crates/lambda-rs-profiler/tests/gpu.rs)
    across sessions. Report [recorder saturation](../../../crates/lambda-rs-profiler/tests/recording.rs)
    and [storage failures](../../../crates/lambda-rs-profiler/tests/manual.rs).
  - [x] Reject [incomplete required measurements](../../../tools/lambda_profile/tests/comparison.rs)
    and distinguish [expired history from loss](../../../crates/lambda-rs-profiler/tests/rolling.rs).
- Performance
  - [x] Verify [bounded producer buffers](../../../crates/lambda-rs-profiler/tests/recording.rs),
    [stalled readers](../../../crates/lambda-rs-profiler/src/recording/snapshot.rs),
    and [blocked storage](../../../crates/lambda-rs-profiler/src/recording/manual.rs).
  - [x] Report [paired overhead and variability](../../../scripts/testing/profiler_overhead.py).
    Reject [lost events and missing self times](../../../scripts/testing/test_profiler_overhead.py)
    independently of advisory timing targets.
  - [x] Isolate [inactive and detailed probes](../../../crates/lambda-rs/benches/profiler_overhead/main.rs),
    [heap tracking](../../../crates/lambda-rs/tests/profiling/memory.rs) and
    [storage writes](../../../crates/lambda-rs/tests/profiling/launch.rs)
    to measure their costs separately.
- Documentation and Examples
  - [x] Link the [feature guide](../../features.md#profiling), public
    [Rustdoc](../../../crates/lambda-rs/src/profiling/mod.rs), and
    [migration notes](#compatibility-and-migration).
  - [x] Run the [instrumented game](../../../crates/lambda-rs/examples/profile_hitch.rs)
    and [application-installed allocator](../../../crates/lambda-rs/examples/profile_level.rs).
  - [x] Reproduce the [synthetic comparison](../../../crates/lambda-rs-profiler/examples/frame_hitch.rs)
    and inspect the [viewer fixtures](#investigating-an-80-ms-frame).

## Implementation Milestones

Milestones 1 through 8 cover the first release.

1. **CPU trace.** Build the shared crate, bounded producers, consumer, and
   independent timer. Save and reopen a component trace with a child scope,
   counter, and marker. Compile the same demo with profiling removed.
2. **Platform feasibility** (after 1). Prove asynchronous GPU readback and
   safe stack capture in an isolated process. Record unsupported targets.
   Revisit the design if no target can safely collect stacks.
3. **Controls** (after 1). Add session ownership, launch configuration,
   snapshots, capture modes, and triggers. Reproduce an 80 ms hitch.
4. **Engine coverage** (after 2 and 3). Add subsystem and resource probes
   and verify independent detail selection alongside application events.
5. **Heap diagnostics** (after 2 and 3). Verify independent accounting,
   attribution, stack selection, and allocator behavior.
6. **Persistence** (after 3 through 5). Complete summaries, indexes,
   segments, and recovery. Verify a range export against a direct capture.
7. **Offline tools** (after 6). Package the CLI, compare a local run against
   a portable baseline, and test strict validation and export.
8. **Release verification** (after 1 through 7). Check packaging, effective
   feature graphs, and reader parity. Publish platform and benchmark
   results, import checks, examples, and Rustdoc.

### Deferred Overlay

**Milestone 9** depends on milestone 8 and native UI support. Compare a live
session with a baseline, select a graph spike, inspect a captured frame, and
identify a summary-only peak. Check presentation behavior with the overlay
hidden. Include cost measurements and screenshots or clips.

## Verification and Testing

### Release Evidence

Record the tested revision, build configuration, platform and device
alongside each verification result. Distinguish software adapters from
physical GPUs and report support for pass timestamps, draw timestamps
and allocation stacks independently.

- **Game and history.** Run the [hitch example](../../../crates/lambda-rs/examples/profile_hitch.rs)
  in automatic and continuous modes. Check the capture bounds, compare
  scope self times and confirm that the summary identifies the peak
  after the trace expires.
- **Views and export.** Compare the finalized snapshot with the saved
  session. Export the interval around the hitch and verify the nested
  scopes, marker and counter using the [manual checks](#manual-checks).
- **Packaging.** Run the [offline test](../../../scripts/testing/test_profiler_packages.py)
  to build an external consumer from versioned packages, check both
  archive layouts and read a fixture with the extracted CLI. The
  [release staging script](../../../scripts/stage_release.py) requires
  the CLI and excludes benchmark targets.

### CPU Runner Checks

Standard hosted runners MUST run windowless simulation and physics with
the same compiled-out, inactive, rolling and automatic modes. Pair runs
on one host. Use five sets of 10,000 measured steps. Keep the sampled
768 MiB process limit, deadlines and sequential execution. Reject missing
measurements, unexpected loss and changed inputs. Archive the revision,
workload, environment and results. Hosted timing changes are advisory.

Both benchmark binaries MUST enable all supported non-profiling engine
features for the host. The measured binary MUST also enable `profiling-all`.
Record the Cargo feature selections alongside the comparison results. Keep
the standard runtime stream selection for these workload comparisons.

Use a private texture so the timestamp check needs no desktop or visible
surface. On Linux and Windows require the expected software adapter,
correct pixels and positive timestamp differences around real draws.
On macOS verify the reported capability and render even when timestamps
are unavailable. Missing devices and empty test selections MUST fail the
job. A successful software run verifies recording behavior. It provides
no evidence about physical GPU accuracy, display pacing or driver costs.

Run the same [headless checks](../../../scripts/testing/profiler_cpu.py) locally
with the following command.

```sh
python3 -B scripts/testing/profiler_cpu.py --output .cache/lambda/runner-check
```

Compare the rendered pixels with and without the profiler. Then record
two named passes with direct, indexed, skipped and empty draws. A capable
device MUST produce six positive durations, agree across live snapshots
and reopened frames, report exactly four gaps in the 68-draw case, and
return to six durations without gaps in a fresh session. With detail
off or unsupported, preserve available pass measurements and emit no
draw records. Inspect `device.json` and each workload's `report.json`
alongside the tested revision.

The [step 18b run](https://github.com/lambda-sh/lambda/actions/runs/50891252570)
verified the adapters and pixel readback. The
[step 18c checks](https://github.com/lambda-sh/lambda/actions/runs/50895823702)
exercise the Lambda encoder and session reader on the same three platforms.
Linux uses llvmpipe with Vulkan and Windows uses the Microsoft Basic Render
Driver with DirectX 12. The hosted Mac uses a virtual Metal adapter.
Physical verification remains open in step 18d.

### Unit and Integration Tests

Place unit tests beside their modules and add feature-specific scenarios
through [the integration entry point](../../../crates/lambda-rs/tests/integration.rs).
Run global allocator and environment cases in separate processes.

- **Native launches.** Exercise unset, off, invalid and active settings,
  explicit control, runtime failure and standalone process exit. Inspect
  saved sessions from unmodified applications. Confirm one owner, no
  synthetic work, expected standard or detailed measurements and no
  unexpected gaps. Verify disabled builds leave the output root untouched.

- **Downstream crate with no profiler flags.** Disabled macros skip side
  effects. No recorder dependency appears in the default engine graph.
- **Repeated counter samples.** Verify last, sum, maximum, and sample
  count on the same inputs. Reopen the trace and check that all samples
  remain available with their original timestamps.
- **Single-feature builds.** Enable each public profiling feature alone.
  Verify that Cargo includes `profiling-core` and only the requested
  feature's prerequisites. Check that `profiling-render-detail` enables
  standard render timing without enabling audio, physics, or heap probes.
- **Early return, concurrent producers, full queue, stalled reader.** Correct
  nesting, bounded storage, visible gaps, and no waiting or allocation in
  ordinary recording.
- **Controlled clock, wait policy, suspend, resume, overlapping triggers, and
  early stop.** One merged capture with actual bounds and trigger reasons.
  Deliberate idle time never triggers a hitch.
- **Two components, empty commands, and surface retry.** Separate update,
  submission, and presentation counts. No duplicate successful draw.
- **Rejected draw, failed list, and backend error.** Keep attempted and
  encoded counts, exclude failed submissions, and distinguish unavailable
  checks from a clean diagnostic result. Compare standard and diagnostic
  captures of the same valid scene with validation enabled and disabled.
- **Pass-only and draw-capable devices.** Verify the capability report
  against the selected device. Compare pass-only captures with detail
  enabled and disabled. On capable hardware verify distinct timestamp
  pairs for several draws in one pass. Replay estimates and simulated
  capabilities cannot satisfy this hardware check.
- **Delayed results, missing capabilities, pool exhaustion, and stop followed
  by restart.** Measurements remain with the original session or show an
  explicit gap.
- **Resize and release through shared views.** The [4 by 4 multisampled
  target](../../../crates/lambda-rs/src/render/targets/offscreen.rs) accounts
  for 576 logical bytes across resolve, color, and depth textures. Each backing
  allocation retires once.
- **All 16 memory combinations.** Independent streams, correct net and startup
  totals, attribution with timing off, and no stack walk when disabled.
- **Cold startup, teardown, zeroed requests, failed reallocation, cross-thread
  frees, missing symbols.** Unchanged allocator semantics, no recursive
  recording, and known sites identified on supported targets.
- **Audio and physics with profiling toggled.** Identical output samples and
  collision delivery. No callback locks, allocations, or stack walks.
- **Seven-second export across two segments.** Match a direct capture including
  overlapping scopes, counter carry, late GPU results, and boundary events.
- **Narrow export with a counter lookup.** Compare a late range with the
  same session using a legacy index. Skip unrelated segment payloads,
  preserve out-of-order samples, and suppress carry across missing files.
- **Disk full, truncated segment, corrupt lengths, unknown version.** Recover
  intact records, locate the failure, and preserve visible gaps without
  blocking producers.
- **Zero baseline, incompatible workload, or missing required measurements.**
  Explain coverage, avoid division by zero, and return the specified strict
  validation result.
- **Live versus reopened interval.** Identical finalized metrics, frame links,
  gaps, and detail availability even with a stalled reader.

### Build Matrix

Run these checks from the workspace root. The compile workflow builds and
tests the default engine and the engine with all platform-supported features
on Linux, macOS, and Windows. The shared
[feature selector](../../../scripts/testing/ci_features.py) verifies the resolved
Cargo graphs and excludes packages that activate optional engine features
from the default workspace build. The profiling workflow checks individual
feature graphs without repeating the workspace compilation and tests.

Use Bash to run the two workspace configurations on the current host.

```sh
for configuration in default full; do
  workspace=$(python3 -B scripts/testing/ci_features.py --scope workspace \
    --configuration "$configuration" --verify)
  python3 -B scripts/testing/ci_features.py --scope engine \
    --configuration "$configuration" --verify > /dev/null
  read -r -a workspace_arguments <<< "$workspace"
  cargo build --locked --workspace --bins --examples "${workspace_arguments[@]}"
  cargo test --locked --workspace "${workspace_arguments[@]}"
  cargo clippy --locked --workspace --all-targets \
    "${workspace_arguments[@]}" -- -D warnings
done
python3 -B scripts/testing/profiler_matrix.py --graph-only
```

The standalone matrix script builds individual features, bundles, and
optional subsystem combinations separately when investigating feature
coupling. Keep the following targeted verification commands available.
The package test uses Python 3.12 or newer and an existing Cargo cache.
It works offline.

```sh
cargo +nightly fmt --all
cargo build -p lambda-rs --release
cargo tree -p lambda-rs -e features
cargo test -p lambda-rs-profiler --features record-all
cargo test -p lambda-rs --features profiling
cargo test -p lambda-rs --release --features profiling
cargo test -p lambda-rs --features profiling-all,physics-2d,audio
cargo clippy -p lambda-rs --all-targets \
  --features profiling-all,physics-2d,audio -- -D warnings
cargo test -p lambda-profile-tool
cargo tree -p lambda-profile-tool -e features
cargo test -p lambda-rs --doc --features profiling-all,physics-2d,audio
cargo doc -p lambda-rs --no-deps --features profiling-all,physics-2d,audio
cargo test -p lambda-rs --features profiling --example profile_hitch
cargo test -p lambda-rs-profiler --features segments --example frame_hitch
python3 -B scripts/testing/profiler_matrix.py
python3 -B scripts/testing/test_profiler_packages.py
```

### Manual Checks

Follow the [native demo checks](../../../demos/README.md#native-profiling)
on a visible desktop with audio output and pass timestamps. For a
deliberate 80 ms stall, use the
[hitch example](../../../crates/lambda-rs/examples/profile_hitch.rs).
Ordinary rendering and physics demos MUST keep their interactive run
loops in every mode. Close each window normally and compare the recorded
work with the observed update count. Use dedicated profiler workloads
for fixed-length comparisons.

1. Run the [instancing demo](../../../demos/render/src/bin/instanced_quads.rs)
   and verify one draw with 100 instances. In the
   [offscreen demo](../../../demos/render/src/bin/offscreen_post.rs),
   inspect both named passes on a capable device and repeat without queries.
2. In the [collision demo](../../../demos/physics/src/bin/physics_collision_events_2d.rs),
   distinguish one slow physics step from several catch-up steps. Verify that all steps in one update share its frame
   identifier. Dropped time adds no measurements. Also check an ordinary
   component in the same frame for unchanged scope and index. Verify
   standalone recording in the [audio demo](../../../demos/audio/src/bin/sine_wave.rs).
3. Import a short trace and an exported interval in the Performance panel
   of Microsoft Edge DevTools and in Perfetto. Verify thread names, nested
   scopes, and markers. Check numeric counter tracks in Perfetto. Compare
   with the CLI for the same interval.
4. Exercise Linux, macOS, and Windows. Record GPU and stack capabilities by
   device, operating system, and processor architecture. Use physical
   hardware for performance decisions. Flag unavailable or inconclusive
   configurations. Verify that the CLI package excludes the engine and that
   published engine dependencies resolve the shared crate version.

## Compatibility and Migration

Use Rust 1.100.1 with this workspace. Existing applications keep their
callbacks, allocator, and default build behavior.

1. Add `profiling` to an instrumented build. A launcher that already sets
   `LAMBDA_PROFILE` now opts in without any application changes. Unset it
   or choose `off` for ordinary play. Use `automatic` to investigate a hitch
   or `continuous` when the diagnosis needs detail from the full session.
2. Replace demo-only detail flags with `LAMBDA_PROFILE_DETAIL`. Use
   `--frames N` only with the [profiler demo or benchmark](../../../demos/README.md#bounded-runs).
   Use `off` for inactive launches and
   `ProfilerBuilder::with_gpu_timestamps(false)` when explicitly testing
   disabled queries. See the [feature guide](../../features.md#profiling).
3. Add application scopes, counters, and markers without duplicating the
   engine's Cargo flags. For heap probes, explicitly install the
   [allocator wrapper](#heap-tracking-setup) before startup.
4. Retain raw sessions locally. Share a baseline only after confirming a
   stable workload name, matching settings, and complete coverage. An
   older rolling or automatic summary may lack self time. Record a new
   reference with `bb7491b` or later. A saved window cannot reconstruct
   the nesting of calls outside that window.

Tools MUST check recording versions before comparison or export. Adding an
optional field MAY preserve compatibility. A changed metric definition or
unit MUST prevent a silent comparison with an older baseline. Document any
required migration before changing a persisted format.

## Changelog

- 2026-12-30 (v0.1.28) — Document verified frame and update attribution for fixed callbacks.
- 2026-12-30 (v0.1.27) — Preserve component identity and distinguish
  clock creation at startup from fixed callbacks within an update.
- 2026-12-30 (v0.1.26) — Clarify attribution for proposed per-component
  fixed updates, including failed callbacks and dropped time. Distinguish
  existing profiling settings from scheduler configuration.
- 2026-12-25 (v0.1.25) — Move profiling and testing scripts to `scripts/testing/`.
- 2026-12-25 (v0.1.24) — Define default and full platform-specific CI
  configurations and full-feature profiler benchmarks with matched compiled-out
  controls and isolated Cargo graph checks.
- 2026-12-22 (v0.1.23) — Remove historical profiling results and link
  verification requirements directly to the benchmarks and tests.
- 2026-12-22 (v0.1.22) — Separate interactive demo verification from
  fixed-length profiler runs.
- 2026-12-22 (v0.1.21) — Link launch and shutdown regressions and check
  unmodified demo workloads with native probes.
- 2026-12-22 (v0.1.20) — Define automatic native session ownership, explicit
  control precedence, launch settings and windowless shutdown.
- 2026-12-22 (v0.1.19) — Define optional counter lookup for continuous exports,
  its size limit, and compatibility with earlier indexes.

- 2026-12-21 (v0.1.18) — Specify worker registration, presentation links,
  retention, storage budgets, draw comparison and buffer measurements.

- 2026-12-21 (v0.1.17) — Specify draw numbering, the per-submission query
  budget, coverage gaps and the live and saved results for each draw.

- 2026-12-21 (v0.1.16) — Define headless runner checks and separate
  software draw verification from physical GPU measurements.

- 2026-12-21 (v0.1.15) — Link release evidence and reference traces,
  document adoption and self-time recovery, and separate capability
  detection from deferred native draw measurements.

- 2026-12-21 (v0.1.14) — Link the four workload comparisons, optional
  measurement costs and checks for complete recording.

- 2026-12-21 (v0.1.13) — Make frame-time targets advisory for the first
  release. Document physics timing variability and retain strict checks
  for complete measurements and unexpected loss.
- 2026-12-21 (v0.1.12) — Document CLI export bounds and reproduce the
  80 ms frame with a reference session and a continuous recording.
- 2026-12-20 (v0.1.11) — Specify portable baselines, comparable windows, and
  strict validation across the offline tool and snapshot reader.
- 2026-12-20 (v0.1.10) — Define finalized session selection and text and
  JSON output for offline session summaries.
- 2026-12-20 (v0.1.9) — Define range export provenance and verify Chrome Trace
  imports with Microsoft Edge DevTools and Perfetto.
- 2026-12-20 (v0.1.8) — Specify continuous storage limits, checkpoints,
  and recovery of verified segments after interruptions.
- 2026-12-20 (v0.1.7) — Bound compacted frame percentile error to 0.2% and
  require exact peaks, complete-trace recomputation, and release benchmarks.
- 2026-12-20 (v0.1.6) — Document allocator diagnostics and verify independent
  memory streams and startup accounting.
- 2026-12-20 (v0.1.5) — Separate draw capability from native timing and
  document the scope and limits of Apple Silicon replay.
- 2026-12-20 (v0.1.4) — Define CPU queue handoff counts and separate
  opt-in backend error reports from GPU completion.
- 2026-12-20 (v0.1.3) — Set the default hitch threshold to 50 ms and specify
  bounded, linked parts for overlapping captures.
- 2026-12-19 (v0.1.2) — Default application counters to the latest sample
  and specify the optional unit and aggregation rules.
- 2026-12-19 (v0.1.1) — Clarify setup, frame attribution, measurement
  methods, error recovery, recording formats, and benchmark rationale.
  Separate release requirements from implementation milestones.
- 2026-12-19 (v0.1.0) — Initial draft covering recording, analysis,
  instrumentation, performance criteria, and the deferred native overlay.
