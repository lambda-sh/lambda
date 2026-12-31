---
title: "Specifications Index"
document_id: "specs-index-2026-02-07"
status: "living"
created: "2026-02-07T00:00:00Z"
last_updated: "2026-12-30T03:57:05Z"
version: "0.1.18"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "b32aa85a9ed546db3e414157061e7e11af83c4eb"
owners: ["lambda-sh"]
reviewers: ["engine"]
tags: ["index", "specs", "docs"]
---

## Rendering

- Uniform Buffers and Bind Groups — [rendering/uniform-buffers-and-bind-groups.md](rendering/uniform-buffers-and-bind-groups.md)
- Textures and Samplers — [rendering/textures-and-samplers.md](rendering/textures-and-samplers.md)
- Instanced Rendering — [rendering/instanced-rendering.md](rendering/instanced-rendering.md)
- Indexed Draws and Multiple Vertex Buffers — [rendering/indexed-draws-and-multiple-vertex-buffers.md](rendering/indexed-draws-and-multiple-vertex-buffers.md)
- Depth, Stencil, and MSAA — [rendering/depth-stencil-msaa.md](rendering/depth-stencil-msaa.md)
- Offscreen Render Targets and Multipass — [rendering/offscreen-render-targets-and-multipass.md](rendering/offscreen-render-targets-and-multipass.md)
- Viewport and Scissor — [rendering/viewport-and-scissor.md](rendering/viewport-and-scissor.md)
- Camera Interface and 2D Orthographic Camera — [rendering/camera-2d.md](rendering/camera-2d.md)
- [GPU Text Rendering and Layout](rendering/text-rendering.md) (draft)

## User Interface

- [Lambda UI Framework](ui/ui-framework.md) (draft)

## Audio

- Audio Devices — [audio/audio-devices.md](audio/audio-devices.md)
- Audio File Loading — [audio/audio-file-loading.md](audio/audio-file-loading.md)
- Sound Playback and Transport Controls — [audio/sound-playback.md](audio/sound-playback.md)
- Sound Instance Gain and Pitch Controls — [audio/sound-instance-gain-and-pitch.md](audio/sound-instance-gain-and-pitch.md)
- Real-Time Audio Mixer — [audio/audio-mixer.md](audio/audio-mixer.md)

## Runtime / Events

- Component Event Handling — [runtime/component-event-handling.md](runtime/component-event-handling.md)
- [Fixed-Step Scheduling](runtime/fixed-step-scheduling.md) (draft) —
  [Standard timing API](../../crates/lambda-rs/src/time/mod.rs) and
  [per-component opt-in](../../crates/lambda-rs/src/component.rs) for fixed updates.
- Input Mapping and Mouse Coordinates — [runtime/input-mapping-and-mouse-coordinates.md](runtime/input-mapping-and-mouse-coordinates.md)
- Lambda Game Engine Profiler — [runtime/profiler.md](runtime/profiler.md)

## Physics

- 2D Physics World — [physics/physics-world-2d.md](physics/physics-world-2d.md)
- 2D Rigid Bodies — [physics/rigid-bodies-2d.md](physics/rigid-bodies-2d.md)
- 2D Colliders — [physics/colliders-2d.md](physics/colliders-2d.md)
- 2D Collision Queries and Events — [physics/collision-queries-and-events-2d.md](physics/collision-queries-and-events-2d.md)

## Templates

- Specification template — [_spec-template.md](_spec-template.md)

## Changelog

- 0.1.18 (2026-12-30) — Link the fixed-step contract to its public implementation.
- 0.1.17 (2026-12-30) — Clarify how components opt into fixed updates.
- 0.1.16 (2026-12-30) — Index the draft fixed-step scheduler and runtime hooks.
- 0.1.15 (2026-12-27) — Index the draft UI framework specification.
- 0.1.14 (2026-12-26) — Index the real-time audio mixer specification.
- 0.1.13 (2026-12-25) — Index the implemented viewport and scissor API.
- 0.1.12 (2026-12-25) — Index the draft viewport and scissor specification.
- 0.1.11 (2026-12-23) — Refresh dependency metadata for the graphics upgrade.
- 0.1.10 (2026-12-22) — Index the GPU text rendering and layout proposal.
- 0.1.9 (2026-12-21) — Index the profiler alongside input mapping and camera
  specifications.

- 0.1.8 (2026-12-20) — Index the draft camera interface and 2D camera.
- 0.1.7 (2026-12-19) — Index the implemented input mapping specification.
- 0.1.6 (2026-12-18) — Add the draft specification and implementation plan
  for input mapping and mouse coordinates.
- 0.1.5 (2026-03-25): Add the 2D collision queries and events specification
  and align metadata with the long-lived documentation requirements.
