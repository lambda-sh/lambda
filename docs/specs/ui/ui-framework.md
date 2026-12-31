---
title: "Lambda UI Framework"
document_id: "ui-framework-2026-12-26"
status: "draft"
created: "2026-12-26T22:19:08Z"
last_updated: "2026-12-30T04:03:59Z"
version: "0.1.7"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "c46f2093dae28b599e36d99e3767ede841418ee7"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["spec", "ui", "runtime", "input", "rendering"]
---

# Lambda UI Framework

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
    - [Mounting a settings menu](#mounting-a-settings-menu)
  - [Behavior](#behavior)
    - [Identity and atomic construction](#identity-and-atomic-construction)
    - [Measurement and invalidation](#measurement-and-invalidation)
    - [Sizing and overflow](#sizing-and-overflow)
    - [Scaling, clipping and picking](#scaling-clipping-and-picking)
    - [Input routing and propagation](#input-routing-and-propagation)
    - [Focus and keyboard navigation](#focus-and-keyboard-navigation)
    - [Recording and rendering](#recording-and-rendering)
    - [Extension points](#extension-points)
  - [Validation and Errors](#validation-and-errors)
  - [Cargo Features](#cargo-features)
  - [Environment Variables](#environment-variables)
- [Constraints and Rules](#constraints-and-rules)
- [Performance Considerations](#performance-considerations)
  - [Cost model](#cost-model)
  - [Deterministic acceptance checks](#deterministic-acceptance-checks)
  - [Benchmark protocol](#benchmark-protocol)
- [Requirements Checklist](#requirements-checklist)
- [Verification and Testing](#verification-and-testing)
  - [Automated scenarios](#automated-scenarios)
    - [Public API tests](#public-api-tests)
    - [Tree and recorder unit tests](#tree-and-recorder-unit-tests)
    - [Layout unit tests](#layout-unit-tests)
    - [Runtime tests](#runtime-tests)
    - [Reference model tests](#reference-model-tests)
    - [Rendering tests](#rendering-tests)
    - [Performance checks](#performance-checks)
  - [Build matrix](#build-matrix)
  - [Native verification](#native-verification)
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

A player is adjusting the volume when headphones connect. The settings
menu inserts a device selector above the slider. The slider moves down,
but the next arrow key still adjusts the volume. With `lambda::ui`, the
application builds the menu once and edits it through stable handles.
`UiContext` keeps focus on the slider as its position changes.

## Scope

The current API mounts a tree of rows, columns and application widgets
atomically. It supports typed updates, insertion, moves, subtree removal,
visibility and enablement. `UiRecorder` can record individual widgets
without a window. Automatic layout, focus repair, input dispatch and
rendering the complete tree remain in the checklist.

| Issue                                                  | First release                                                                                                   |
| ------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------- |
| [#148](https://github.com/lambda-sh/lambda/issues/148) | Custom `dyn Widget` objects, queryable bounds, hit tests, ordered rectangles, text and images.                  |
| [#149](https://github.com/lambda-sh/lambda/issues/149) | Rows and columns, padding, margins, gaps, fixed, percentage, flexible and content sizes, overflow and clipping. |
| [#155](https://github.com/lambda-sh/lambda/issues/155) | Pointer hover, click focus, keyboard traversal, capture, target, bubbling and routing before gameplay.          |

Applications supply their own controls. The first release excludes
built-in controls, themes, grid and absolute positioning, scrolling,
custom event types and event cancellation. See
[Extension points](#extension-points) for planned uses of the same tree
and recorder.

## Terminology

- A **widget** is an application or engine object in a **node**. The node
  holds hierarchy links, layout inputs, cached results and interaction flags.
- A **mount** validates and attaches a complete hierarchy. A **handle**
  identifies one live entry without extending its lifetime.
- **Measure** asks for a desired size under constraints. **Arrange** assigns
  final bounds. The **main axis** is horizontal in a row and vertical in a
  column. The **cross axis** is perpendicular to it.
- An **effective clip** is the intersection of the root viewport and the
  enclosing containers that clip their children.
- A **logical pixel** is a layout unit. The **effective scale** specifies
  physical pixels per logical pixel. Coordinates increase right and down.
- A **route** is the ordered path from the root to an input target.
  **Ownership of a press** determines which subsystem receives its release.

## Architecture Overview

A click on **Close** should dismiss the menu without activating the
object behind it. Today, [component dispatch](../../../crates/lambda-rs/src/runtimes/application.rs)
updates mapped actions before invoking a component's mouse handler.
By the time the handler sees the click, gameplay has already received it.
With a registered `UiContext`, the runtime MUST give the UI the first
chance to handle each input. Only unclaimed input reaches that dispatch
path.

```text
Window events or manual host
          |
          v
  UiContext.dispatch_input ---- unclaimed input ---> component dispatch
          |                                           mapping then callbacks
          v
  stable route -> handlers -> queued edits -> focus and hover
                                  |
                                  v
  bounds, hit test or draw -> measure / arrange as needed
                                  |
                                  v
  shared UI recorder -> UiRenderer -> Lambda render commands
```

`UiContext` owns the tree, layout, input state and drawing recorder.
Keeping those together lets a hit test use the same geometry as the next
draw, even when two clicks arrive between frames. A standalone context
can measure widgets, dispatch input and record draws without a window or
GPU. The application chooses where to draw the UI in its existing pass
through [the component render callback](../../../crates/lambda-rs/src/component.rs).

`lambda-rs-platform` supplies window metrics and graphics services behind
internal wrappers. The public UI API in `lambda-rs` MUST expose only
Lambda and standard Rust types.

## Design

### API Surface

A column measures and draws its heading, volume slider and device
selector the same way. The `Widget` trait MUST support `dyn Widget` so
one container can work with all three. To change the volume, the
application needs the slider's concrete type. The builder gives it a
`WidgetHandle<VolumeControl>` for use with `UiContext::update`.

```rust
use std::any::Any;

use lambda::ui::{
  Constraints, Extent, Point, PropagationContext, Rect, UiDrawList,
  UiEvent, UiRenderContext,
};

// Proposed interface inside lambda::ui, shown without default bodies.
pub trait Widget: Any {
  fn bounds(&self) -> Rect;
  fn set_bounds(&mut self, bounds: Rect);
  fn measure(&self, constraints: Constraints) -> Extent;
  fn hit_test(&self, point: Point) -> bool;
  fn focusable(&self) -> bool;
  fn on_event(
    &mut self,
    event: &UiEvent,
    context: &mut PropagationContext<'_>,
  );
  fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList;
}
```

During measurement, the parent supplies `Constraints` for each axis.
Either axis can be unbounded. The widget returns its desired width and
height as an `Extent`. Layout alone calls `set_bounds`. The widget MUST
return that same `Rect` from `bounds()` so a caller can query the area
that the widget occupies. Its `x`, `y`, `width` and `height` are `f32`
values in logical pixels.

By default, `hit_test` calls `bounds().contains(point)`, `focusable`
returns `false` and `on_event` does nothing. A widget can override
`hit_test` to give a circular knob a smaller hit region than its rectangle.
Neither measurement nor rendering may change the tree.

#### Mounting a settings menu

The application defines `Heading`, `VolumeControl` and `DeviceSelector`.
It keeps a handle to Volume because it needs to update that control when
headphones connect. The selector takes Volume's old position. Setting the
normalized volume to 0.75 changes only the painted fill, so the control
can reuse its measured size.

```rust
use lambda::ui::{
  Column, Invalidation, UiContext, UiError, WidgetHandle,
};

use crate::settings::{DeviceSelector, Heading, VolumeControl};

fn mount_settings(
  ui: &mut UiContext,
  initial_volume: f32,
) -> Result<WidgetHandle<VolumeControl>, UiError> {
  let (_menu, volume) = ui.mount_with(|builder| {
    let volume = builder.create(VolumeControl::new(initial_volume))?;
    let menu = Column::new()
      .with_padding(24.0)
      .with_spacing(12.0)
      .with_child(Heading::new("Audio settings"))
      .with_child(volume.id());

    return Ok((menu, volume));
  })?;

  ui.set_focus(volume.id())?;
  return Ok(volume);
}

fn add_device_selector(
  ui: &mut UiContext,
  volume: WidgetHandle<VolumeControl>,
  selector: DeviceSelector,
) -> Result<WidgetHandle<DeviceSelector>, UiError> {
  let device = ui.insert_before(volume.id(), selector)?;
  ui.update(volume, |control| {
    control.set_value(0.75);
    return Invalidation::Paint;
  })?;

  return Ok(device);
}
```

`UiContext::builder().build()` returns `Result<UiContext, UiError>`.
The operations below return `Result<T, UiError>`. A bounds or layout
query needs mutable access because it can trigger pending layout work.
A callback can borrow a widget only for the duration of the call.

| Operation                                                    | Success value and effect                                                                                                       |
| ------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------ |
| `mount_with(build)`                                          | The closure returns a root description and selected handles. Success yields the typed root handle and the selected handles.    |
| `insert_before(anchor, widget)`, `add_child(parent, widget)` | A typed handle for the inserted widget. An anchor must have a parent.                                                          |
| `move_child(id, parent, index)`, `remove(id)`                | Unit. Move within one context or retire the entire subtree. Index is in the destination after detachment.                      |
| `update(handle, edit)`                                       | Unit. The typed closure returns `Invalidation::Paint` or `Invalidation::Layout`. Use layout for any uncertain size dependency. |
| `set_visible(id, value)`, `set_enabled(id, value)`           | Unit. Update branch eligibility and reconcile interaction state.                                                               |
| `bounds(id)`, `layout_report(id)`                            | Current `Rect` or `LayoutReport`, including desired and assigned sizes, shortfall and excess by axis.                          |
| `set_focus(id)`, `clear_focus()`                             | Unit. Select an eligible widget or clear focus. `focused()` and `hovered()` are infallible `Option<WidgetId>` reads.           |
| `set_viewport(rect, window_scale)`                           | Unit. Set physical origin, drawable extent and scale for a standalone host.                                                    |
| `set_scale_multiplier(value)`, `set_scale_override(option)`  | Unit. Change the multiplier or set or clear the effective scale.                                                               |
| `dispatch_input(&input)`                                     | `InputRoute` with `forward_to_gameplay()`. The input is a Lambda `UiInput` carrying physical input or window state.            |
| `record()`                                                   | A frame borrowing the context's recorded commands until consumed or dropped.                                                   |

`Row::new()` and `Column::new()` accept `with_padding`, `with_spacing`,
`with_overflow`, `with_child` and `with_sized_child(child, size)`.
`with_child` defaults to `Size::Content`. An explicit child descriptor
`Child::new(widget).with_margin(insets)` sets four outside margins.
A uniform padding value applies to all edges. Padding, margin and spacing
default to zero.

Both child methods take `impl Into<Child>`. An owned widget converts to
a description that the builder allocates during the mount. A `WidgetId`
converts to a reference to an entry staged by the same builder. Neither
`Child` nor `WidgetId` implements `Widget`, so the two conversions are
distinct. In the example, the column creates the heading and attaches
the existing Volume entry exactly once.

### Behavior

#### Identity and atomic construction

Each `UiContext` owns one root and a private slot table. An opaque,
copyable `WidgetHandle<T>` provides widget-specific access. Its `id()`
returns a copyable `WidgetId` with the same context, slot and generation.
Neither handle owns the widget. Compare and validate all three fields.
Issue typed handles only after checking the widget type. Moving a node
preserves its identity, descendants and focus. Removing the root leaves
an empty reusable context. Removing any branch expires all its handles.
Retire a slot before its generation can wrap and alias a stale ID.

`mount_with` MUST stage new identities and ordered links privately. Only
the builder can resolve provisional IDs. Check for a single root, exactly
one attachment for each new node, compatible contexts and no cycles.
Publish once, then mark layout dirty. A closure error or invalid child
discards every staged widget and invalidates its IDs, including any copies
that escaped the closure. No partial tree receives input or draws.
Existing state survives. The application owns external side effects.
Separate allocation from attachment internally to permit detached widgets
later without exposing a public detached constructor today.

Discard unbuilt descendants iteratively, including siblings skipped after
an error. If a typed update fails validation or its callback unwinds,
restore the mounted row or column's previous settings and bounds.
Application widgets own recovery for their own state.

Outside dispatch, edits take effect before the call returns. During an
event, handlers call `insert_before`, `add_child`, `move_child`, `remove`,
`set_focus` and `clear_focus` on `PropagationContext`. These methods
queue requests without borrowing `UiContext` again. The queue owns each
new widget. An insertion returns a provisional typed handle that later
requests in the same event can use. The handle becomes live only when
the batch succeeds.

At the end of the event, validate the requests in order against the
prospective tree. Publish it before the next event, even in the same
frame. On failure reject the structural batch as a unit, expire new IDs
and preserve the prior hierarchy. Already executed widget callbacks and
their application side effects cannot be rolled back.

#### Measurement and invalidation

The root fills the supplied logical viewport. Before the first valid
viewport, mounting and keyboard routing are available. Geometry queries
require a viewport. Hidden branches take no space or input and do not
draw. Disabled branches retain layout and drawing but cannot receive
focus or pointer input.

1. Measure visible children within their parent's inner constraints.
   Cache the desired size by live identity, effective constraints and
   revisions of content, fonts, wrapping, sizing and visible children.
   A container sums child requests and decorations along the main axis
   and takes the largest outer cross size plus cross padding.
2. Resolve widths before width-dependent heights. When measuring an
   intrinsically sized parent without a definite main size, use the
   intrinsic request for percentages and flexible children. Resolve the
   percentages once a finite extent is assigned. Never use a parent's
   unresolved percentage to recursively size that same parent.
3. Arrange children left to right or top to bottom in insertion order.
   Stretch each cross size to the inner span less its margins, floored
   at zero. When the assigned width changes wrapping, remeasure at that
   width before computing dependent heights. For a given layout pass,
   reuse identical requests and never feed a constrained height back
   into the width calculation.
4. Commit bounds, the layout report and effective clips together. Drawing,
   hover and hit testing MUST use this same geometry. A second query with
   no changes reuses the result.

A structural or size-affecting change invalidates the changed branch and
dependent ancestors. Recompute affected sibling positions as needed.
Coalesce edits until a bounds request, report, hit test, hover update
or draw needs fresh geometry. A position-only move with unchanged
constraints reuses measurements. A color-only update MUST reuse layout
and shaped text. Event handlers signal changes through
`PropagationContext::invalidate`. Use `Layout` when size could change.
Merge multiple requests for one widget with `Layout` taking precedence
over `Paint`. Observing an event alone leaves geometry valid.
Bound per-node cache storage and release it on removal.

#### Sizing and overflow

Start with the assigned main extent. Subtract both padding edges, both
main margins of every visible child and one gap between adjacent visible
children. Margins add and never collapse. Let `A` be the remaining extent
clamped to zero. Keep the original decoration total for overflow reporting.

| Size         | Main-axis rule                                                                    |
| ------------ | --------------------------------------------------------------------------------- |
| `Fixed(n)`   | Reserve exactly `n` logical pixels, even under pressure.                          |
| `Percent(p)` | Request `p × A` with `p` in `[0, 1]`, before subtracting fixed children.          |
| `Content`    | Request the measured extent, including wrapping at the assigned width for height. |
| `Grow(w)`    | Divide positive remaining space by weight, with `w > 0`.                          |

Reserve fixed sizes and compute fresh percentage and content requests.
Grow children split the surplus in proportion to their weights and
shrink to zero as it disappears. Without grow children, leave unused
space at the trailing edge. If a deficit remains, reduce all percentage
targets first, then content. Within either class, multiply requests by
`max(0, total - deficit) / total` when the class total is positive.
Skip a zero total. Carry any remaining deficit to the next class.
For example, content requests of 90 and 30 share 100 as 75 and 25.
Keep fractional logical edges and never assign a negative extent.

For a row with 300 logical pixels available, an 80-pixel icon, a 50%
preview, a label requesting 100 and a spacer, the target is 150. The
spacer receives zero, the preview receives 120 and the label retains
100. On resize, recompute the target from `A`. At 400 it returns to 200
and the spacer gets 20.

**Report three different quantities.** Record a missed percentage target
as the positive difference between target and allocation. For content,
record the positive difference between measured need and allocation.
For each container, report the positive excess of its arranged outer
child extents including decorations over its assigned span. Compute each
axis separately. Do not add child shortfalls to container overflow.
Refresh reports on demand, including clearing deficits when space returns.

A column with no decorations, a description requesting 132, one grow
spacer and a 48-pixel footer illustrates the distinction. Width is held
constant. All entries are logical pixels.

| Height | Description | Spacer | Footer | Content shortfall | Overflow |
| -----: | ----------: | -----: | -----: | ----------------: | -------: |
|    200 |         132 |     20 |     48 |                 0 |        0 |
|    180 |         132 |      0 |     48 |                 0 |        0 |
|    160 |         112 |      0 |     48 |                20 |        0 |
|     40 |           0 |      0 |     48 |               132 |        8 |

#### Scaling, clipping and picking

`ApplicationRuntime` MUST read the initial window scale and observe later
changes before dispatch or drawing. The current runtime ignores scale
changes. A manual host supplies the physical viewport and scale through
`set_viewport`. Apply a pending size and scale together before the next
geometry read. Use the actual drawable extent, even if it differs from
the original logical window request.

- The builder's `with_scale_multiplier` defaults to 1.0. The effective
  scale is `window_scale × multiplier` unless `set_scale_override(Some(s))`
  supplies the entire effective value. Continue tracking both inputs.
  `set_scale_override(None)` resumes their current product. A fixed scale
  fixes the pixel ratio. A fixed logical canvas also needs a viewport.
- Divide the physical viewport extent by the effective scale for layout.
  Draw at `viewport_origin + logical_position × scale`. For input, first
  subtract the physical viewport origin, then divide by the same scale.
  Keep the original [mouse event](../../../crates/lambda-rs/src/events.rs)
  in physical coordinates for gameplay. Reuse logical measurements when
  constraints and metrics remain valid. Refresh scale-dependent clips,
  text projection, rasterization and pointer mapping.
- At 1.5× with a 1.25× multiplier, a 24-unit icon spans 45 physical
  pixels. A pointer 90 pixels from the viewport origin maps to 48.
  Override with 1.0, move to a 2× display, then clear the override.
  The effective scales are 1.875, 1, 1 and 2.5 respectively.
- A zero-area viewport suspends picking and drawing. Preserve the tree.
  Recover on the next nonempty size. If a resize or monitor transition
  invalidates the last cursor sample, clear hover and wait for a valid
  position. An unsampled button MUST NOT activate a widget at a fabricated
  origin. Preserve ownership of previously held inputs.

Bounds are half-open on the right and bottom. `Overflow::Clip` intersects
the inherited clip with the container's bounds for its children.
`Overflow::Visible` passes the inherited clip unchanged. It cannot escape
an ancestor clip. Never resize the arranged child or change the overflow
report when clipping. Traverse children in reverse paint order for picking,
then test their parent. A custom hit test cannot bypass the effective clip.
With visible overflow, a miss on the parent rectangle alone cannot prune
the subtree. An empty effective clip excludes the whole branch.

Intersect clips in logical space. Convert each shared boundary once to
an integer scissor edge using pixel-center coverage, `ceil(edge - 0.5)`
after projection. Clamp to the physical viewport and use the same half-open
physical clip for pointer rejection. Skip empty results. In the 40-pixel
panel above, the footer normally exposes 40 pixels. With visible overflow
and an enclosing clip ending at 44, a pointer at 42 can hit it and one
at 46 cannot. The reported excess stays 8.

#### Input routing and propagation

With `ui-runtime`, `ApplicationRuntimeBuilder::with_ui_context(ui)`
transfers one context to the runtime. Without registration preserve the
existing [event contract](../runtime/component-event-handling.md) and
[input mapping order](../runtime/input-mapping-and-mouse-coordinates.md).
The new layer MUST run once per physical event before the component
dispatch loop, including when `input-mapping` is off.

```rust
use lambda::runtimes::{ApplicationRuntime, ApplicationRuntimeBuilder};
use lambda::ui::UiContext;

// The caller supplies a mounted context and a configured builder.
fn register_ui(
  builder: ApplicationRuntimeBuilder,
  ui: UiContext,
) -> ApplicationRuntime {
  return builder.with_ui_context(ui).build();
}
```

A standalone host owns the context and dispatches the same normalized
events in order. The two paths are alternatives. The host supplies focus,
position, key repeat and modifier changes. Both use this routing decision.

```rust
use lambda::ui::{UiContext, UiError, UiInput};

fn dispatch(
  ui: &mut UiContext,
  input: &UiInput,
  mut forward: impl FnMut(&UiInput),
) -> Result<(), UiError> {
  let route = ui.dispatch_input(input)?;
  if route.forward_to_gameplay() {
    forward(input);
  }
  return Ok(());
}
```

`UiContext::dispatch_input(&mut self, input: &UiInput)` returns
`Result<InputRoute, UiError>`. A host forwards the original input only
when `route.forward_to_gameplay()` returns true.

`UiInput` carries Lambda key and button transitions, pointer movement,
window entry and exit, modifier changes and window focus. Key presses
carry a repeat flag. A modifier change replaces the full Shift, Control,
Alt and Super snapshot. Both hosts use the latest snapshot for the next
event, even without action mapping. Until the first valid pointer sample,
the context stores `None`. A position of `Some((0.0, 0.0))` is a real
sample at the origin. Both hosts discard synthetic key transitions.
Unknown physical keys remain available to the existing raw path and
MUST NOT alias a known key.

1. On pointer movement, resolve the topmost eligible target. Emit a leave
   for the old hovered widget before an enter for the new one, once per
   change. Clear hover on exit or focus loss. Reconcile a stationary
   pointer when changed bounds or clips next resolve. Never call a
   retired widget.
2. Target pointer presses by current hit and keyboard presses by focus.
   Freeze the route. Visit ancestors root to parent in `Capture`, the
   target once in `Target`, then ancestors parent to root in `Bubble`.
   Every callback receives the same immutable `&UiEvent` and a temporary
   mutable `PropagationContext` exposing phase, target, current widget,
   queued edits and focus requests.
3. Start `is_handled()` false. `mark_handled()` is monotonic and
   idempotent. Parent capture can claim an action. The target and later
   handlers MUST still run and should check the flag before acting.
   Default actions run only if unhandled. There is no cancellation.
4. A primary press on a focusable target requests focus and claims the
   press by default. An unclaimed Tab invokes traversal, even when focus
   is empty. Mark it handled when there is an eligible destination.
   Apply queued edits and resolve focus once using the resulting tree.
   Newly generated notifications follow as separate events. Never route
   the next physical input through a half-applied edit.

The final handled state assigns a new press to UI or gameplay. For UI
ownership, skip gameplay mapping and raw component delivery. Otherwise
continue normal subscriptions, mapping and raw delivery. Track each
physical key or button until release. Repeats stay with the owner and
never begin a new mapped press. A UI-owned repeat or release can reach
only the original live, eligible target. Consume it if that target
disappears. Gameplay-owned releases always clear the original gameplay
binding, even if a menu has opened. For motion without a press pair,
use the event's own handled flag.

On window focus loss reset held inputs, modifiers, pending ownership
and hover. Keep valid keyboard focus for return but suspend UI activation
while unfocused. A late release or repeat cannot create a new action.
Window lifecycle messages still reach existing listeners.

#### Focus and keyboard navigation

An eligible widget is live and focusable in a visible, enabled branch.
Keep traversal independent of pixel positions and clipping. Visit a
parent before its children in depth-first sibling order. A nonfocusable
container still contributes eligible descendants.

| Situation                         | Result                                                                                                                                                                       |
| --------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| No focus                          | Tab selects the first eligible entry. Shift+Tab selects the last.                                                                                                            |
| At either end                     | Tab wraps forward. Shift+Tab wraps backward within this context.                                                                                                             |
| Zero or one eligible entry        | Leave focus empty or retain the sole target without duplicate transitions.                                                                                                   |
| Focused widget moves              | Retain its identity and use the new order for subsequent traversal.                                                                                                          |
| Target removed or made ineligible | Honor the last valid explicit request. Otherwise take the next survivor after its former position, then the previous survivor, then clear focus. Never wrap during recovery. |

Validate queued focus requests against the final tree. An explicit clear
is valid. A handler's last valid request takes precedence over the default
click or Tab action. Notify only the final focus change.
Resolve simultaneous removals by searching the pre-edit sequence
for surviving eligible identities. A newly inserted widget cannot inherit
focus by occupying an old slot. Focus changes notify the surviving old
target before the new one. In **Language → Volume → Subtitles → Resolution
→ Fullscreen → VSync**, Tab from VSync goes to Language. Removing focused
VSync selects Fullscreen unless the application redirects focus.

#### Recording and rendering

A widget records into shared storage in its context. `UiRenderContext`
lends the recorder for one callback. `finish()` returns an opaque
`UiDrawList` naming that group in this context and recording pass. It
does not allocate a vector per widget. Accept exactly the group produced
for the current callback. An empty group is valid. Never retain a borrow
of the widget in a frame.

```rust
// Body of a custom settings row's Widget::render method.
let mut draws = context.draw_list();
draws.fill_rect(self.bounds, self.background);
draws.draw_image(&self.speaker_icon, self.icon_bounds);
draws.draw_text(&self.label, self.label_origin);
return draws.finish();
```

- `fill_rect(Rect, [f32; 4])` paints a solid rectangle with finite
  normalized linear red, green, blue and alpha components. Use
  source-over blending and a consistent premultiplied representation
  for composition.
- `draw_image(&Texture, Rect)` maps the entire sampled
  [Lambda texture](../../../crates/lambda-rs/src/render/texture.rs)
  into its destination. Clipping hides pixels without rescaling the image.
  Retain the shared texture allocation through submission.
- `draw_text(&TextLayout, Point)` retains a prepared layout. Use
  [screen text](../rendering/text-rendering.md) at the transformed origin
  and scale. Applications supply fonts. Do not shape unchanged labels
  during recording.

Paint a parent before its children, then visit siblings in insertion
order. Skip fully clipped content. Keep a visible-overflow branch if
its children could still draw. Batch adjacent compatible draws only.
Never reorder translucent layers, labels or texture switches to save a
draw call. Keep each group's range identifiable through preparation.

`UiContext::record(&mut self)` returns `Result<UiFrame<'_>, UiError>`.
The frame borrows the recorder until the caller drops it or passes it
by value to `UiRenderer::append`. Even a failed append releases the borrow
so the caller can correct the input and record again.

With `ui-rendering`, call `renderer.append(frame, render, pass, commands)`
with a mutable `RenderContext` and a mutable `Vec<RenderCommand>`.
The `UiPass` descriptor identifies the active pass by `ResourceId` and
`RenderDestination` and supplies the current `Viewport` and `ScissorRect`.
Validate the pass and destination against the supplied render context
before accessing their resources. The method returns
`Result<(), UiError>`. Append inside the active pass before
`EndRenderPass`. The application owns the pass and presentation. Restore
the incoming clip before returning. Since
[SetScissor replaces the current rectangle](../rendering/viewport-and-scissor.md),
intersect clips in the UI layer and restore each parent clip for siblings.
Rebind required pipeline, buffers, groups and immediates after visible
[DrawText](../../../crates/lambda-rs/src/render/command.rs). Later scene
draws must likewise bind their own state. Prepare a complete group of
commands before publishing it. Keep referenced resources alive until
the renderer no longer needs them. Reset the recorder only after consuming
or dropping the frame. Reuse its capacity across frames.

The proposed automatic integration gives components temporary exclusive
access through two default methods under `ui-runtime`. With a registered
context, call `on_ui_update(&mut self, ui: &mut UiContext)` after each
successful update, returning `Result<(), E>` with a default of `Ok(())`.
For an eligible render callback, call
`on_render_with_ui(&mut self, render: &mut RenderContext, ui: &mut UiContext)`
returning `Vec<RenderCommand>`. Its default delegates to `on_render` once.
One application-selected component places the UI in its pass. The runtime
does not insert an extra presentation or require a render when occluded.
Keep the existing component update order and error handling. In a manual
loop the host calls `record` and appends commands directly.

The component owns error handling inside `on_render_with_ui` because
the callback returns a command vector. If recording or preparation fails,
the component can report the `UiError`, finish the scene pass without
the UI and return the remaining commands. A later frame can retry.

#### Extension points

| Future capability                           | Preserve in the first release                                                                                                                                      |
| ------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Automatic reconciliation and immediate mode | Separate descriptions from live identity. Adapters can match scoped keys and use existing mount, move and remove operations. Repeated layout cannot replay input.  |
| Detached construction                       | Separate context allocation from attachment. Tag provisional entries by construction scope so later externally prepared nodes can survive failed attachment.       |
| Priorities, policies and focus groups       | Separate membership, ordered traversal and boundary behavior. Initially use one group per context, tree order and wrapping. Recovery remains independent.          |
| Selective command caching                   | Keep group boundaries and track changes to paint, bounds, clip, scale and resources. A later cache can replay valid groups in order and evict removed generations. |
| Rounded rectangles, borders and gradients   | Add recorder operations with radii, stroke geometry or retained color stops. Paint alone does not implicitly change layout or picking.                             |
| Nine-slice images                           | Allow one ordered image operation to expand into corners, edges and center sharing a texture and clip.                                                             |
| Custom rendering                            | Keep commands private. A future custom operation must flush incompatible batches, honor the destination and clip, and reestablish UI state before continuing.      |

### Validation and Errors

Return structured `UiError` values with the operation, relevant widget
or child index and offending value or reason. Avoid panics for caller
errors. These validation paths are part of correctness in all builds.

| Failure and enforcement point                                                                                                  | State and recovery                                                                                                                                                                  |
| ------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Context lookup finds a foreign, stale or mistyped handle                                                                       | Return `InvalidHandle` before invoking the closure. Leave the target untouched. Obtain a live handle from the owning context.                                                       |
| Mount or edit validation finds duplicate attachment, an orphan, a cycle, an occupied root or a bad index                       | Return `InvalidTree` identifying the offending edge. Discard the staged edits and retry with corrected links.                                                                       |
| A builder receives negative or nonfinite dimensions, spacing or margins, a percentage outside 0–1 or a nonpositive grow weight | Return `InvalidLayout` at build or edit time. Require finite values, keep prior geometry and reject the edit.                                                                       |
| A widget returns invalid measurements, overflows arithmetic or fails to retain assigned bounds                                 | Report `InvalidGeometry` with the widget and axis. Keep the last complete geometry, mark it stale and block geometry-dependent operations until corrected.                          |
| A missing viewport or invalid scale prevents conversion                                                                        | Return `MissingViewport` or `InvalidScale`. Reject zero, negative, nonfinite and unrepresentable scales or products. Keep prior valid settings. Supply valid metrics and retry.     |
| An ineligible focus request or recursive dispatch reaches the context                                                          | Return `InvalidFocus` or `ReentrantDispatch`. Reject direct requests without changing focus. For an invalid queued override, report it and still recover if its target disappeared. |
| Recording or preparation finds an expired group, invalid color, incompatible texture, pass or resource failure                 | Return `InvalidDraw` with group and cause. Discard incomplete work, preserve earlier caller commands and allow a fresh recording.                                                   |

A failed input dispatch MUST NOT fall through to gameplay as a fresh
unclaimed event. Finish ownership bookkeeping for the release even on
failure. Automatic routing reports through the runtime's existing error
path. Manual routing returns the error to its host.

### Cargo Features

The [UI features](../../features.md#ui-features) are opt-in. Today `ui`
enables `ui-core`, which enables `text-layout`. The table lists the full
first release feature set and its debug and release defaults, in that
order. Only granular features gate implementation code.

| Crate                | Feature              | Status             | Default   | Behavior and cost                                                                                                 |
| -------------------- | -------------------- | ------------------ | --------- | ----------------------------------------------------------------------------------------------------------------- |
| `lambda-rs`          | `ui`                 | New umbrella       | Off / off | Composes `ui-core`, `ui-rendering` and `ui-runtime`. No independent work.                                         |
| `lambda-rs`          | `ui-core`            | New                | Off / off | Enables `text-layout`. Tree, layout, dispatch and recording allocate context storage and perform CPU work on use. |
| `lambda-rs`          | `ui-rendering`       | New                | Off / off | Enables `ui-core` and `text-rendering`. Graphics resources, preparation and GPU work for visible draws.           |
| `lambda-rs`          | `ui-runtime`         | New                | Off / off | Enables `ui-core`. Registration adds scale tracking, dispatch and component access. No action mapping dependency. |
| `lambda-rs`          | `text`               | Existing umbrella  | Off / off | Combines layout, rendering and markup. UI requests only the granular features below. No independent cost.         |
| `lambda-rs`          | `text-layout`        | Existing           | Off / off | Enables platform `text-shaping`. Measures, shapes and retains text on demand.                                     |
| `lambda-rs`          | `text-rendering`     | Existing           | Off / off | Enables layout and platform `text-rasterization`. Prepares glyphs and draws visible text.                         |
| `lambda-rs`          | `input`              | Existing umbrella  | Off / off | Composes `input-mapping` only. No independent cost.                                                               |
| `lambda-rs`          | `input-mapping`      | Existing, optional | Off / off | Maps unclaimed input to component actions. Costs binding storage and event processing.                            |
| `lambda-rs-platform` | `text`               | Existing umbrella  | Off / off | Combines shaping and rasterization. No independent cost.                                                          |
| `lambda-rs-platform` | `text-shaping`       | Existing           | Off / off | Supplies font analysis and glyph shaping for layout. CPU and font data on use.                                    |
| `lambda-rs-platform` | `text-rasterization` | Existing           | Off / off | Supplies glyph masks for rendering. CPU and cache storage on use.                                                 |

No UI feature changes the default build. Without `ui-core` there is no UI
module. Core alone permits the manual path and inspecting recorded output.
Only `ui-rendering` enables translating it into renderer commands.
The existing `text-markup` feature is not required. Test counters belong
in test or benchmark builds and must add no production instrumentation.

### Environment Variables

None.

## Constraints and Rules

Keep live tree mutation, input and recording on the context's owning
thread. A callback cannot retain a mutable reference into the arena.
A generation is never reused while an old handle could alias it. Use
checked size conversions and iterative traversal or a documented,
validated depth limit. Clamp scissors to the drawable area before
conversion to integer extents. Respect existing texture, bind group,
buffer and render-pass limits. No new serialized handle format or public
backend type is introduced.

## Performance Considerations

### Cost model

These are design estimates. For `N` nodes, depth `D`, `V` visited nodes
and `C` recorded commands, expect constant-time checked slot lookup,
`O(D)` propagation after picking and up to `O(N)` picking or traversal.
An append costs amortized constant time in sibling storage. Flag changes
leave that storage intact. An indexed edit copies the affected live list
once per batch and can shift later siblings. Losing eligibility can still
require a traversal of the previous focus order. A removal visits
the subtree and repairs affected links and references. Coalesce those
repairs per edit batch. A fresh layout costs the nodes and child edges
visited across measurement and arrangement passes plus text work.
A width change may invalidate an entire subtree. Painting a frame still
costs `O(V + C)` plus resource preparation. No per-widget replay cache
is assumed.

Retained memory includes slots, ordered links, measurement caches, text,
textures and high-water capacities of command and traversal storage.
Track peak and retained storage separately. Shared handles must not
multiply the accounting for a texture's pixel allocation.

### Deterministic acceptance checks

Use instrumented test widgets, counters at the actual measure, arrange
and shaping entry points, and a dedicated recording storage audit.
Warm the same scene, resolve layout, submit one complete frame and reset
counters. Freeze dimensions, scale, fonts and model inputs except for the
specified change. The following checks MUST pass independently of speed.

| Stimulus                                                       | Required observation                                                                                                           |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| Unchanged second frame and repeated bounds read                | Zero new measure, arrange and shaping calls. Bounds, hit target and draw order agree with the first frame.                     |
| Change only a fill color                                       | Zero new measurements, arrangements or shaping calls. The changed color appears in the next recording.                         |
| Equal or smaller draw stream with sufficient existing capacity | Zero new allocations or reallocations for the recorder's group and command storage. Prior groups never reappear.               |
| Insert a row, update a label twice and query geometry          | No eager layout during the edits. The first dependent read uses the final label. The next unchanged read adds no measurements. |
| Fully clipped branch                                           | No visible draw commands for the branch. Later siblings retain their own clip.                                                 |
| Remove and replace a live control                              | Reject the old ID before mutation. The replacement receives no prior press or cached drawing.                                  |

For a recording-only unit test, prebuild resources and isolate the
operation with the [test allocator](../../../crates/lambda-rs/src/allocation_audit.rs).
It counts allocator operations on the measuring thread, including frees.
Keep widget-owned allocations and renderer submission outside the audit.
Check storage growth directly as well. Do not claim an allocation-free
frame from this narrower check.

### Benchmark protocol

Benchmark reports are required. **Elapsed time does not determine initial
acceptance.** Counts detect redundant work reproducibly but cannot catch
a slower implementation of the same number of operations. Report that
cost separately so reviewers can investigate.

1. Version the fixture and script. Use a visible root row, 99 columns
   and 100 leaves per column for exactly 10,000 nodes. At scale 1 use a
   3168 × 2400 physical viewport, fixed 32 × 24 cells, zero gaps and
   fixed fonts, labels and texture inputs. Use the 50th leaf of the
   50th column as Volume, counting from one. Keep its label unchanged
   when changing its fill.
2. Run independent scenarios for an unchanged frame, one volume change,
   inserting a 24-unit row before Volume, and changing all meter fills.
   Insertion produces 10,001 nodes and clips the last cell in that
   column. Remove the inserted row and resolve baseline layout outside
   each sample. Use the same hit-test positions and event trace across
   comparable runs. Collect construction and cold layout separately.
3. For the proposed baseline, run an optimized build five times in
   separate processes. In each process warm for 30 frames per scenario,
   then capture 300 frames per scenario. Reset counters after warmup.
   Time separate phases for input, layout, recording and preparation.
   Record any layout triggered by a hit test only once. Separate CPU
   submission from GPU completion and presentation waits.
4. Preserve raw samples and report per-run median and nearest-rank 95th
   percentile for each phase, sample counts, allocations, retained bytes,
   commands, draw calls and cache work. For 300 samples the 95th
   percentile is the 285th value in ascending order. Record commit,
   workload version, features, compiler, profile, machine, OS, graphics
   adapter, driver, backend, viewport, scale and presentation settings.
   Distinguish missing measurements from zero. Report skipped scenarios.
5. Before enforcing a budget, pin a reference configuration, reproduce
   the baseline across runs and characterize variation. Review and
   version the scenario, metric, threshold, required sample count and
   confirmation rule together. Invalidate comparisons after a material
   configuration change. No timing threshold or baseline is claimed here.

## Requirements Checklist

Each requirement links to its verification section. Check an item once
the implementation passes the corresponding scenario.

**Widgets and tree edits**

- [ ] The same container can measure and draw different widget types through
  `dyn Widget`. [UI-01a](#public-api-tests)
- [x] A typed handle permits updates only to its widget type.
  [UI-01b](#public-api-tests)
- [x] A failed mount leaves the context unchanged and invalidates every
  provisional ID. [UI-01c](#tree-and-recorder-unit-tests)
- [ ] Moving a live widget preserves its identity and focus.
  [UI-02a](#public-api-tests)
- [x] A removed widget's handles cannot access a replacement or a widget in
  another context. [UI-02b](#tree-and-recorder-unit-tests)
- [ ] Edits requested by a handler take effect between events.
  [UI-02c](#runtime-tests)
- [x] An invalid structural edit rejects the whole batch.
  [UI-02d](#tree-and-recorder-unit-tests)

**Layout and geometry**

- [ ] Rows and columns place children in order and divide spare space by grow
  weight. [UI-03a](#layout-unit-tests)
- [ ] Flexible space shrinks before percentage targets, then content, while
  fixed sizes stay exact. [UI-03b](#layout-unit-tests)
- [ ] Children in the same shrinking class share the deficit in proportion to
  their requests. [UI-03c](#layout-unit-tests)
- [ ] A label's height reflects its final wrapping width.
  [UI-03d](#layout-unit-tests)
- [ ] Invalid layout inputs fail before an edit can replace valid geometry.
  [UI-03e](#layout-unit-tests)
- [ ] Layout reports distinguish missed percentages, content shortfalls and
  container overflow. [UI-04a](#layout-unit-tests)
- [ ] Painting and picking honor the same ancestor clip when a child
  overflows. [UI-04b](#rendering-tests)
- [ ] The topmost eligible hit wins within the effective clip.
  [UI-04c](#public-api-tests)
- [ ] The effective scale and viewport origin agree for input, layout and
  drawing. [UI-05a](#rendering-tests)
- [ ] A fixed override survives display changes. Clearing it restores the
  current scale and multiplier. [UI-05b](#runtime-tests)
- [ ] Unavailable or invalid viewport metrics cannot produce a spurious hit.
  [UI-05c](#runtime-tests)

**Events and focus**

- [ ] Hover changes once when the target changes, even under a stationary
  pointer. [UI-06a](#runtime-tests)
- [ ] A parent can handle an event during capture while every handler on the
  route still observes it. [UI-06b](#runtime-tests)
- [ ] Recursive dispatch fails without replacing the active route.
  [UI-06c](#tree-and-recorder-unit-tests)
- [ ] A primary click focuses an eligible widget and subsequent keys target
  it. [UI-07a](#public-api-tests)
- [ ] Tab and Shift+Tab wrap in opposite directions through eligible widgets
  in tree order. [UI-07b](#reference-model-tests)
- [ ] Focus recovery honors a valid override and otherwise searches forward,
  then backward without wrapping. [UI-07c](#reference-model-tests)
- [ ] UI-owned input never reaches mapped actions or raw gameplay callbacks.
  [UI-08a](#runtime-tests)
- [ ] A gameplay release clears its binding even when a menu opens after the
  press. [UI-08b](#runtime-tests)
- [ ] Window focus loss clears held input and prevents late repeats or
  releases from starting actions. [UI-08c](#runtime-tests)
- [ ] Runtime and manual dispatch agree on recipients, ownership and focus.
  [UI-08d](#reference-model-tests)

**Rendering and performance**

- [ ] The recorder preserves the order of a widget's rectangles, images and
  text. [UI-09a](#tree-and-recorder-unit-tests)
- [ ] Texture changes and text draws preserve the intended image and clip.
  [UI-09b](#rendering-tests)
- [ ] A failed preparation preserves caller commands and allows a clean retry.
  [UI-09c](#rendering-tests)
- [ ] An unchanged frame or a color edit reuses measurements, layout and
  shaped text. [UI-10a](#performance-checks)
- [ ] Several edits before a bounds query share one layout pass.
  [UI-10b](#performance-checks)
- [ ] Recording within existing capacity reuses group and command storage.
  [UI-10c](#performance-checks)
- [ ] Each benchmark report preserves the samples and configuration needed to
  reproduce it. [UI-10d](#performance-checks)

**Integration and compatibility**

- [ ] Each UI feature exposes its documented API without changing the default
  build. [UI-11a](#build-matrix)
- [ ] An application that registers no UI retains its existing callbacks and
  mapped input order. [UI-11b](#runtime-tests)
- [ ] The documented settings example builds and runs with the published
  feature selection. [UI-11c](#native-verification)

## Verification and Testing

### Automated scenarios

#### Public API tests

Register the UI cases in
[the integration suite](../../../crates/lambda-rs/tests/integration.rs). Use
the exported API and application-defined widgets so these checks exercise the
same calls as the settings menu.

- **A mixed column (UI-01a).** Mount a heading and a slider. Visit both
  through `&dyn Widget`. Check each measured extent, its assigned bounds and
  the order of the two draw groups.
- **Typed updates (UI-01b).** Update Volume through
  `WidgetHandle<VolumeControl>`. In a compile-fail test, pass the heading
  handle to a function that requires the slider handle. The valid call changes
  Volume and the second fails type checking.
- **Moving Volume (UI-02a).** Move the focused slider to a second column and
  remove the first. The original handle still updates the slider and its ID
  remains focused. The [public tree tests](../../../crates/lambda-rs/tests/ui_public/tree.rs)
  cover the handle and value. Focus verification follows input dispatch.
- **Overlapping controls (UI-04c).** Overlap a knob and a rectangle. Check the
  left and top edges, then the exclusive right and bottom edges. A point
  inside the knob's bounds but outside its circular hit region reaches the
  lower rectangle. An ancestor clip excludes both.
- **Keyboard target (UI-07a).** Click Volume, move the pointer over Apply and
  press an arrow. Only Volume changes. A disabled widget cannot take focus by
  click or through `set_focus`. The latter returns `InvalidFocus`.

#### Tree and recorder unit tests

Unit tests can inspect the private slot table and recording storage. Exercise
failures that an application cannot construct through the safe public API.

- **Failed construction (UI-01c).** Fail the closure after creating Volume.
  Repeat with a duplicate child, a foreign child and an unattached node. Check
  the original live count and focus. A fresh mount succeeds, and the saved
  provisional IDs still fail. See the [builder tests](../../../crates/lambda-rs/src/ui/builder.rs)
  and [public mount tests](../../../crates/lambda-rs/tests/ui_public/mount.rs).
- **Slot reuse (UI-02b).** Remove a subtree, reuse its slots and try the old
  IDs and typed handles. Also try a matching slot in a second context. Expect
  `InvalidHandle` before the edit closure runs. Force the final generation and
  check that the slot retires. See the [arena tests](../../../crates/lambda-rs/src/ui/arena/tests.rs)
  and [subtree tests](../../../crates/lambda-rs/src/ui/edits.rs).
- **Atomic edits (UI-02d).** Queue a valid move followed by a cycle or an
  invalid index. Expect `InvalidTree`, unchanged links and no live provisional
  IDs. Retry the valid move alone and check its new parent. See the
  [ordered edit tests](../../../crates/lambda-rs/src/ui/edits.rs).
- **Reentrant dispatch (UI-06c).** Dispatch from a callback. Expect
  `ReentrantDispatch`, one completion of the original route and a fresh flag
  on the next physical event.
- **Draw groups (UI-09a).** Record the settings row, an empty widget and a
  translucent overlay. Inspect group ranges and command order. A group from a
  previous recording or another context must produce `InvalidDraw`.

#### Layout unit tests

Use fixed measurements unless a test needs text wrapping. Check positions as
well as sizes. An incorrect margin can shift every following child without
changing any of their sizes.

- **Space distribution (UI-03a).** Use 140 units on the main axis. Set padding
  and spacing to 5. Give only the middle child 5-unit leading and trailing
  margins. With a fixed 20 and grow weights 1 and 2, expect starts of 5, 35
  and 75 and sizes of 20, 30 and 60. Repeat vertically.
- **A narrowing row (UI-03b).** Use the 80-unit icon, 50% preview, 100-unit
  label and spacer from [Sizing and overflow](#sizing-and-overflow). At widths
  400, 300 and 160 the preview receives 200, 120 and 0. The label receives
  100, 100 and 80. Expand to 400 and verify the spacer regains 20.
- **Two siblings (UI-03c).** Fit content requests of 90 and 30 into 100 units.
  Expect 75 and 25 even after reversing their order. Repeat with 75% and 25%
  targets in a 120-unit row with a fixed 20-unit sibling.
- **Wrapping (UI-03d).** Narrow a nested label until it wraps onto three
  20-unit lines. Compare its height with an independent text layout at the
  assigned width. The next row starts after 60 units of text.
- **Invalid geometry (UI-03e).** Try negative margins, zero grow weight, a
  percentage above one and a nonfinite size. Expect `InvalidLayout`. Make a
  widget return a negative extent and expect `InvalidGeometry` with the
  offending axis. Correct the input and query bounds again.
- **Independent deficits (UI-04a).** At width 300 the preview misses its
  target by 30 with no content loss. In the
  [footer example](#sizing-and-overflow), height 160 yields 20 short and zero
  overflow. Height 40 yields 132 short and 8 overflow. At 200 both return to
  zero.

#### Runtime tests

Drive the
[application runtime](../../../crates/lambda-rs/src/runtimes/application.rs)
with a component that logs raw callbacks and, when available, mapped
transitions. Keep the press and release in the same frame, then repeat with an
update between them.

- **Two inputs in one frame (UI-02c).** Queue a move during capture. Record
  the ancestors visited during bubbling. They belong to the original route.
  Send a second input before redraw and verify that it follows the new branch.
- **Moving between displays (UI-05b).** Set a 1× override and a 1.25×
  multiplier. Move from 1.5× to 2×, then clear the override. A 24-unit icon
  stays 24 pixels wide during the move and grows to 60 afterward. Hit-test
  before drawing. Repeat with a manual host.
- **Viewport changes (UI-05c).** Query bounds before supplying a viewport and
  expect `MissingViewport`. Reject zero, negative, nonfinite and overflowing
  scale values with `InvalidScale` and keep the last usable scale. Resize to
  zero, restore the window and verify that an invalidated cursor sample cannot
  activate the control at the origin.
- **Hover transitions (UI-06a).** Move from Volume to Apply and repeat the
  move. Expect one leave followed by one enter. Insert a row under the
  stationary pointer, resolve bounds and check the new target. Leaving the
  window clears hover.
- **Parent interception (UI-06b).** Have the root claim a press twice. Log
  phase, target, event data and handled state at every handler. Expect root
  capture, panel capture, target, panel bubble and root bubble. All later
  handlers see the same data and a set flag. The default action does not run.
- **Closing a menu (UI-08a).** Bind the primary button to a gameplay action.
  Close the menu on press and remove the target before release. Neither
  transition reaches gameplay or the replacement. Replay without mapping and
  verify the raw listener still receives neither transition.
- **Opening a menu (UI-08b).** Press a movement key in gameplay, open the menu
  and release the key. The mapped action clears before the raw release
  callback. No menu item activates.
- **Losing focus (UI-08c).** Hold a button and Shift, blur the window, restore
  focus and send a repeat and a late release. Check that held state and hover
  cleared, no action fired and a fresh Tab moves forward.
- **Existing components (UI-11b).** Run a component unchanged with and without
  `ui-runtime`. Without registration, compare mapping, raw input, update and
  render logs. Register a context and check that the default UI render
  callback delegates once per eligible frame. An occluded surface still skips
  rendering.

#### Reference model tests

Follow the [input tests](../../../crates/lambda-rs/tests/input_public/mod.rs)
and compare short sequences against an independent model. Model the menu as an
ordered list of eligible identities plus a table of held controls. Compare
focus and input ownership after each event. The model must not call the UI
traversal or routing code.

- **Skipping controls (UI-07b).** Starting at VSync, Tab reaches Language and
  Shift+Tab returns to VSync. Hide Language and disable Subtitles. Compare
  both directions with the model after a reorder. Repeat with no focus, one
  eligible widget and none.
- **Removing the target (UI-07c).** Remove focused Volume and expect
  Subtitles. Removing focused VSync selects Fullscreen. Repeat that removal
  with an explicit request for Language and verify it wins. If the same
  batch removes Language too, expect `InvalidFocus` and a single move to
  Fullscreen.
- **Routing parity (UI-08d).** Replay the menu and focus-loss sequences from
  [Runtime tests](#runtime-tests) through both entry points. Include an
  unclaimed click, a handled key and a dispatch failure. Compare the recipient
  logs and final state. An unclaimed input reaches gameplay once and a failed
  dispatch never starts a gameplay action.

#### Rendering tests

Use a contrasting background and read pixels back from an offscreen target, as
in the
[text rendering tests](../../../crates/lambda-rs/src/render/text/batch/tests.rs).
Compare each sampled pixel with a pointer hit at its center on an opaque,
interactive test widget.

- **Nested clips (UI-04b).** Align the footer and both panels at y = 0. With
  the default 40-unit clip neither 42 nor 46 reaches the footer. Set the inner
  panel to `Overflow::Visible` under a 44-unit clip. At scale 1, row 42 now
  shows the footer and accepts a hit. Row 46 remains clipped.
- **A scaled viewport (UI-05a).** Place the viewport's left edge at physical
  x = 10. With a 1.5× display and a 1.25× multiplier, a 24-unit icon spans
  45 pixels. A pointer at x = 100 maps to logical x = 48. Check adjacent
  clips at a fractional edge for gaps or overlap.
- **Drawing after text (UI-09b).** Draw an icon with a red left half and a
  blue right half. Clip it at the midpoint. Draw text, then a sibling using a
  different texture. Release the widget's texture handle before submission.
  The visible half must be red throughout. The sibling must reach the parent
  clip, even beyond the text clip.
- **A rejected draw (UI-09c).** Start with a scene command list. Prepare a UI
  frame with an incompatible texture. Expect `InvalidDraw` and an unchanged
  list. Substitute a compatible texture and verify exactly one copy of the UI
  on retry.

#### Performance checks

Run the work counts in instrumented unit tests and the timing scenarios in an
optimized benchmark. Keep the allocation audit out of the timing runs.

- **Warm redraws (UI-10a).** Reset the counters after warmup. Run the
  unchanged and color-only cases from the
  [work counts](#deterministic-acceptance-checks) separately. Require zero
  calls to all three stages in each case and confirm the new fill appears.
- **Deferred work (UI-10b).** Insert a row and change a label twice before
  reading bounds. Expect no earlier layout and no measurement of the
  intermediate label. The first read sees the final geometry and a second read
  does no more work.
- **Recorder allocations (UI-10c).** Record the same stream, a smaller stream
  and an empty frame. Check that neither buffer grows or reallocates. Fully
  clipped widgets produce no visible draws and no old command appears in the
  next frame.
- **Benchmark report (UI-10d).** Repeat the
  [benchmark protocol](#benchmark-protocol) on the same machine. Check the
  starting node count for each sample, separate cold runs from warm runs and
  recompute each percentile from the raw data. Timing differences alone do not
  fail acceptance.

### Build matrix

**Feature isolation (UI-11a).** Compare each build with the
[feature table](#cargo-features). Core alone supports manual dispatch
and recording. Rendering adds command translation. Runtime registration
works with action mapping disabled. The default build has no UI module.

The UI features, example and benchmark below are proposed targets.
Run these checks as the corresponding targets become available.

```sh
cargo test --locked -p lambda-rs
cargo test --locked -p lambda-rs --no-default-features --features with-wgpu
cargo test --locked -p lambda-rs --features ui-core
cargo test --locked -p lambda-rs --features ui-rendering
cargo test --locked -p lambda-rs --features ui-runtime
cargo test --locked -p lambda-rs --features ui-runtime,input-mapping
cargo test --locked -p lambda-rs --features ui
cargo test --locked -p lambda-rs --features ui,input,text
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test --locked -p lambda-rs --lib \
  --features ui
cargo test --locked -p lambda-rs --release --features ui
cargo test --locked --workspace
cargo bench --locked -p lambda-rs --features ui --bench ui_framework
```

Use `cargo tree -e features` with the same selection to check transitive
dependencies. Verify that `ui-runtime` alone leaves `input-mapping` off.
The [CI selector](../../../scripts/testing/ci_features.py) discovers features
from Cargo metadata. A full build can hide a missing dependency in an
isolated build. Check the individual selections in addition to the
[compile](../../../.github/workflows/compile_lambda_rs.yml) and
[coverage](../../../.github/workflows/coverage.yml) jobs.

Run the GPU unit tests on a machine with a graphics adapter. Setting
[`LAMBDA_REQUIRE_GPU_ADAPTER=1`](../../environment-variables.md#rendering-and-gpu-testing)
makes the shared helper fail if it cannot initialize an adapter. Without
it, a test may return early. Record the adapter, feature selection, test
counts and skips. A skipped readback leaves pixel correctness unverified.

### Native verification

**Settings menu (UI-11c).** Build the application-defined controls with
the documented feature selection. Use a desktop graphics adapter, a test
font and a speaker texture. The example needs a simulated device toggle
so the same insertion can be repeated without connecting hardware.

```sh
cargo run -p lambda-rs --features ui,input-mapping --example ui_settings
```

1. Focus Volume and toggle the device on. The selector appears above
   Volume. The next arrow key still changes the volume. Clicking the
   selector focuses it at the slider's former position.
2. Walk both Tab boundaries. Remove focused VSync and check that focus
   returns to Fullscreen. Click Close over a gameplay target. Neither
   pressing nor releasing the button should activate that target.
3. Resize the example panel to 160 and then 40 logical pixels. Compare
   the [footer measurements](#sizing-and-overflow) with the visible
   controls. Check that a clipped icon receives no hits in its hidden
   portion.
4. Move the window between displays with different scales. Repeat with
   a fixed override, then clear it. At each step, click the visible
   control and check the result against [the scale example](#scaling-clipping-and-picking).

Record the operating system, graphics adapter, display scales and
results. If only one display is available, leave the native transition
open. Simulated events can exercise the conversion but cannot establish
that the window system delivered the change.

## Compatibility and Migration

The `ui-core` error `UiError::InvalidTree` now includes the widget
`identity` and an optional child `index`. Callers matching just the
operation and reason can use `InvalidTree { operation, reason, .. }`.

`UiError::InvalidLayout` adds `operation`, `identity` and `index`.
An `attach` failure identifies the immediate parent and zero-based
child index. An `update` failure identifies the edited container.
`create` and standalone `validate` failures have no identity or index.
Match `InvalidLayout { field, value, .. }` to ignore location or call
`UiError::invalid_layout(field, value)` to construct a standalone error.

Existing applications keep their component callbacks and input order
without any changes. To adopt the UI, enable `ui` and mount the widget
tree. Register the context with the runtime or dispatch input directly
from the application's event loop. Registering the context gives the UI
first access to each input, so components should no longer forward those
events themselves.

The issue examples describe proposed interfaces. In the shared tree,
containers store ordered child IDs and `UiContext` owns the widgets.
Each widget returns a group in the shared recorder. The renderer
translates those groups into the existing `RenderCommand` stream.

## Changelog

- 2026-12-30 (v0.1.7) — Document cleanup, rollback, edit costs and the
  location of invalid child settings.
- 2026-12-30 (v0.1.6) — Record tree edits, slot reuse and rollback tests.
- 2026-12-30 (v0.1.5) — Record atomic mounting and failed construction tests.
- 2026-12-27 (v0.1.4) — Keep checklist links focused on verification scenarios.
- 2026-12-27 (v0.1.3) — Link the single-root API and typed handle tests.
- 2026-12-27 (v0.1.2) — Specify child conversions, queued edits, manual
  input state and the lifetime of a recorded frame.
- 2026-12-27 (v0.1.1) — Clarify widget responsibilities and give each
  requirement an independent verification scenario.
- 2026-12-26 (v0.1.0) — Initial draft covering #148, #149 and #155.
