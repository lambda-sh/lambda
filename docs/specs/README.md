---
title: "Specifications Index"
document_id: "specs-index-2026-02-07"
status: "living"
created: "2026-02-07T00:00:00Z"
last_updated: "2026-12-21T22:57:53Z"
version: "0.1.9"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "2b2d9858bd591e546478e2ddc7890ba7be81c7b5"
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
- Camera Interface and 2D Orthographic Camera — [rendering/camera-2d.md](rendering/camera-2d.md)

## Audio

- Audio Devices — [audio/audio-devices.md](audio/audio-devices.md)
- Audio File Loading — [audio/audio-file-loading.md](audio/audio-file-loading.md)
- Sound Playback and Transport Controls — [audio/sound-playback.md](audio/sound-playback.md)
- Sound Instance Gain and Pitch Controls — [audio/sound-instance-gain-and-pitch.md](audio/sound-instance-gain-and-pitch.md)

## Runtime / Events

- Component Event Handling — [runtime/component-event-handling.md](runtime/component-event-handling.md)
- Input Mapping and Mouse Coordinates — [runtime/input-mapping-and-mouse-coordinates.md](runtime/input-mapping-and-mouse-coordinates.md)

## Physics

- 2D Physics World — [physics/physics-world-2d.md](physics/physics-world-2d.md)
- 2D Rigid Bodies — [physics/rigid-bodies-2d.md](physics/rigid-bodies-2d.md)
- 2D Colliders — [physics/colliders-2d.md](physics/colliders-2d.md)
- 2D Collision Queries and Events — [physics/collision-queries-and-events-2d.md](physics/collision-queries-and-events-2d.md)

## Logging

- [Logging Improvements](../logging-improvements-spec.md)

## Argument Parsing

- [Context-Aware Providers and Interactive Wizard](../../crates/lambda-rs-args/docs/context_aware_providers_and_interactive_wizard.md)

## Configuration References

- [Cargo Features](../features.md)
- [Environment Variables](../environment-variables.md)

Specifications document all applicable Cargo features and environment
variables in dedicated sections, including their purpose and defaults.

## Templates

- Specification template — [_spec-template.md](_spec-template.md)

## Changelog

- 2026-12-21 (v0.1.9) — Link configuration catalogs and document specification
  sections. Index the legacy logging and argument parsing specifications.
- 0.1.8 (2026-12-20) — Index the draft camera interface and 2D camera.
- 0.1.7 (2026-12-19) — Index the implemented input mapping specification.
- 0.1.6 (2026-12-18) — Add the draft specification and implementation plan
  for input mapping and mouse coordinates.
- 0.1.5 (2026-03-25): Add the 2D collision queries and events specification
  and align metadata with the long-lived documentation requirements.
