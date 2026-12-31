---
title: "Input Mapping and Mouse Coordinates"
document_id: "runtime-input-mapping-2026-12-18"
status: "living"
created: "2026-12-18T21:30:34Z"
last_updated: "2026-12-21T23:47:51Z"
version: "0.3.2"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "96a8f23851cb62fb98d0d82f2890e692f18c9950"
owners: ["lambda-sh"]
reviewers: ["engine", "runtime"]
tags: ["spec", "runtime", "events", "input"]
---

# Input Mapping and Mouse Coordinates

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [Mouse coordinates](#mouse-coordinates)
  - [API surface](#api-surface)
  - [Component opt-in](#component-opt-in)
  - [Validation and errors](#validation-and-errors)
  - [Actions and axes](#actions-and-axes)
  - [Dispatch and frame boundaries](#dispatch-and-frame-boundaries)
  - [Cargo Features](#cargo-features)
  - [Environment Variables](#environment-variables)
- [Constraints and Rules](#constraints-and-rules)
- [Performance Considerations](#performance-considerations)
- [Requirements Checklist](#requirements-checklist)
- [Verification and Testing](#verification-and-testing)
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

Mouse presses and releases report the latest physical cursor position.
With `input-mapping` enabled, a component can bind keys and buttons to
named actions and digital axes. Reading the axis in `on_update` makes
movement independent of keyboard repeat. A quick tap still registers
even when the press and release both precede the next update.
[Issue #84](https://github.com/lambda-sh/lambda/issues/84)

## Scope

### Goals

- Report the latest cursor coordinates on each mouse press and release.
- Bind several keys or buttons to one action or axis. Expose held state and
  both transitions for the current frame.
- Integrate with the existing event masks, typed callbacks, and update loop.
  Support standalone event processing for custom runtimes and tests.

### Non-goals

Gamepads, analog axes, relative motion, scroll bindings, text entry, chords,
per-device bindings, serialization, and live rebinding are outside this
revision. Camera and world-space conversions belong to the application.

## Terminology

- A **binding** identifies a physical key or mouse button.
- An **action** is a named Boolean value. An **edge** is a change in that
  value. An **axis** combines two sets of digital bindings into a signed value.
- A **frame** includes the input collected since the preceding update cycle
  and the component updates and renders at the next `AboutToWait`.

## Architecture Overview

### Event delivery

`ApplicationRuntime` indexes listeners by category before attaching
components. A component subscribes through `event_mask()`, which defaults
to `EventMask::NONE`. Subscribers receive `&Key` or `&Mouse` through typed
callbacks. The runtime filters synthetic keys and delivers repeated presses
only to raw handlers. It updates and renders components in stack order at
`AboutToWait`.

Movement, button events, and resize dimensions all use physical pixels.
A component can compare a click directly with a position from
`Mouse::Moved` on a scaled display.

### Why the runtime tracks the cursor

The platform reports movement and button changes separately. A button
event tells Lambda which button changed, but only a move supplies the
position. The runtime sees both events in order before it filters listeners.
Saving the latest position once per window gives every listener the same
coordinates for a click, even if a component never handles movement.
[Window event definitions](https://github.com/rust-windowing/winit/blob/v0.29.15/src/event.rs#L373-L421)

### Why components own their mappings

A scene editor might bind the left button to `select` while a camera
controller binds it to `drag`. Each component knows which actions it needs
and can read its own state in `on_update`. The runtime borrows that state
to process events and clear frame transitions because it knows when the
frame ends. This keeps the existing callback signatures and lets components
that only handle raw events skip allocating a map.

## Design

### Mouse coordinates

1. Initialize the window's last position to `(0.0, 0.0)`. On every
   `CursorMoved`, store both `f64` values before dispatching `Mouse::Moved`,
   even when the mouse listener bucket is empty.
2. Each `Mouse::Pressed` and `Mouse::Released` MUST copy the latest sample
   at event translation time. A drag can end at a different position from
   its start. Subsequent movement MUST NOT alter earlier events.
3. All three events use physical pixels relative to the top-left of the
   client area. Right and down are positive. Preserve fractional and
   out-of-bounds coordinates without rounding, clamping, or scaling.
4. Before the first move, deliver the button event with the initial pair.
   The existing fields cannot distinguish this fallback from a real origin
   click. Entry, exit, focus, resize, scale changes, and frame boundaries
   retain the last reported sample until another move. It can be stale
   when the platform supplies no new position.

The runtime MUST preserve the existing button translation, `device_id`,
timestamps, and movement delta behavior.

### API surface

The `lambda::input` API reuses `Button`, `Events`, and `VirtualKey`
from `lambda::events`.

- `InputBinding` has variants `Key(VirtualKey)` and `MouseButton(Button)`.
- `InputAction` and `InputAxis` are configuration structs. Both have
  `name: String`. An action has `bindings: Vec<InputBinding>`. An axis has
  `positive` and `negative` vectors of the same type. `InputMap` copies the
  names and slices into these definitions at registration and exposes them
  by name through `action(&self, name: &str) -> Option<&InputAction>` and
  `axis(&self, name: &str) -> Option<&InputAxis>`.
- `InputMap::new()` creates an empty map. Its mutable methods
  `add_action(name, bindings)` and `add_axis(name, positive, negative)`
  take `&str` and `&[InputBinding]` arguments and return
  `Result<&mut Self, InputMapError>` for fallible chaining.
- `InputState::new(map: InputMap) -> Self` takes ownership of the completed
  map and starts neutral. `Default` for both map and state uses an empty
  map so components can implement `Default` for `with_component`.
- `InputState::required_event_mask(&self) -> EventMask` returns the union
  of the categories used by all actions and both sides of every axis.
- `process_event(&mut self, event: &Events)`, `end_frame(&mut self)`, and
  `reset(&mut self)` return `()`. Custom runtimes use these directly.
- `is_action_held`, `is_action_just_pressed`, and `is_action_just_released`
  take `(&self, name: &str)` and return `bool`. `get_axis` takes the same
  arguments and returns `f32`. Reads MUST be repeatable and non-consuming.

The following configuration lets either Space or the left button select
an object. The horizontal axis accepts both letter and arrow keys.

```rust
use lambda::{
  events::{Button, VirtualKey},
  input::{InputBinding, InputMap, InputMapError, InputState},
};

fn controls() -> Result<InputState, InputMapError> {
  let mut map = InputMap::new();

  map.add_action(
    "select",
    &[
      InputBinding::Key(VirtualKey::Space),
      InputBinding::MouseButton(Button::Left),
    ],
  )?;

  map.add_axis(
    "horizontal",
    &[
      InputBinding::Key(VirtualKey::KeyD),
      InputBinding::Key(VirtualKey::ArrowRight),
    ],
    &[
      InputBinding::Key(VirtualKey::KeyA),
      InputBinding::Key(VirtualKey::ArrowLeft),
    ],
  )?;

  return Ok(InputState::new(map));
}
```

### Component opt-in

With `input-mapping` enabled, `Component` provides a default implementation
of `input_state()` that returns `None`. Components that use raw events or
have no input can omit this method. They only need `event_mask()` if they
subscribe to events.

For automatic mapping, call `controls()?` before `with_component` and move
the result into the component's `input` field in the configuration closure.
Import `lambda::events::EventMask` and override the two methods below.
Deriving the mask from the bindings keeps subscriptions in sync when
the configuration changes. Include additional categories with `|` if the
component also handles other raw events.

```rust
fn event_mask(&self) -> EventMask {
  return self.input.required_event_mask();
}

fn input_state(&mut self) -> Option<&mut InputState> {
  return Some(&mut self.input);
}
```

The runtime already owns the event dispatch and frame loop. This one
optional accessor lets it manage transitions for the component without
requiring the component to forward each event or track frame boundaries.

In `on_update`, read `self.input.get_axis("horizontal")` to scale movement
by elapsed time and `self.input.is_action_just_pressed("select")` for a
one-shot selection. Read individual click positions in `on_mouse_event`
so several clicks in one frame retain their separate coordinates.

### Validation and errors

#### Registering a mapping

`add_action` and `add_axis` MUST validate the entire definition before
inserting it. On the first failure in the following order, return
`Err(InputMapError)` with the attempted name and kind. A failed call MUST
preserve all prior registrations and leave a new name free for retry.

| Condition                               | Error variant         |
| --------------------------------------- | --------------------- |
| Empty or whitespace-only name           | `BlankName`           |
| Name already used for the same kind     | `DuplicateName`       |
| Empty action or two empty axis sides    | `EmptyBindings`       |
| Same binding on both sides of one axis  | `ConflictingBinding`  |

`ConflictingBinding` also identifies the first conflicting binding in
negative-list order. Names otherwise match exactly, including case. An
action and an axis may share a name. Keep the first occurrence of repeated
bindings within a list. One-sided axes and bindings shared across different
mappings are valid.

For unknown names, `action()` and `axis()` return `None`, action state
queries return `false`, and `get_axis()` returns `0.0`.

#### Validating subscriptions

A component MUST supply its final map and mask before `run()` starts.
`ApplicationRuntime::run` reads the component's declared mask before
borrowing its state. For each `Some(state)`, the runtime MUST check
`declared_mask.contains(state.required_event_mask())`. Key bindings require
`KEYBOARD` and mouse buttons require `MOUSE`. An empty map requires no
subscriptions. Extra subscriptions are valid.

If any required category is missing, `run()` MUST return `Err(String)`
before creating a window, building the listener index, or attaching any
components. Report the first failing component in stack order, its
zero-based index, all missing categories, and how to fix the mask. The
following example shows the error for a keyboard-only subscription to
the `select` action above.

```text
Component 0 is missing EventMask::MOUSE. Include the required categories
in event_mask() or return self.input.required_event_mask().
```

The listener index is fixed at startup. An incomplete mask would silently
drop events for the missing category for the entire run.

### Actions and axes

Process events in delivery order. Match `Key::Pressed` and `Key::Released`
by `Some(virtual_key)` and mouse presses and releases by button. Ignore
unidentified keys, `Key::ModifierPressed`, unbound inputs, and other events.
A second press of a held binding or release of an idle binding has no effect.

An action is held while **any** of its bindings are down. The first active
binding sets the press edge. Releasing the last active binding sets the
release edge. Each edge stays true until `end_frame()` or `reset()`. Multiple
transitions in a frame can set both flags. The table follows one `select`
action from the example in sequence.

| Input since previous row     | Held | Just pressed | Just released |
| ---------------------------- | ---- | ------------ | ------------- |
| Space down, Space repeat     | Yes  | Yes          | No            |
| End frame, left button down  | Yes  | No           | No            |
| Space up                     | Yes  | No           | No            |
| Left button up               | No   | No           | Yes           |
| End frame, Space down and up | No   | Yes          | Yes           |
| End frame                    | No   | No           | No            |

Each axis side contributes one if any binding on that side is held, zero
otherwise. Subtract the negative side from the positive side. Holding D and
Right yields `1.0`. Adding A yields `0.0`. Releasing D and Right leaves
`-1.0`. Axis values reflect current state at the time of the query.

### Dispatch and frame boundaries

- Components that opt in MUST return the same state throughout the run.
- For a key or button event, after the mask check in the existing listener
  bucket, call `state.process_event(&event)` once per eligible state. End
  the borrow before calling the raw handler. Preserve stack order, one raw
  callback per subscriber, and existing error propagation. A handler error
  MUST NOT roll back the input or skip later listeners.
- Preserve the synthetic key filter. Skip platform-marked repeats for
  mapping, including repeats received after a focus reset. Carry the
  repeat flag privately during translation so raw handlers still
  receive repeats. Standalone `Events` only encode presses and releases,
  so custom runtimes SHOULD filter platform repeats before forwarding.
- On `Focused(false)`, immediately `reset()` every opted-in state, even
  without a window subscription. Reset clears held bindings, axes, and
  both edges without generating releases. Suspend mapping until focus
  returns. Start with mapping active until the first focus loss. Cursor
  exit alone MUST NOT cancel a drag.
- After the entire `AboutToWait` component loop, call `end_frame()` once on
  each opted-in state, including components whose update returned an error.
  Clear only edges. Held bindings and axes persist. Apply this boundary
  under `Poll`, `Wait`, and `WaitUntil`, independent of render success or
  the number of simulation steps.
- A custom runtime calls `process_event` on each event, reads the state
  during updates, calls `end_frame` after each frame, and calls `reset` on
  focus loss. Components using automatic mapping MUST NOT also forward
  events or clear edges manually.

### Cargo Features

| Crate       | Feature         | Status | Default | Purpose and behavior                                                                                         | Runtime cost                                                        |
| ----------- | --------------- | ------ | ------- | ------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------- |
| `lambda-rs` | `input`         | New    | Off     | Compose only `input-mapping`.                                                                                | No independent runtime work                                         |
| `lambda-rs` | `input-mapping` | New    | Off     | Gate the input mapping module, component hook, subscription validation, and runtime action and axis mapping. | Setup allocation, event updates, axis lookup, and frame-end cleanup |

Both flags default to off in debug and release. Mouse coordinates remain
available independently of input mapping. The example forwards
`lambda-demos-render/input-mapping` to `lambda-rs/input-mapping`.

### Environment Variables

None.

## Constraints and Rules

- Reuse the five existing event categories and indexed listener lists.
  Keep platform types and repeat metadata out of new public signatures.
  Preserve exhaustive matches on `WindowEvent`.
- Each component aggregates devices by binding. The current runtime exposes
  one window and uses `device_id: 0`. Use the existing `VirtualKey` alias
  for physical key identity. The runtime currently emits `scan_code: 0`
  for every key, so that field cannot distinguish bindings.

## Performance Considerations

The cursor cache stores two `f64` values per window. Each move or button
event takes constant work. `InputState` indexes bindings and allocates held
and transition storage at construction. An input change updates only
actions that use that binding. Axis queries check the held bindings on
each side. Frame cleanup visits each component and its mapped actions.
Dispatch MUST avoid event clones, temporary name strings, allocations
for mapping, and extra listener scans on mouse movement. Builds without
`input-mapping` omit mapping work.

## Requirements Checklist

- [x] [Button translation](../../../crates/lambda-rs/src/runtimes/application/mod.rs)
  uses the latest cursor sample in default builds.
- [x] [InputMap](../../../crates/lambda-rs/src/input.rs) supports multiple
  keys and buttons per action and signed digital axes.
- [x] [InputState](../../../crates/lambda-rs/src/input/state.rs) implements
  held and transition queries. The
  [public tests](../../../crates/lambda-rs/tests/input_public/mod.rs)
  replay the action table and compare short sequences to a reference model.
- [x] [Configuration tests](../../../crates/lambda-rs/src/input/tests.rs)
  cover errors and unknown names.
  [Runtime tests](../../../crates/lambda-rs/src/runtimes/application/input_tests.rs)
  cover repeats and focus loss.
- [x] [Startup validation](../../../crates/lambda-rs/src/runtimes/application/mod.rs)
  reports missing input subscriptions before opening the window.
- [x] The [component hook](../../../crates/lambda-rs/src/component.rs)
  supports masked dispatch and frame cleanup alongside raw listeners.
- [x] The [demo](../../../demos/render/src/bin/input_mapping.rs) shows
  automatic mapping. The [Rustdoc examples](../../../crates/lambda-rs/src/input.rs)
  demonstrate both automatic and standalone input.

## Verification and Testing

### Automated checks

The existing tests in `events.rs` and `runtimes/application/mod.rs` cover mask
operations, event categories, listener indexing, callback selection and
handler failures. Use the following checks for input mapping and coordinates.

- **Cursor translation.** Drive the production translation helper with a
  press before movement, a move to `(12.5, -3.25)`, a press, a move to
  `(40.0, 50.0)` and a release. Assert the three button positions in
  order, including the initial origin. Verify a real origin click and
  translation of back and forward buttons.
- **Configuration.** Test every error variant, precedence, and retry.
  Verify prior entries after failure. Cover duplicate bindings, one-sided
  axes, shared names across kinds, and queries for unknown names.
- **Public state.** Replay the action table through the public API. For
  sequences of up to four events, enumerate presses and releases of two
  bindings, frame ends and resets. Compare every read to a reference
  model that recomputes the action from the held set. Test simultaneous
  axis directions, shared bindings, repeated reads and independent states.
- **Startup.** Test absent, empty, keyboard-only, mouse-only and mixed maps.
  Check both axis sides. Accept mask supersets. Call `run()` with missing
  bits and assert the diagnostic and zero attachments before window setup.
- **Dispatch.** Give two subscribers different actions for the same key.
  Verify updated state inside each raw callback, stack order and exactly
  one call per subscriber. Include a raw-only listener and a window-only
  listener. Have the first callback fail and verify later delivery.
- **Focus and frames.** Check that synthetic keys reach neither path and
  repeats reach only raw handlers. Lose focus with pending edges and held
  inputs. Require neutral state through refocus until a fresh press.
  Exercise the production frame boundary with zero and multiple simulation
  steps and a failed update. Edges expire after one cycle under `Poll`,
  `Wait`, and `WaitUntil`. Held inputs persist across frames.

Run the workspace checks in order.

```sh
cargo +nightly fmt --all
cargo test -p lambda-rs
cargo test -p lambda-rs --features input-mapping
cargo test -p lambda-rs --features input
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p lambda-rs --all-targets --features input-mapping -- -D warnings
cargo clippy -p lambda-demos-render --bin input_mapping --features input-mapping -- -D warnings
```

### Manual checks

Headless tests control event order. Use a real window to verify platform
focus delivery, wakeups and display scaling. Record the operating system,
loop policy and display scale for each run. The demo defaults to `Poll`.
Append `-- wait` or `-- wait-until` to select the other policies.

```sh
cargo run -p lambda-demos-render --features input-mapping --bin input_mapping
```

1. Under `Poll`, hold D, add A, then release D. Verify rightward motion,
   a stop, then leftward motion. Switch windows while holding A and release
   it outside. Verify the object stays still after refocusing.
2. Hold Space and click. Expect a single selection until both bindings
   are released. Repeat under `Wait` and `WaitUntil` and check that each
   new press is visible on the next update after wakeup.
3. Drag between two points on standard and high-density displays. Compare
   each logged button position with its preceding movement sample. Check
   that leaving and reentering the window or changing scales preserves
   the last sample until a new move arrives.

## Compatibility and Migration

Existing components receive corrected mouse coordinates automatically.
Code that treats zero as a sentinel should handle an actual origin click.
The physical coordinate convention preserves existing movement values on
scaled displays. Applications can opt in one component at a time. Move
continuous movement from repeated key callbacks into `on_update`.
A fixed-step simulation can queue a one-shot action until its next step,
as `physics_collision_events_2d` does for launch impulses.

## Changelog

- 2026-12-21 (v0.3.2) — Tabulate applicable Cargo features and simplify
  environment variable declarations.
- 2026-12-21 (v0.3.1) — Document environment variable applicability.
- 2026-12-19 (v0.3.0) — Link the implementation, tests, and examples and
  document the demo policy options.
- 2026-12-19 (v0.2.0) — Clarify component opt-in, define registration and
  startup errors, expand verification, and move the plan to the Lambda
  workspace.
- 2026-12-18 (v0.1.0) — Draft the input contract and verification cases
  for issue #84.
