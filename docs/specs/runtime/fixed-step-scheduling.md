---
title: "Fixed-Step Scheduling"
document_id: "runtime-fixed-step-scheduling-2026-12-30"
status: "draft"
created: "2026-12-30T02:08:48Z"
last_updated: "2026-12-31T23:33:26Z"
version: "0.2.3"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "cc7f486287f1f80a433f7b74f7f337a29b313602"
owners: ["lambda-sh"]
reviewers: ["engine", "physics"]
tags: ["spec", "runtime", "physics", "timing"]
---

# Fixed-Step Scheduling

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
- [Compatibility and Migration](#compatibility-and-migration)
- [Changelog](#changelog)

## Summary

A long frame can make the next frame slow as well. At 20 ms per tick,
a 205 ms stall leaves ten physics steps due. If the game runs all ten
before drawing, the player waits even longer to see the next frame.

The [scheduler](../../../crates/lambda-rs/src/time/mod.rs) in `lambda-rs` limits each clock to four ticks per
advance by default. In this example the world advances 80 ms, the clock
reports 120 ms dropped and the remaining 5 ms counts toward the next
tick. The caller chooses the interval. The limit bounds how many times
the application runs its callback. The cost of each call still determines
how long the player waits.

## Scope

All four physics demos need the same decision about how much work to do
after a stall. A reusable clock gives them a common policy while leaving
input, forces, collision handling and rendering in their existing order.
A report shows how much time the clock consumed, kept and discarded.

Applications can run a clock directly without a window. The runtime
also offers fixed updates to every component. Only a component that
returns a clock participates. This lets an editor panel, a game and a
simulation with a different tick rate share one application.

Manual world stepping and existing event loop policies remain available.
New wakeups, worker threads, global scheduling groups, render
interpolation, rollback and a 3D solver fall outside this design.

## Terminology

The runtime traverses the component stack once per **frame**. One pass can
yield zero or more presentations. An **advance** applies to a single clock.
It adds elapsed time and dispatches due work.

A **tick** gives the application one fixed interval. A **substep** lets the
solver divide a world step for stability without consuming another tick.
This distinction keeps numerical integration separate from gameplay timing.

Pending time has two parts. **Backlog** represents complete ticks the
application chose to keep. The **remainder** is the fraction that has yet to
form a tick.

## Architecture Overview

The [frame loop](../../../crates/lambda-rs/src/runtimes/application/mod.rs) already supplies one measured `Duration` to every
component in order. The original demo loops converted it to `f32` and
subtracted timesteps without a limit. Longer waits required more work. At a large enough magnitude, rounding can erase the subtraction
entirely.

Integer division gives the number of ticks due in one operation. The
scheduler can apply the limit before starting any callbacks.

```text
elapsed Duration
  +-- manual caller -> scheduler -> caller's tick
  +-- ApplicationRuntime
        +-- ordinary component -> update -> optional draw
        +-- A update -> clock A -> ticks -> report -> optional draw
        +-- B update -> clock B -> ticks -> report -> optional draw
        +-- clear mapped input edges once
```

The timing decision needs only elapsed time and a fallible callback. Keeping
worlds, windows, input state and platform handles outside the scheduler lets
either a manual caller or the runtime drive it. Each clock has one driver.

That boundary also defines where gameplay belongs. A ball can land on tick
one and launch on tick two if the same component reads the collision and
queues the impulse. A separate component would run too late. Several worlds
can share the callback if they use the same interval.

The [2D world contract](../physics/physics-world-2d.md#behavior) assigns one configured interval to each
`PhysicsWorld2D::step()`. The [world](../../../crates/lambda-rs/src/physics/mod.rs) owns substeps, event queuing and
force cleanup. The [platform solver](../../../crates/lambda-rs-platform/src/physics/rapier2d/simulation.rs) already integrates one substep.
Keeping the scheduling decision above both layers leaves the
`lambda-rs-platform` API unchanged. A future world such as the one in the
[3D world proposal](https://github.com/lambda-sh/lambda/issues/124) could use the same callback without a common physics
trait or a dependency on 2D physics.

**Choosing the update path.** A build can contain an editor panel and
two simulations. A Cargo setting cannot express which instances need
fixed ticks. The runtime makes that choice once, after attachment, when
each component can read its configured world interval.

For a component that supplies a clock, a [private adapter](../../../crates/lambda-rs/src/runtimes/application/fixed_step.rs) owns the clock
and the original component. Both can be borrowed separately during a
tick. The adapter runs the fixed work inside the existing update call.
It preserves the component's stack index, event subscriptions, mapped
input, rendering and teardown. An ordinary component stays in its
original slot with its original update method, even in a mixed stack.

## Design

### API Surface

Two defaults for the tick rate could disagree. The caller MUST supply
an explicit interval when constructing a scheduler. For a physics world,
the full world timestep determines that interval.

`lambda-rs` MUST expose the following API in `lambda::time` in every
build, including `--no-default-features`. All time values use
`std::time::Duration`. Creating or advancing a clock requires no other
Lambda subsystem.

| Type or method                                                    | Contract                                                                                                             |
| ----------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `FixedStepSchedulerBuilder::new(interval: Duration) -> Self`      | Start with four ticks per advance and `TickRetention::Discard`.                                                      |
| `with_max_ticks_per_update(self, limit: u32) -> Self`             | Replace the positive tick limit.                                                                                     |
| `with_retention(self, policy: TickRetention) -> Self`             | Replace the policy for excess whole ticks.                                                                           |
| `build(self) -> Result<FixedStepScheduler, FixedStepConfigError>` | Validate the final settings and start with no pending time.                                                          |
| `FixedStepScheduler::interval(&self) -> Duration`                 | Return the immutable interval passed to each callback.                                                               |
| `TickRetention`                                                   | `Discard`, `KeepUpTo(u32)` in whole ticks, or `KeepAll`.                                                             |
| `FixedStepReport`                                                 | Public fields `started: u32`, `completed: u32`, `retained: Duration`, `remainder: Duration` and `dropped: Duration`. |

`FixedStepScheduler::advance` is synchronous. The driver borrows the
scheduler mutably for the duration of the call. The callback may borrow
application state separately. Each invocation MUST receive the configured
interval, including successive invocations within one frame.

```rust
/// Advance one clock and report how the elapsed time was used.
///
/// # Arguments
/// - `elapsed` - Time since the previous advance, possibly zero.
/// - `tick` - Fallible operation called once per started interval.
///
/// # Returns
/// A report covering the calls and the remaining or discarded time.
///
/// # Errors
/// Reports time overflow or the first failed callback and its report.
pub fn advance<E>(
  &mut self,
  elapsed: Duration,
  tick: impl FnMut(Duration) -> Result<(), E>,
) -> Result<FixedStepReport, FixedStepError<E>>;
```

**Manual invocation.** The [headless example](../../../crates/lambda-rs/examples/fixed_step.rs) uses `physics-2d` for the world.
It sets the world interval to 20 ms explicitly and retains the clock
across updates. A successful advance returns a report even if no
callback runs.

```rust
use std::{
  convert::Infallible,
  error::Error,
  time::Duration,
};

use lambda::{
  physics::PhysicsWorld2DBuilder,
  time::FixedStepSchedulerBuilder,
};

/// Drive one headless world through a stall and a short update.
///
/// # Returns
/// Success after both advances and their reports.
///
/// # Errors
/// Returns a configuration, time conversion or scheduling error.
fn main() -> Result<(), Box<dyn Error>> {
  let mut world = PhysicsWorld2DBuilder::new()
    .with_timestep_seconds(0.020)
    .build()?;
  let interval = Duration::try_from_secs_f32(world.timestep_seconds())?;
  let mut scheduler = FixedStepSchedulerBuilder::new(interval).build()?;

  for elapsed in [Duration::from_millis(205), Duration::from_millis(15)] {
    let report = scheduler.advance(elapsed, |_| {
      world.step();
      return Ok::<(), Infallible>(());
    })?;

    println!("{} ticks, {:?} dropped", report.completed, report.dropped);
  }

  return Ok(());
}
```

**Runtime interface.** Every build MUST expose these default methods on
[`Component<R, E>`](../../../crates/lambda-rs/src/component.rs).
Register both ordinary and scheduled components with
`ApplicationRuntimeBuilder::with_component`. Only returning
`Ok(Some(clock))` opts that instance in. Overriding `on_fixed_update`
alone MUST NOT schedule a tick. The methods MUST preserve trait objects
and the existing bounds on `R` and `E`.

| Method                                                                        | Default and responsibility                                                          |
| ----------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| `create_fixed_step_scheduler(&self) -> Result<Option<FixedStepScheduler>, E>` | `Ok(None)` opts out. Return `Ok(Some(clock))` to transfer one clock to the runtime. |
| `on_fixed_update(&mut self, interval: Duration) -> Result<(), E>`             | `Ok(())`. Run one tick of gameplay and simulation.                                  |
| `on_fixed_step_report(&mut self, report: FixedStepReport)`                    | No action. Observe one successful advance, including zero ticks.                    |

The [collision demo](../../../demos/physics/src/bin/physics_collision_events_2d.rs)
uses the [shared demo helper](../../../demos/physics/src/lib.rs) to convert
the world timestep once. Its ordinary update leaves simulation to the
fixed callback. Each completed step drains events before another can start.

```rust
/// Request one clock after the world has been attached.
///
/// # Returns
/// A clock that schedules one full world step per tick.
///
/// # Errors
/// Reports an invalid or unrepresentable world timestep.
fn create_fixed_step_scheduler(
  &self,
) -> Result<Option<lambda::time::FixedStepScheduler>, String> {
  return lambda_demos_physics::fixed_step_scheduler(
    self.physics_world.timestep_seconds(),
  )
  .map(Some);
}

/// Leave simulation work to the fixed callback.
///
/// # Arguments
/// - _last_frame - Elapsed time since the previous frame.
///
/// # Returns
/// Success so the runtime can advance the clock.
///
/// # Errors
/// Never fails.
fn on_update(
  &mut self,
  _last_frame: &std::time::Duration,
) -> Result<ComponentResult, String> {
  return Ok(ComponentResult::Success);
}

/// Apply one launch and drain transitions for this tick.
///
/// # Arguments
/// - `_interval` - Rounded clock interval for one full world step.
///
/// # Returns
/// Success after one simulation step.
///
/// # Errors
/// Reports a failed velocity change or launch impulse.
fn on_fixed_update(
  &mut self,
  _interval: std::time::Duration,
) -> Result<(), String> {
  return self.advance_step();
}
```

### Behavior

**Counting due ticks.** Before invoking any callback, the scheduler
MUST add retained time, the previous remainder and `elapsed` using
checked integer arithmetic.
Dividing once by the interval keeps this calculation independent of the
length of the stall. With a 1 ns tick, the quotient can exceed
`u64::MAX`. The `u128` nanosecond count from `Duration::as_nanos()`
preserves the full quotient until the scheduler applies its limit.

1. A callback can change the world before returning an error. Charge one
   interval and increment `started` immediately before each invocation.
   Increment `completed` only on success. Run the smaller of the due count
   and the limit, stopping at the first failure.
2. Only unstarted whole intervals remain eligible for retention. `Discard`
   keeps none, `KeepUpTo(n)` keeps at most `n` and `KeepAll` keeps all of
   them. Zero is a valid cap. Every discarded interval contributes to
   `dropped`.
3. Committing the backlog and remainder before returning makes them
   available to the next advance, even with zero new elapsed time. That
   advance has the usual limit. Retention MUST NOT cause another advance on
   its own.

**Accounting for failures.** A failed callback may have moved the world.
Counting every started tick accounts for that time. Every report MUST
satisfy the following identity. Both `retained` and `dropped` are whole
multiples of the interval. The remainder is strictly smaller.

```text
previous retained + previous remainder + elapsed
  = started * interval + retained + remainder + dropped
```

**Choosing a retention policy.** Discarding excess whole ticks leaves
the next frame's entire budget available for new work. Bounded retention
lets a component catch up over several frames. Keeping everything
preserves all unstarted work, but the backlog can keep growing under
sustained overload.

A fresh clock with a 20 ms interval and a four-tick limit completes four
successful calls after 205 ms under every policy. All three clocks carry
the same 5 ms fraction. The last two columns show what happens when the
next advance adds 20 ms.

| Policy        | Retained | Dropped | Calls after 20 ms more | Backlog then |
| ------------- | -------- | ------- | ---------------------- | ------------ |
| `Discard`     | 0 ms     | 120 ms  | 1                      | 0 ms         |
| `KeepUpTo(2)` | 40 ms    | 80 ms   | 3                      | 0 ms         |
| `KeepAll`     | 120 ms   | 0 ms    | 4                      | 60 ms        |

**Participation and lifetime.** After successful attachment and before
the first update, the runtime MUST call `create_fixed_step_scheduler`
once per component. A supplied clock keeps its pending time and stays
with that component through subsequent resumes until teardown. The
runtime MUST NOT repeat setup on resume or poll the factory each frame.

**Component order.** Gameplay can observe the order of the component
stack. The runtime MUST finish the following sequence for each component
before visiting the next one in registration order.

1. One `on_update` receives the full frame duration. This keeps input
   sampling and elapsed-time timers tied to the frame.
2. For a component with a clock, one `advance` receives that same duration.
   Each started tick calls `on_fixed_update`. One `on_fixed_step_report`
   follows a successful advance so a component can observe even a zero-tick
   result or a frame without a draw.
3. One `on_render` follows when presentation rules permit. A hidden or
   zero-area surface MUST NOT suppress simulation.

With two ticks and a draw apiece, the order is
`A1, A2, render A, B1, B2, render B`. Finishing each component in turn
preserves the behavior of components without clocks. It also means B runs
too late to influence A’s second tick in the same frame.

**Input lifetime.** A frame may contain no ticks or several. The
runtime clears [mapped input edges](input-mapping-and-mouse-coordinates.md#dispatch-and-frame-boundaries) once after the full frame, even
after a failed update. Saving a one-shot action in application state
until the next executed tick ensures it fires once. Continuous forces
need another application each tick. Dropping time MUST NOT clear pending
input or drain queued collision events.

**Wakeups.** Applications already choose their [event loop policies](../../../crates/lambda-rs-platform/src/winit/mod.rs).
A new deadline would change when an idle application runs. Preserve
hidden-window pacing and the behavior of `Poll` and `WaitUntil`. `Wait`
may sleep until an external event. On every wake, including after
suspension, use the exact duration passed to `on_update` without reading
another clock or adding a deadline.

**Frame attribution.** A tick can advance several worlds or none.
Count one frame toward the runtime limit and reuse its
[profiler identifier](profiler.md#frame-attribution) for fixed callbacks and report delivery in the
component update phase. Physics probes count actual world steps.
Inferring solver activity from ticks or from dropped or retained time
would misstate the work.

### Validation and Errors

The builder and scheduler MUST return errors without panicking. Both
error types MUST implement `Debug` and `Display` when their fields support
the respective trait. `FixedStepConfigError` MUST implement
`std::error::Error`. `FixedStepError<E>` MUST implement it when
`E: Error + 'static` and expose the original callback error as its source.

- **Configuration.** At `build`, the builder MUST check the interval
  first. Zero returns `FixedStepConfigError::ZeroInterval`. It MUST then
  reject a zero tick limit with `FixedStepConfigError::ZeroTickLimit`.
  Identify the setting, units and required positive value. Construct no
  clock. The caller can correct the setting and retry.
- **World conversion.** Demos and tests MUST convert the full timestep
  once using `Duration::try_from_secs_f32`. Reject invalid values,
  out-of-range values and results that round to zero. Include the
  original seconds in the diagnostic. Do not divide by substeps, clamp
  to a minimum or alter the solver's floating-point step. The caller
  can choose a representable interval or step manually.
- **Overflow.** If pending time plus elapsed time exceeds the range of
  `Duration`, `advance` MUST return
  `FixedStepError::TimeOverflow { pending, elapsed }` with both values
  as `Duration`. Leave the clock unchanged and invoke no callback. A
  manual caller can drain backlog with zero elapsed time or supply a
  smaller increment.
- **Tick failure.** On the first callback error, `advance` MUST return
  `FixedStepError::Tick { source, report }` with the original `E` and the
  finalized report. Count the failed callback as started and leave the
  completed count unchanged. The scheduler MUST NOT retry the call or
  roll back application state. If tick two of four fails under
  `Discard`, report two started, one completed and two intervals dropped.
- **Startup.** If clock creation fails, the runtime MUST prevent all
  frame callbacks, follow the existing startup failure path and detach
  each successfully attached component exactly once.
- **Scheduled update failure.** If `on_update` fails, the runtime MUST
  skip scheduling and credit no time to the component's clock. Any
  update or advance failure ends that component's callbacks for the frame,
  including report delivery and rendering. Supply the runtime error
  path with the component index, phase and cause. Include the one-based
  tick index and report when available. Continue with later components.
  Preserve the first error through shutdown and close profiling scopes
  on every exit. The application owns recovery from partial state changes.

A component that returns `Ok(None)` retains its existing error path and
diagnostics. A factory error MUST identify the component index, setup
phase and cause. The runtime MUST NOT treat it as an opt-out.

### Cargo Features

Fixed-step scheduling introduces no Cargo features and changes no defaults.
The manual scheduler and all three component methods MUST be available
in debug and release, including with `--no-default-features`. The table
lists existing features used by optional integrations and their tests.
All default to off in debug and release.

| Crate       | Feature                    | Status            | Default   | Purpose and composition                                       | Runtime cost                           |
| ----------- | -------------------------- | ----------------- | --------- | ------------------------------------------------------------- | -------------------------------------- |
| `lambda-rs` | `physics-2d`               | Existing          | Off / off | Supplies worlds to the demos via the platform's `physics-2d`. | Actual simulation and event work.      |
| `lambda-rs` | `input`                    | Existing umbrella | Off / off | Composes `input-mapping`.                                     | Member only.                           |
| `lambda-rs` | `input-mapping`            | Existing          | Off / off | Optional mapped frame input.                                  | Event updates and frame cleanup.       |
| `lambda-rs` | `profiling-all`            | Existing umbrella | Off / off | Adds detail to `profiling`.                                   | Selected probes.                       |
| `lambda-rs` | `profiling`                | Existing umbrella | Off / off | Includes standard runtime and physics probes.                 | Selected probes.                       |
| `lambda-rs` | `profiling-core`           | Existing          | Off / off | Supplies the session used by optional probes.                 | Recording buffers and active sessions. |
| `lambda-rs` | `profiling-runtime`        | Existing          | Off / off | Uses `profiling-core` for component phases.                   | Phase timing when active.              |
| `lambda-rs` | `profiling-physics`        | Existing          | Off / off | Uses `profiling-core` for world measurements.                 | Step scopes and counters when active.  |
| `lambda-rs` | `profiling-physics-detail` | Existing          | Off / off | Enables `profiling-physics` and optional detail.              | Selected substep and query timing.     |

Scheduling MUST NOT activate a physics backend, input mapping or a
recorder. Enabling any of these features MUST NOT opt a component in.
The [feature catalog](../../features.md#defaults) lists the settings.
The demo package keeps its existing `physics-2d` selection.

### Environment Variables

None.

## Constraints and Rules

- Each clock has its own history. The scheduler MUST NOT consult a global
  clock, retry a callback, infer a pause or change the platform event loop.
- Retained time and the remainder MUST fit together in one `Duration`.
  Compute quotients and duration products without narrowing the due count
  to the limit's type or a platform-sized index.
- A small callback limit places no bound on how many ticks fell due.
  That count can overflow `u32`, so reports express overdue time as
  durations.
- Intervals have nanosecond precision. Rounding may introduce drift from
  an exact rate. The design offers no cross-platform bitwise determinism
  or frame latency guarantee.

## Performance Considerations

A one-day stall and a one-second stall can both produce four callbacks.
Building a record per missed tick or iterating over discarded time would
make the longer stall needlessly expensive. Target constant storage per
scheduler and constant bookkeeping per advance, with additional work
proportional to started callbacks. After construction, the scheduler MUST
allocate nothing on successful advances. User callbacks and optional probes
carry their own costs.

Startup makes one factory call per component. Only participating
components require persistent scheduling storage. An ordinary component
MUST incur no scheduler allocation, adapter or participation check in
the frame loop. Measure setup separately from steady-state dispatch.

Independent clocks let each component choose its rate. Their limits add up. Two
components capped at four can start eight callbacks per frame. Four ticks in
one world with four substeps per tick already call the solver 16 times.

The default of four lets a 60 Hz simulation catch up on a slower
display. Use the [benchmark](../../../crates/lambda-rs/benches/fixed_step/main.rs)
and [frame fixture](../../../crates/lambda-rs/src/runtimes/application/frame_cost.rs)
to measure combined cost before adjusting the limit for a workload.

## Requirements Checklist

- [x] **FS-01** A manual clock MUST run without a window or physics world.
  Verified in `48ba8459`, `778f2e22`.
- [x] **FS-02** Every advance MUST respect the tick limit, conserve time
  and apply the selected retention policy to all unstarted whole ticks.
  Verified in `48ba8459`, `778f2e22`.
- [x] **FS-03** Invalid settings MUST prevent construction. Overflow MUST
  leave the clock unchanged and run no callbacks.
  Verified in `48ba8459`, `66b79363`.
- [x] **FS-04** A failed tick MUST consume one interval, stop dispatch
  and return the original error with a finalized report.
  Verified in `48ba8459`, `778f2e22`, `a2515d40`.
- [x] **FS-05** The runtime MUST preserve independent component clocks,
  registration order, failure handling and teardown.
  Verified in `a2515d40`, `ab8d58e8`.
- [x] **FS-06** Input cleanup, wake policies, presentation and the frame
  limit MUST retain their frame-level behavior.
  Verified in `ab8d58e8`, `4d2b8d07`.
- [x] **FS-07** All four demos MUST match manual stepping for the same
  executed ticks and inputs. Elapsed-time timers MUST use the full frame.
  Verified in `66b79363`, `5fd3f214`, `ae989889`, `736cebb2`.
- [x] **FS-08** Profiling MUST attribute actual work to the original
  frame and preserve collision delivery.
  Verified in `68bcc827`.
- [x] **FS-09** Every build MUST expose the clock and component hooks
  without selecting a physics backend, mapped input or recording.
  Only `Ok(Some(clock))` opts an instance into runtime scheduling.
  Verified in `a2515d40`, `4d2b8d07`.
- [x] **FS-10** Ordinary components MUST keep their direct update path
  without clock storage or per-frame scheduling checks. Successful
  advances MUST allocate nothing in the scheduler and perform no work
  proportional to discarded intervals.
  Verified in `b32aa85a`.

## Verification and Testing

Register public API tests through [integration.rs](../../../crates/lambda-rs/tests/integration.rs). Each requirement
MUST remain open until the corresponding checks pass. Record the
evidence for each completed item with a commit, pull request or file
reference. A skipped test or empty test selection leaves the item open.

| Requirement | Layer and scenario                                                                                                                                                                             | Required result                                                                                                                                    |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| FS-01       | Public API. Run the headless example and a clock without physics.                                                                                                                              | The example completes four ticks then one. Neither case creates a window or device.                                                                |
| FS-02       | Unit. Compare all rows of the stall table and `KeepUpTo(0)` with a small repeated-subtraction model.                                                                                           | Every report matches the model and satisfies the accounting identity. Zero retention matches discard.                                              |
| FS-02       | Unit. Split a tick across advances, add zero, then feed 100 overloaded frames followed by zero-duration advances.                                                                              | An exact boundary starts one tick. Backlog drains by at most the limit per advance. No extra advance occurs.                                       |
| FS-03       | Builder and demo tests. Supply both zero settings, each alone, invalid seconds, an out-of-range value and a value rounding to zero.                                                            | The interval error takes precedence. Diagnostics identify the setting and units or original seconds. No invalid clock exists.                      |
| FS-03       | Unit. Advance by `Duration::MAX` with a 1 ns tick, limit one and `KeepAll`. Then add 2 ns.                                                                                                     | One tick runs without narrowing. The next call reports both durations, runs nothing and preserves the backlog.                                     |
| FS-04       | Unit. Mutate state and fail on tick two of four under each policy.                                                                                                                             | Two start and one completes. The error preserves its cause. Retain or drop the last two per policy. No replay or rollback occurs.                  |
| FS-05       | Runtime. Mix a legacy component with 10 ms and 20 ms clocks over 25 ms. Resume and test a clock with pending time.                                                                             | Fresh clocks tick twice then once in stack order. Reports precede eligible draws. Setup runs once and pending time survives.                       |
| FS-05       | Runtime. Fail setup, ordinary update and a fixed tick separately. Inject a later failure.                                                                                                      | Setup failure prevents frames. Frame errors skip that component’s report and draw. Later components run. Preserve the first cause and detach once. |
| FS-06       | Extend [frame tests](../../../crates/lambda-rs/src/runtimes/application/input_tests.rs) with zero and multiple ticks, failed updates, focus loss, hidden surfaces and all three wake policies. | A queued press launches once. Edges clear once. Hidden updates continue. Wake policy and frame counts stay intact.                                 |
| FS-07       | Demo tests. Compare scheduled and manual worlds with the same executed ticks and inputs, including a stall that drops time.                                                                    | Match motion, wind, one-shot impulses and ordered collision drains. A 205 ms frame leaves 45 ms of a fresh 250 ms cooldown.                        |
| FS-08       | Runtime and [physics probes](../../../crates/lambda-rs/tests/profiling/physics.rs). Run four callbacks stepping one four-substep world each, then a zero-tick frame.                           | One frame has four steps and 16 detailed substeps. The next has none. No event loss, extra draw or open scope remains.                             |
| FS-09       | Public API. Build manual, legacy and participating consumers with defaults and with no defaults. Inspect both dependency graphs.                                                               | Both APIs compile in both builds. Neither requires physics, mapping or profiling. Cargo defaults stay unchanged.                                   |
| FS-09       | Runtime. Register two instances of one type, one returning `Ok(None)`, one returning a clock. Override the tick method on both.                                                                | One factory call per instance. Only the second receives ticks and reports. Both retain events, input, indices and eligible draws.                  |
| FS-10       | Runtime and release measurements. Compare ordinary, mixed and fully participating stacks. Include sustained overload.                                                                          | Ordinary components stay unwrapped with no clock lookup. No scheduler allocations on successful advances or iteration over dropped ticks.          |

**Verification record, 2026-12-31.** After rebasing onto `a35dcb47`,
570 workspace tests passed. Of 22 ignored cases, three native lifecycle
tests and the explicit frame measurement passed separately. The other
cases cover rendering documentation and audio or profiler benchmarks.
The combined UI, physics, input mapping and profiling run passed 399
tests. The isolated clock benchmark recorded zero allocator calls
across 50,000 advances.

Before the rebase, five external builds covered the defaults, no
defaults and independent `physics-2d`, `input-mapping` and
`profiling-runtime` selections. Neither the default nor the minimal
configuration gained any scheduler dependencies.

**Native observations, 2026-12-30.** All four demos ran on macOS 27.3.1 with an
Apple M4 Max and a 3456 × 2234 Retina display at 2× scale. Resizing,
hiding, restoring and closing each window preserved the expected
behavior. Controlled tests checked the bounce direction and exact
tick counts. The two rigid bodies rose to different heights after one
press. A rapid pair of presses and one later press produced two
collider impulses. One ball launch produced separation and renewed
contact. A falling-quad trace with `profiling-runtime` and
`profiling-physics` recorded 545 world steps in frames without a draw.
Drawing resumed. No frame exceeded four steps and the trace had no gaps.

**Release measurements, 2026-12-30.** Before the rebase, the harness
compared the ordinary loop with the integrated runtime. The corresponding
revisions on this branch are `778f2e22` and `736cebb2`, with the
measurement code in `b32aa85a`.
Both ran on the same M4 Max with Rust 1.100.1 and Cargo release settings.
After 500 warmup frames, each run measured 100 batches of 100 frames.
The table reports the range across three runs of median and 95th
percentile batch times per frame. Each clock used a 20 ms interval.

| Components                     | Elapsed | Median (ns)   | 95th percentile (ns) |
| ------------------------------ | ------- | ------------- | -------------------- |
| 32 ordinary before integration | 80 ms   | 36.25–37.08   | 36.25–40.83          |
| 32 ordinary after integration  | 80 ms   | 30.42–31.25   | 30.83–38.75          |
| 16 ordinary and 16 scheduled   | 80 ms   | 219.17–220.42 | 229.59–252.50        |
| 32 scheduled                   | 80 ms   | 397.92–398.34 | 398.75–493.34        |
| 32 scheduled                   | 1 s     | 397.50–397.91 | 399.17–426.25        |
| 32 scheduled                   | 1 day   | 397.50–397.92 | 398.34–466.25        |

The empty callback used zero allocator calls in 50,000 advances per
build. The same four-tick frame with 32 empty 2D worlds took about
10 µs with one substep and 36 µs with four. These measurements isolate
dispatch and solver overhead. A populated scene needs its own budget.

**Command coverage.** Run the following from the
workspace root. Check test counts and resolved features in both engine
builds. Verify that no physics solver or recorder is pulled into either
build by the scheduler.

```sh
cargo +nightly fmt --all
cargo test -p lambda-rs
cargo test -p lambda-rs --no-default-features
cargo test -p lambda-rs --release --no-default-features
cargo tree -p lambda-rs --format '{p}|{f}'
cargo tree -p lambda-rs --no-default-features --format '{p}|{f}'
cargo test -p lambda-rs --features input-mapping
cargo test -p lambda-rs --features physics-2d,input-mapping
cargo test -p lambda-rs --features physics-2d,profiling-physics
cargo test -p lambda-rs --features physics-2d,input,profiling-runtime,profiling-physics-detail
cargo test -p lambda-demos-physics --features physics-2d
cargo run -p lambda-rs --example fixed_step --features physics-2d
cargo clippy -p lambda-rs --all-targets --no-default-features -- -D warnings
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The [build workflow](../../../.github/workflows/compile_lambda_rs.yml)
and [coverage workflow](../../../.github/workflows/coverage.yml) use
[manifest-based selection](../../../scripts/testing/ci_features.py).
The default CI configuration excludes the physics demos. A full
workspace build can combine optional dependencies. Check the engine
alone for both API availability and dependency isolation.

**Performance protocol.** On the same machine with matching release
settings, compare the pre-change frame loop with ordinary components
against the revised loop with the same components. Test a mixed stack
and a fully participating stack. Measure the one-time factory calls
and adapter creation separately. Compare a manual loop with a clock
running an empty callback to isolate the scheduler's own cost.

Warm up each case. Record at least 10,000 frames for one and 32
components, mixing participants only in the larger stack. Supply zero,
one and four due ticks per participating clock. Compare one-second and
one-day stalls under the same discard limit. Count only scheduler
allocations during advances. Record median and 95th percentile times,
hardware and build flags. Repeat with real worlds at one and four
substeps to isolate solver cost. Investigate changes beyond run-to-run
variation.

**Native verification.** Run each [physics demo](../../../demos/README.md) on a desktop with a
graphics device and display. Check the falling quad's bounce. In the
rigid-body demo verify wind and one impulse from one Space press.
Check the collider cooldown. Launch the ball once after it settles in
the collision demo and verify the contact changes. Hide and restore
each window. Confirm that updates continue while presentation is
suppressed and pending actions never repeat. Close each window normally.
Use controlled elapsed times in automated tests for exact tick counts.

```sh
cargo run -p lambda-demos-physics --bin physics_falling_quad
cargo run -p lambda-demos-physics --bin physics_rigid_bodies_2d
cargo run -p lambda-demos-physics --bin physics_colliders_2d
cargo run -p lambda-demos-physics --bin physics_collision_events_2d
```

## Compatibility and Migration

Existing components inherit `Ok(None)` and keep their update, event
and render behavior. Check for method name collisions with other traits
when upgrading. Qualify ambiguous calls if needed. Manual `step()`
remains available. Remove the manual accumulator before returning a
clock for the same world so that one driver accounts for elapsed time.

Keep the [demo package](../../../demos/physics/Cargo.toml) manifest
and launch commands unchanged. Each demo opts in through its component
factory and moves the following work into the fixed callback.

- The [Falling quad](../../../demos/physics/src/bin/physics_falling_quad.rs) demo integrates motion itself. Step the empty
  world and integrate motion once per tick.
- The [Rigid bodies](../../../demos/physics/src/bin/physics_rigid_bodies_2d.rs) demo combines continuous forces and one-shot
  actions. Apply wind each tick, consume a queued impulse once, update
  the kinematic body and step the world. Resolve boundaries afterward.
- The [Colliders](../../../demos/physics/src/bin/physics_colliders_2d.rs) demo needs two measures of time. Consume a queued
  impulse once and step in the fixed callback. Keep the 250 ms cooldown
  in `on_update`. A 205 ms frame leaves about 45 ms on a fresh cooldown.
  The simulated duration equals four of this world's full timesteps.
- The [Collision events](../../../demos/physics/src/bin/physics_collision_events_2d.rs) demo needs contact changes before the next
  tick. Apply each launch once and drain transitions after every step.

A test that calls only `on_update` would miss the simulation after
migration. Exercise the actual fixed callback in those tests. See
the [falling quad](../../tutorials/physics/basics/falling-quad-kinematic.md), [rigid bodies](../../tutorials/physics/basics/rigid-bodies-2d.md) and [collision events](../../tutorials/physics/basics/collision-events-2d.md) tutorials
for the corresponding gameplay and rendering examples.

## Changelog

- 2026-12-31 (v0.2.3) — Update module paths, verification references and
  regression results after rebasing onto the UI and audio changes.
- 2026-12-30 (v0.2.2) — Record the acceptance results, native frame trace and release measurements.
- 2026-12-30 (v0.2.1) — Align the examples and measurement protocol with the runtime and demo implementations.
- 2026-12-30 (v0.2.0) — Make the scheduler and component hooks standard
  APIs. Define per-instance opt-in at startup and verify that ordinary
  components keep their direct update path.
- 2026-12-30 (v0.1.1) — Explain the scheduling decisions, clarify API
  and validation obligations and map acceptance criteria to tests.
- 2026-12-30 (v0.1.0) — Draft manual and per-component scheduling,
  bounded catch-up, retention, error handling and verification.
