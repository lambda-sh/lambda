---
title: "Real-Time Audio Mixer"
document_id: "audio-mixer-2026-12-26"
status: "living"
created: "2026-12-26T00:04:22Z"
last_updated: "2026-12-26T21:27:46Z"
version: "0.2.4"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "5ff3739a5cff7f2a3174fb9944d466fff6b2dc13"
owners: ["lambda-sh"]
reviewers: ["engine", "audio"]
tags: ["spec", "audio", "mixer"]
---

# Real-Time Audio Mixer

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
  - [Application Interaction](#application-interaction)
  - [Behavior](#behavior)
    - [Admission and controls](#admission-and-controls)
    - [Rendering](#rendering)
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

In a sound browser, selecting a new preview should stop the previous one.
`AudioContext::play_sound` already provides that behavior. A racing game
needs collision sounds to overlap the engine as its pitch changes.
`AudioMixer` gives each sound independent controls on one
output stream while preserving existing single-sound playback. It
addresses [issue #114](https://github.com/lambda-sh/lambda/issues/114).

## Scope

The mixer covers all five acceptance criteria in #114.
It MUST support at least 32 simultaneous sounds, limit the combined output,
reclaim finished slots, report a full mixer and demonstrate overlapping
playback. It MUST preserve existing single-sound behavior.

Inputs are decoded [sound buffers](audio-file-loading.md) matching the
output rate and channel count. Rate and channel conversion, buses, effects sends,
ducking, priority rules and voice stealing are outside this release.
[Streaming](https://github.com/lambda-sh/lambda/issues/115),
[spatial audio](https://github.com/lambda-sh/lambda/issues/116) and
[runtime integration](https://github.com/lambda-sh/lambda/issues/117)
have separate tracking issues.

## Terminology

- A **frame** contains one sample per output channel at one instant.
- A **voice** is one playback with its own cursor, gain, pitch, loop flag
  and transport state. A **slot** holds one voice until it retires.
- A **handle** is a `SoundInstance` bound to one playback. Retirement
  returns the slot to the mixer even if the application retains the handle.
- A **callback** fills the device's next buffer of output frames.

## Architecture Overview

The [playback context](../../../crates/lambda-rs/src/audio/playback/context.rs)
tracks one active instance. Its [scheduler](../../../crates/lambda-rs/src/audio/playback/callback.rs)
can clear the whole output when silent and limits samples before writing.
The [mixer][mixer] accumulates all contributions before limiting output.

```text
Application                              Audio callback
AudioMixer -> reserve slot + publish --> voice cursors and fades
SoundInstance -> per-play controls ----> interpolate and apply voice gain
                                         sum channels across voices
master volume -------------------------> scale and limit -> output writer
reclaim retired storage <--------------- release finished slots
```

- `lambda-rs` owns the mixer, validation and handles. Both playback paths
  share [sample storage](../../../crates/lambda-rs/src/audio/buffer.rs)
  and gain ramps. The mixer interpolates each voice in double precision.
  A silent voice contributes zero. Only the mixer writes the combined
  signal.
- Each [sound instance][context] has a private `PlaybackTarget` chosen
  at admission. The `AudioContext` variant checks the instance ID before
  sending commands to the context queue. The `AudioMixer` variant updates
  one voice's controls directly. A handle MUST retain its identity across
  slot reuse without keeping the device alive.
- `AudioMixer` owns the [voice slot pool][mixer]. It queues a
  `VoiceStartRequest` for each accepted play. The `MixerRenderer` owns
  the cursors and fades. The pool and renderer share master gain, the
  start queue and occupancy flags through `MixerSharedState`.
- `lambda-rs-platform` owns device negotiation, stream lifetime and sample
  format conversion. Reuse the existing
  [callback adapter](../../../crates/lambda-rs/src/audio/devices/output.rs)
  and `AudioOutputWriter`. Vendor types stay behind this boundary.

[`AudioContextBuilder::build_mixer`][context] calls
[`AudioMixer::open_with_device`][mixer]. It first calls
`prepare_without_device` to validate the configuration and allocate the
voice slots and renderer. The builder then calls `build_with_output_callback`
to install the renderer and start the stream. The mixer stores the
[output device](audio-devices.md) before the builder returns.
[Offline tests and benchmarks][audit] call `prepare_without_device`
directly and supply an in-memory writer.

## Design

### API Surface

Enable `lambda-rs/audio-mixer` to use `AudioMixer` and
`AudioContextBuilder::build_mixer` through `lambda::audio`. Existing
`AudioContext` callers need no changes.

Module layout

- [`crates/lambda-rs/src/audio/playback/context.rs`][context]
  - Adds `build_mixer` to `AudioContextBuilder` and routes `SoundInstance`
    controls to the owning playback.
- [`crates/lambda-rs/src/audio/playback/mixer.rs`][mixer]
  - Defines `AudioMixer` and manages independent voices on one stream.
- [`crates/lambda-rs/src/audio/playback/mod.rs`](../../../crates/lambda-rs/src/audio/playback/mod.rs)
  - Re-exports `AudioMixer` when `audio-mixer` is enabled.
- [`crates/lambda-rs/src/audio/mod.rs`](../../../crates/lambda-rs/src/audio/mod.rs)
  - Re-exports the playback types through `lambda::audio`.

Public API

```rust
impl AudioContextBuilder {
  /// Open one output stream with space for up to `max_voices` sounds.
  pub fn build_mixer(self, max_voices: usize)
    -> Result<AudioMixer, AudioError>;
}

/// A mixer that owns one output device and a fixed pool of voice slots.
pub struct AudioMixer {
  // Private fields.
}

impl AudioMixer {
  /// Start an independent sound or return `Ok(None)` at capacity.
  pub fn play(
    &mut self,
    buffer: &SoundBuffer,
  ) -> Result<Option<SoundInstance>, AudioError>;

  /// Count pending, playing, paused and fading voices.
  pub fn active_voice_count(&self) -> usize;

  /// Set the linear gain applied to the mix before limiting.
  pub fn set_master_volume(&mut self, volume: f32);

  /// Read the current master gain.
  pub fn master_volume(&self) -> f32;
}
```

Defaults

- The builder defaults to 48 kHz stereo. It honors the existing
  `with_sample_rate`, `with_channels` and `with_label` settings.
- A new mixer MUST start with zero occupied slots and master volume `1.0`.
- Each sound starts at frame zero with looping off and volume and pitch
  set to `1.0`.

Notes

- Callers MUST supply `max_voices` in `1..=256`. Even at capacity one,
  a full mixer leaves the current sound playing.
- With `audio-playback` alone, `AudioContext::play_sound` provides the
  [single-sound API](sound-playback.md#api-surface). With `audio-mixer`,
  `AudioMixer::play` can also return a `SoundInstance`. Both use the same
  transport and [gain and pitch](sound-instance-gain-and-pitch.md#api-surface)
  controls.
- Mixer handles expire on stop or completion. The
  [application example](#application-interaction) keeps a loop handle
  and lets a one-shot finish after its handle drops.

### Application Interaction

Keep the engine handle to change its pitch while an impact plays.
Dropping the impact handle lets the effect finish. Run this example
from a directory containing `engine.ogg` and `impact.wav`, both encoded
as 48 kHz stereo audio.

```rust
use std::{
  path::Path,
  thread,
  time::Duration,
};

use lambda::audio::{
  AudioContextBuilder,
  AudioError,
  SoundBuffer,
};

/// Plays an impact over a looping engine and changes the engine speed.
///
/// # Returns
/// Success when the playback window ends or the engine cannot get a slot.
///
/// # Errors
/// Returns the audio error if loading, setup or submission fails.
fn main() -> Result<(), AudioError> {
  let engine = SoundBuffer::from_ogg_file(Path::new("engine.ogg"))?;
  let impact = SoundBuffer::from_wav_file(Path::new("impact.wav"))?;
  let mut mixer = AudioContextBuilder::new().build_mixer(32)?;

  mixer.set_master_volume(0.7);

  if let Some(mut motor) = mixer.play(&engine)? {
    motor.set_looping(true);
    motor.set_volume(0.4);
    thread::sleep(Duration::from_millis(250));

    if mixer.play(&impact)?.is_none() {
      eprintln!("Skipped impact because the mixer is full");
    }

    motor.set_pitch(1.25);
    thread::sleep(Duration::from_secs(2));
    motor.stop();
    thread::sleep(Duration::from_millis(100));
  }

  return Ok(());
}
```

The sleeps keep this standalone program alive. Games retain the mixer and
loop handles in application state and trigger effects from their event
handlers. The application MUST keep the mixer alive to hear the sounds.

### Behavior

#### Admission and controls

1. `play` MUST validate the buffer before checking capacity. It borrows
   the buffer for the call and shares its immutable samples for playback.
   The caller MAY drop the original buffer immediately.
2. Reserve a free slot and publish a complete start request as one
   operation. An accepted play returns `Ok(Some(handle))`. It starts at
   frame zero with looping off, volume and pitch `1.0`, and state
   `PlaybackState::Playing`. Playing the same buffer again creates an
   independent voice.
3. `active_voice_count` reports occupied slots, including accepted starts,
   playing, paused and fading voices. An expired handle alone occupies
   no slot. At capacity, `play` MUST return `Ok(None)` without interrupting
   or changing any voice. Callers can skip a cue or retry after retirement.

Use the [existing controls](sound-playback.md#api-surface) and
[gain and pitch rules](sound-instance-gain-and-pitch.md#behavior).
`state()`, `is_playing()`, `is_paused()` and `is_stopped()` refer to the
handle's own playback. Volume is a linear multiplier. Pitch scales both
frequency and playback speed. A pitch of `2.0` doubles both.

The application observes accepted control values immediately. The callback
samples each voice's controls at the start of its buffer. Changes racing
that snapshot MAY take effect one buffer later. Preserve the order of
calls on one handle. Repeated settings MAY coalesce to the final value.
Stop is terminal, even if `play()` follows before the next callback.

| Event                                            | Observable result                   | Slot and cursor                     |
| ------------------------------------------------ | ----------------------------------- | ----------------------------------- |
| `pause()` while playing                          | `Paused`, fade to silence           | Reserve slot and freeze position    |
| `play()` while paused                            | `Playing`, fade in                  | Resume at saved position            |
| `play()` while playing or `pause()` while paused | No change                           | Keep current position and ramp      |
| `set_looping(true)`                              | Wrap at the next end                | Keep fractional overshoot           |
| `set_looping(false)`                             | Finish at the next end              | Keep position                       |
| `stop()` or natural end                          | `Stopped`, handle expires           | Release after fade                  |
| Drop playing handle, looping off                 | Continue to natural end             | Release after fade                  |
| Drop playing handle, looping on                  | End the loop                        | Fade out and release                |
| Drop paused handle, either loop setting          | End playback                        | Finish any fade and release         |
| Control an expired handle                        | Ignore commands, report `Stopped`   | Never affect a replacement          |
| Drop mixer                                       | Stop output and expire every handle | Release all pending and live voices |

The callback MUST honor controls issued before handle drop, including
drop before the first callback. A paused loop follows the pause rule.
Cleanup MUST work even when command storage is full. A caller ending a
scene early SHOULD call `stop()` on long non-looping tracks before drop.
Expired handles return `1.0` from `volume()` and `pitch()`. Request a
new handle through the mixer to replay an expired sound.

#### Rendering

- Advance each playing voice by its pitch in source frames per output
  frame. Use linear interpolation per channel. At the last frame, the
  next sample is the first frame for a loop and the last frame otherwise.
  Wrap with bounded arithmetic even when a step spans several loops.
  The first frame past the end of a non-looping sound begins its fade.
- Reuse Lambda's 128-output-frame linear gain ramp for starts, resumes,
  pauses, stops and completion. Ramp from the current level. Fade the
  last rendered source frame to silence without advancing a paused cursor.
  Apply the current gain before each step. Reach the target after 128
  steps, carrying partial ramps across callbacks. Retire a fading voice
  when its ramp reaches zero. A voice with a silent ramp can retire
  immediately. A paused voice retains its slot until stopped or dropped.
- For each frame, sum each channel in stable slot order after applying
  each voice's ramp and volume. Multiply the sum by the mixer master
  volume once. Zero gain mutes output while playback time advances.
  A silent mixer MUST write silence to every requested frame.
- Apply one soft limiter to the combined frame to preserve channel balance.
  Let `p` be the largest absolute channel value after master gain. When
  `p <= 0.95`, pass the frame through. For larger peaks, multiply every
  channel by `(1 - 0.0025 / (p - 0.90)) / p`. This curve joins the linear
  region smoothly and approaches full scale. Use enough precision to avoid
  overflow for finite inputs, for example `f64` accumulation and scaling.
  Write finite samples in `[-1, 1]`. Never clip individual contributions.

### Validation and Errors

Use [`AudioError`](../../../crates/lambda-rs/src/audio/error.rs) for failures.
Construction MUST release partial resources on error. The builder checks
capacity (`1..=256`), channels (`1..=8`) and a positive sample rate before
opening a device. Each range check tests the supplied value against its
bounds in constant time. A failed play MUST publish neither a partial
command nor a slot reservation. Keep prior handles, gains and cursors
intact.

| Enforcing layer and time          | Condition                                                            | Result and recovery                                                                                                                                                                                   |
| --------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Builder, before setup             | Capacity outside `1..=256`                                           | `InvalidData` with requested count and range. Retry in range.                                                                                                                                         |
| Builder, before setup             | Zero rate or channel count outside `1..=8`                           | `InvalidSampleRate` or `InvalidChannels` with requested value. Correct the setting.                                                                                                                   |
| Output builder, during setup      | Missing device, unavailable format or stream failure                 | Propagate `NoDefaultDevice`, `UnsupportedConfig`, `UnsupportedSampleFormat` or `Platform` with available configuration or cause. Select a supported default device or retry with compatible settings. |
| Mixer, on `play`                  | Empty or incomplete frames, wrong rate or channels                   | `InvalidData` with sample count or expected and actual format. Supply matching complete frames.                                                                                                       |
| Mixer, after input validation     | All slots occupied                                                   | `Ok(None)`. Retry after a slot retires.                                                                                                                                                               |
| Mixer, publishing a start         | Transport cannot accept a reserved request                           | Roll back the reservation. Return `Platform` with the operation and cause. Retry after callback progress.                                                                                             |
| Handle or mixer, on volume change | Non-finite or negative gain                                          | Use `1.0` for non-finite input and `0.0` for finite negative input. Accept amplification. Read back or set a new value.                                                                               |
| Handle, on pitch change           | Non-finite or non-positive pitch                                     | Use `1.0` for non-finite input and `0.001` for finite non-positive input. Read back or set a new value.                                                                                               |
| Callback, before rendering        | Writer or callback format disagrees with configured rate or channels | Clear this buffer. Preserve playheads and pending work for a valid callback.                                                                                                                          |
| Callback, during interpolation    | Non-finite source sample                                             | Substitute zero for that sample. Continue the remaining voices and channels.                                                                                                                          |

A zero-frame callback MUST return without advancing playback. Setters and
callback processing MUST remain non-panicking. If a handle expires during
a control update, the expired-handle rule takes precedence. The mixer MUST
publish natural completion before returning from the callback that detects
it. Slot retirement MAY occur in a later callback if a fade is pending.

### Cargo Features

The [feature catalog](../../features.md) lists the library features.
Defaults refer to the owning crate in debug and release builds.

| Crate                | Feature                     | Status   | Debug / release | Role and composition                                                                  | Runtime cost                             |
| -------------------- | --------------------------- | -------- | --------------- | ------------------------------------------------------------------------------------- | ---------------------------------------- |
| `lambda-rs`          | `audio`                     | Changed  | Off / off       | Add `audio-mixer` to `audio-output-device`, `audio-sound-buffer` and `audio-playback` | Enabled paths only                       |
| `lambda-rs`          | `audio-sound-buffer`        | Existing | Off / off       | Bundles both decoder features                                                         | Decode on demand                         |
| `lambda-rs`          | `audio-mixer`               | New      | Off / off       | Enables `audio-playback` and gates mixer API and code                                 | Pool at build, mixing per callback       |
| `lambda-rs`          | `audio-playback`            | Existing | Off / off       | Enables `audio-output-device` and `audio-sound-buffer` for transport and gain         | Active playback                          |
| `lambda-rs`          | `audio-output-device`       | Existing | Off / off       | Enables platform `audio-device`                                                       | Device setup and callback                |
| `lambda-rs`          | `audio-sound-buffer-wav`    | Existing | Off / off       | Enables platform `audio-decode-wav`                                                   | WAV decode and storage                   |
| `lambda-rs`          | `audio-sound-buffer-vorbis` | Existing | Off / off       | Enables platform `audio-decode-vorbis`                                                | Vorbis decode and storage                |
| `lambda-rs-platform` | `audio-device`              | Existing | Off / off       | Output stream in platform `audio`                                                     | Device and conversion                    |
| `lambda-rs-platform` | `audio-decode-wav`          | Existing | Off / off       | WAV reader in platform `audio`                                                        | Decode on load                           |
| `lambda-rs-platform` | `audio-decode-vorbis`       | Existing | Off / off       | Vorbis reader in platform `audio`                                                     | Decode on load                           |
| `lambda-rs`          | `profiling-audio`           | Existing | Off / off       | Profiles callbacks via `profiling-core`, included in `profiling`                      | Flag check, timed records when recording |
| `lambda-demos-audio` | `audio-mixer`               | New      | Off / off       | Forwards `lambda-rs/audio-mixer` for the `audio_mixer` binary                         | Demo only                                |

The default build omits audio. With `audio-playback` alone, callers can
build an `AudioContext`. The `audio-mixer` feature depends on
`audio-playback` for its builder, buffers and controls. It adds
`build_mixer` and `AudioMixer`. Only `build_mixer` allocates the voice
pool. Enabling `audio-mixer` directly or through `audio` MUST preserve
the behavior of `build` and `play_sound` for every caller, including
when another dependency enables mixing.

### Environment Variables

None.

## Constraints and Rules

- The callback MUST do bounded work with preallocated storage. It MUST
  avoid heap allocation and deallocation, locks, waits, unbounded retries,
  logging, file access and decoding. Prepare resources before starting
  the output stream. Use fixed-size scratch space across arbitrary device
  buffer lengths.
- The existing [command queue](../../../crates/lambda-rs/src/audio/playback/transport.rs)
  supports one producer and one consumer. Its `push` reads the tail,
  writes the slot, then publishes the new tail. Two producers can read
  the same tail and write the same slot concurrently. That data race is
  undefined behavior even though the tail itself is atomic.
- `AudioMixer::play` MUST be the sole producer for the mixer start
  queue. Its exclusive `&mut self` borrow serializes starts. The
  callback is the sole consumer. Independent handles can update their
  own atomic controls and drop state concurrently. All accepted starts
  MUST be visible by the next valid callback snapshot. The callback
  reads `pending_command_count` once and consumes at most that many
  starts. New submissions cannot prolong the current callback.
- A stale control, delayed drop or completion MUST target only its original
  playback. Each play owns distinct atomic controls. Reusing a slot
  cannot redirect writes from an old handle.
- The callback MUST NOT free the last sample or control reference.
  The mixer retains one owner per occupied slot. The callback drops
  its references before it marks a slot free. The application reclaims
  the retained owner on slot reuse or teardown. The device drops before
  the pool. Expired handles MUST NOT retain decoded samples.
- A full command queue MUST NOT prevent stop, drop or retirement. Control
  methods that return `()` MUST preserve their effect for the next
  snapshot even under load. The callback MUST never wait for a handle.

## Performance Considerations

Let `V` be capacity, `A` the number of voices in the active list, `F`
the requested frames and `C` the channel count. The callback consumes
at most `V` starts, scans the pool to snapshot controls, renders the
active list and scans the pool again to retire voices. Its work is
`O(V + (A + 1) × F × C)`. Admission and count queries each scan at
most `V` slots.

The pool, active list and live controls scale with `V`. The start queue
holds up to 256 requests. Each retained expired handle keeps a fixed-size
control record. The renderer uses eight `f64` accumulators (64 bytes)
regardless of buffer length. Voices share decoded samples at four bytes
per channel sample. With 32 active voices, 480 frames and two channels,
a callback mixes 30,720 contributions and writes 960 samples.

The callback budget is `F / sample_rate` seconds. For 480 frames at
48 kHz it is 10 ms. Correctness, bounded work, callback safety and a
complete release baseline are mandatory. Report timing overruns and
investigate repeatable slowdowns. Timing values are advisory for this
release. Use measured baselines to propose future thresholds. A missed
deadline indicates [overrun risk](../runtime/profiler.md), with device
underruns requiring separate confirmation.

## Requirements Checklist

- [x] The [builder][context] creates a mixer with master volume and a
  count of occupied slots. [`simultaneous_voices`][mixer] mixed 32 copies
  of one buffer into the expected stereo frame.
- [x] Each voice has its own cursor, pitch, gain, looping and transport.
  [`pause_preserves_independent_playheads`][mixer] verified that pausing
  and resuming one voice preserved the other voice's samples.
- [x] The [renderer][mixer] applies voice gain, sums, applies master gain
  and limits once. `final_gain_and_limiting` verified channel balance,
  cancellation and finite output.
- [x] The 33rd play at capacity 32 returned `Ok(None)`.
  [`rejection_preserves_output`][mixer] matched an uninterrupted mix and
  retried successfully after retirement.
- [x] Stopped and completed sounds release their slots after fading.
  [`mixer_setup_and_handle_lifetime` and `retire_after_fade`][mixer]
  verified that expired handles cannot restart or affect a replacement.
- [x] [`dropping_one_shot_and_paused_handles`][mixer] matched the output
  of retained one-shots. Paused sounds and loops retired on drop. Mixer
  teardown expired pending and active handles in
  `mixer_setup_and_handle_lifetime`.
- [x] The [builder tests](../../../crates/lambda-rs/tests/audio_mixer/mod.rs)
  rejected invalid settings before device setup.
  [`voice_admission_and_queue_rollback`][mixer] verified validation at
  capacity and rollback after publication failure.
- [x] The [single-producer queue][queue] bounds intake. Independent
  controls passed [`mixer_concurrency`][mixer]. The [allocator audit][audit]
  measured zero callback allocations and frees with profiling off,
  inactive and recording.
- [x] The [release harness][audit] recorded the [32-voice baseline](#benchmark-checks)
  in all three modes with matching output and no missing intervals.
- [x] Mixing remains opt-in. The [context regression][audit] verified
  replacement and restart with and without the mixer feature.
- [x] The [Rustdoc example][mixer] compiled and the
  [feature catalog](../../features.md) matches the [manifest](../../../crates/lambda-rs/Cargo.toml).
- [x] The [native demo](../../../demos/audio/src/bin/audio_mixer.rs)
  demonstrated [audible overlap and independent controls](#manual-checks).

[context]: ../../../crates/lambda-rs/src/audio/playback/context.rs
[mixer]: ../../../crates/lambda-rs/src/audio/playback/mixer.rs
[queue]: ../../../crates/lambda-rs/src/audio/playback/transport.rs
[audit]: ../../../crates/lambda-rs/src/audio/playback/measurements.rs

## Verification and Testing

**Verification status.** All 12 requirements passed on macOS 27.0
with an Apple M4 Max and rustc 1.100.1. Revision `5ff3739a` uses the
[shared test allocator](../../../crates/lambda-rs/src/allocation_audit.rs)
for both mixer and single-sound callback checks.

### Automated checks

| Test configuration            | Passed | Failed | Ignored |
| ----------------------------- | ------ | ------ | ------- |
| Default                       | 202    | 0      | 13      |
| Playback only, no defaults    | 260    | 0      | 14      |
| `audio-mixer`                 | 275    | 0      | 15      |
| `audio`                       | 275    | 0      | 15      |
| `audio-mixer,profiling-audio` | 294    | 0      | 15      |
| Workspace                     | 527    | 0      | 19      |

Counts include integration tests and Rustdoc. The workspace skipped
14 unrelated documentation examples, three display tests and two release
measurements. The [mixer measurement](#benchmark-checks) ran separately.
Formatting, Clippy and private Rustdoc passed. The default feature graph
excluded audio. A separate consumer compiled the example with both mixer
feature selections. With playback alone it compiled `build` and rejected
both the `AudioMixer` import and the call to `build_mixer`.

Run the production callback with an in-memory writer. Use independent
reference samples with an absolute tolerance of `0.00001` after the start
ramp. Require exact silence, states and counts. Register public API checks
in the [integration suite](../../../crates/lambda-rs/tests/integration.rs).

- **Concurrent playback.** Start 32 copies of a stereo buffer with frames
  `(1/64, -1/128)`. Drop the source buffer. Expect 32 occupied slots and
  output `(0.5, -0.25)`. Muting one voice removes one contribution while
  its cursor advances. An empty mixer clears a prefilled writer.
- **Independent controls.** Play two distinct signals at pitches `0.5`
  and `2.0`. Pause and resume one while the other continues. Check the
  saved cursor, fractional samples and 128-frame ramps across uneven
  callbacks. Toggle looping and step across multiple loop lengths in one
  frame. Compare the unaffected voice with an uninterrupted reference.
- **Gain and limiting.** Sum two inputs of `0.75` at master volume `0.5`
  and expect `0.75`. At unity master gain a stereo peak of `(1.5, 0.75)`
  yields approximately `(0.995833, 0.497917)`. Check the knee at `0.95`,
  cancellation of opposite signals and finite output at extreme gains.
- **Capacity.** Fill 32 slots and pause one sound. The 33rd play returns
  `Ok(None)`. Compare the output and count with a run that skipped the
  request. Stop one sound and retry successfully after its fade.
- **Slot reuse.** Keep an old handle in a one-slot mixer through stop,
  then repeat with natural completion. Check immediate expiry, the count
  during and after the fade, and a successful new play. Commands and drop
  on the old handle leave the new sound unchanged.
- **Drop and teardown.** Drop a one-shot before its first callback and
  during playback. Compare each run with a retained handle. Repeat with
  paused and looping sounds and a full command queue. Confirm their slots
  retire after silence. Drop the mixer with pending and active sounds and
  verify all surviving handles report `Stopped`.
- **Validation and retry.** Exercise each [validation rule](#validation-and-errors).
  Reject capacities 0 and 257 through the public builder before device
  setup. Accept 1 and 256 in unit tests. Submit malformed input to a full
  mixer and inject a failed start into a free slot. Verify error details,
  counts and cursors before retrying. Check normalized controls, zero-frame
  callbacks and recovery after an output format mismatch.
- **Concurrent controls.** Update different handles on separate threads
  while the mixer submits starts and reuses slots. Check that each change
  reaches only its intended playback and that stop and drop still work
  under load. Review producer ownership, slot access and the maximum work
  per callback. A stress run alone cannot establish memory safety.
- **Allocation audit.** Use the [playback audit](../../../crates/lambda-rs/src/audio/playback/measurements.rs)
  to count allocations and frees on the callback thread during admission,
  steady playback, fades, drop and slot reuse. Release caller buffers and
  handles before retirement to exercise last-owner cases. Require zero of
  both, including with audio profiling active.
  The `audited` tests count operations on the callback thread only.
  `audio-mixer` runs `mixer_allocation` even with profiling disabled.
  `audio-playback` with `profiling-audio` runs `playback_is_unchanged`.
  With both mixing and profiling enabled, both tests run and the mixer
  audit repeats during recording. `profiling-audio` alone leaves playback
  disabled.
- **Feature coverage.** Compile the [example](#application-interaction) with
  `audio-mixer` and `audio`. With `audio-playback` alone, check that
  `AudioMixer` and `build_mixer` are unavailable. In all three builds,
  verify a successful `play_sound` replaces the old handle and the new
  handle can restart after stop. Check the feature catalog and Rustdoc
  against the exported API.

```sh
cargo test -p lambda-rs
cargo tree -p lambda-rs -e features -i lambda-rs
cargo test -p lambda-rs --no-default-features --features audio-playback
cargo tree -p lambda-rs --no-default-features --features audio-playback \
  -e features -i lambda-rs
cargo test -p lambda-rs --no-default-features \
  --features audio-playback,profiling-audio --lib
cargo test -p lambda-rs --features audio-mixer
cargo test -p lambda-rs --features audio
cargo test -p lambda-rs --features audio-mixer,profiling-audio
cargo clippy -p lambda-rs --all-targets --features audio-mixer -- -D warnings
cargo doc -p lambda-rs --no-deps --document-private-items --features audio-mixer
cargo +nightly fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Benchmark checks

| Profiling | Callbacks | Median (ns) | p99 (ns) | Maximum (ns) | Over 10 ms |
| --------- | --------- | ----------- | -------- | ------------ | ---------- |
| Off       | 10,000    | 96,708      | 158,458  | 178,542      | 0          |
| Inactive  | 10,000    | 92,166      | 154,625  | 181,791      | 0          |
| Recording | 10,000    | 89,042      | 130,167  | 164,625      | 0          |

The [release test][audit] kept 32 voices active at 48 kHz with 480 stereo
frames per callback. All modes produced the same non-silent final buffer
checksum, `16488599777105268094`. The profiler recorded all 10,000
callbacks without dropping a measurement. These offline measurements
describe one host. The timings include no device scheduling.

`mixer_callback_baseline` is an ignored release test in the
[playback measurement harness](../../../crates/lambda-rs/src/audio/playback/measurements.rs).
This module can drive the [internal output callback](../../../crates/lambda-rs/src/audio/devices/output.rs)
with an in-memory writer, without opening a device or exposing a public
benchmark API. A separate Cargo target would need access to those
internals. [Issue #268](https://github.com/lambda-sh/lambda/issues/268)
tracks making all workspace benchmarks available through `cargo bench`.

The baseline is mandatory even though ordinary test runs skip it. Run it
in isolation using the existing test-only `LAMBDA_AUDIO_BENCH` setting.
Keep the allocation audit separate from the timed runs.

```sh
baseline=audio::playback::context::measurements::mixer_callback_baseline
LAMBDA_AUDIO_BENCH=off cargo test -p lambda-rs --release --lib \
  --features audio-mixer "$baseline" -- --exact --ignored --nocapture
LAMBDA_AUDIO_BENCH=inactive cargo test -p lambda-rs --release --lib \
  --features audio-mixer,profiling-audio "$baseline" \
  -- --exact --ignored --nocapture
LAMBDA_AUDIO_BENCH=recording cargo test -p lambda-rs --release --lib \
  --features audio-mixer,profiling-audio "$baseline" \
  -- --exact --ignored --nocapture
```

- Run one matching test per invocation on the same host. Record revision,
  compiler, build flags, hardware and operating system.
- Keep 32 audible looping voices active using identical deterministic
  inputs across runs. Use 480 stereo frames at 48 kHz. Warm up for 256
  callbacks, then measure 10,000 callbacks per mode with an independent
  clock. Exclude setup, gaps between bursts and report generation.
- Compare non-silent output checksums and active counts across modes.
  Require 10,000 recorded callbacks and zero dropped audio measurements
  in recording mode. Incomplete runs MUST be repeated.
- Report median, 99th percentile, maximum duration and count above 10 ms
  per mode. Retain the intervals for investigating outliers. The offline
  run measures callback work. Device scheduling requires a native check.

### Manual checks

**Native result.** On revision `5ff3739a`, the demo opened MacBook Pro
Speakers at 48 kHz stereo with an empty mixer and unity master gain. It
reported 2, 3, 3 and 3 occupied slots across the four effects and zero
after the last effect finished.

In two earlier runs, system audio capture confirmed overlap between the
lower loop and four faster effects. The effects continued through the
pause and resume. Output became quieter at master gain `0.4`. The final
effect finished after the loop stopped. No audible interruption occurred.

The [demo](../../../demos/audio/src/bin/audio_mixer.rs) uses the same
48 kHz stereo Vorbis fixture as the
[transport demo](../../../demos/audio/src/bin/sound_playback_transport.rs).
Fetch the Git LFS asset and select a compatible default output device.
The [demo guide](../../../demos/README.md) describes the required feature.

```sh
cargo run -p lambda-demos-audio --features audio-mixer --bin audio_mixer
```

Build a mixer with capacity 32. Confirm the device format, zero active
voices and master volume `1.0`. Play a quiet loop and trigger repeated,
louder copies at a different pitch. Discard the effect handles. Pause
and resume the loop while the effects continue. Adjust master volume
and listen for a change in both sounds. Stop the loop and let the last
effect finish. Verify audible overlap, continued effects during pause
and a final count of zero. Record the command, host, device and any
interruptions.

## Compatibility and Migration

Existing applications need no changes. Keep `AudioContextBuilder::build`
and [`AudioContext::play_sound`](sound-playback.md#behavior) when each
successful play should replace the current sound. The latest handle can
restart from the beginning after stop or completion. An ordinary context
MUST incur no voice pool allocation or mixing work.

For overlap, enable `audio-mixer` or the `audio` umbrella and call
`build_mixer(max_voices)`. Even at capacity one, a busy mixer returns
`Ok(None)` and leaves the current sound playing. Handle errors separately
from a full mixer. Keep handles for loops and paused sounds. After stop
or completion, call `AudioMixer::play` again for a fresh handle.

## Changelog

- 0.2.4 (2026-12-26) — Record the shared allocator check, test results,
  32-voice timings and native playback after the rebase.
- 0.2.3 (2026-12-26) — Update internal setup, rendering and test names.
- 0.2.2 (2026-12-26) — Group public signatures by type, document module
  exports and defaults, and separate the application example.
- 0.2.1 (2026-12-26) — Clarify playback targets, device setup, bounded
  command intake and the independent allocation audits.
- 0.2.0 (2026-12-26) — Record the mixer implementation, automated checks,
  native playback and measured 32-voice callback timings.
- 0.1.1 (2026-12-26) — Clarify playback compatibility and queue ownership,
  group verification by test type and document how to run the baseline.
- 0.1.0 (2026-12-26) — Define the proposed mixer, voice lifetime,
  real-time requirements and verification for issue #114.
