---
title: "Audio File Loading (SoundBuffer)"
document_id: "audio-file-loading-2026-01-31"
status: "draft"
created: "2026-01-31T22:07:49Z"
last_updated: "2026-12-30T02:50:58Z"
version: "0.3.1"
engine_workspace_version: "2023.1.30"
wgpu_version: "31.0.1"
shader_backend_default: "naga"
winit_version: "0.30.13"
repo_commit: "225fe29ee67e83b684cb95e8117760e4de7eacdb"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["spec", "audio", "lambda-rs", "platform", "assets"]
---

# Audio File Loading (SoundBuffer)

## Table of Contents

- [Summary](#summary)
- [Scope](#scope)
- [Terminology](#terminology)
- [Architecture Overview](#architecture-overview)
- [Design](#design)
  - [API Surface](#api-surface)
  - [lambda-rs Public API](#lambda-rs-public-api)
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

- Add the ability to load audio files from disk or in-memory bytes into a
  decoded `SoundBuffer` suitable for future playback and mixing.
- Implement application-facing APIs in `lambda-rs` while placing codec
  dependencies behind `lambda-rs-platform` wrappers to avoid leaking vendor
  types into the public API.
- Support WAV and Ogg Vorbis with verified structural completion and a
  configurable limit on decoded sample storage.

## Scope

### Goals

- Load WAV files into decoded audio buffers.
- Load OGG Vorbis files into decoded audio buffers.
- Provide a `SoundBuffer` type holding decoded audio data (`f32` samples).
- Support loading from file path and from memory bytes.
- Provide actionable, backend-agnostic error reporting for unsupported formats
  and decoding failures.

### Non-Goals

- MP3 support.
- Streaming playback or disk-backed decoded buffers.
- Multiplexed or chained Ogg streams and process-wide memory quotas.
- Audio playback.

## Terminology

- SoundBuffer: a fully decoded, in-memory buffer of audio samples suitable for
  immediate use by a playback or mixing system.
- Sample: a single channel value in nominal range `[-1.0, 1.0]`.
- Frame: one sample per channel at a given time (for example, stereo has 2
  samples per frame).
- Interleaved: sample order is per-frame with channels adjacent (for example,
  `L0, R0, L1, R1, ...`).
- WAV: Waveform Audio File Format, typically PCM or IEEE float samples.
- OGG Vorbis: Ogg container format carrying Vorbis-compressed audio.

## Architecture Overview

- Crate `lambda` (package: `lambda-rs`)
  - `audio` module provides the application-facing `SoundBuffer` API.
  - The public API MUST remain backend-agnostic and MUST NOT expose `symphonia`
    or `lambda-rs-platform` types.
- Crate `lambda_platform` (package: `lambda-rs-platform`)
  - `audio::symphonia` module provides a WAV and OGG Vorbis decoding wrapper,
    backed by `symphonia` 0.5.5.
  - These modules are internal dependency wrappers and MAY change between
    releases.

Data flow

```
application
  └── lambda::audio::SoundBuffer
        ├── from_wav_file / from_wav_bytes
        │     └── lambda_platform::audio::symphonia (internal)
        └── from_ogg_file / from_ogg_bytes
              └── lambda_platform::audio::symphonia (internal)
```

## Design

### API Surface

This section describes the platform layer surface used by `lambda-rs`
implementations. Applications MUST NOT depend on `lambda-rs-platform` or use
its decoding APIs directly.

Module layout

- `crates/lambda-rs-platform/src/audio/symphonia/mod.rs`
  - Provides WAV and OGG Vorbis decode wrappers used by `lambda-rs`.
  - The wrapper MUST use `symphonia` 0.5.5 and MUST disable non-required
    decoders and demuxers via dependency feature configuration.

Platform data model

The platform layer MUST return decoded audio in a backend-agnostic shape that
can be converted into `lambda::audio::SoundBuffer` without exposing codec
types.

```rust
// crates/lambda-rs-platform/src/audio/symphonia/mod.rs

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedAudio {
  pub samples: Vec<f32>,
  pub sample_rate: u32,
  pub channels: u16,
}

#[derive(Clone, Debug)]
pub enum AudioDecodeError {
  UnsupportedFormat { details: String },
  InvalidData { details: String },
  DecodeFailed { details: String },
  DecodeLimitExceeded { maximum_bytes: usize, attempted_bytes: u64 },
  Io { details: String },
}
```

Notes

- This data model is internal to `lambda-rs-platform` and MAY change between
  releases.
- The platform error type MUST implement `Display` and MUST NOT include vendor
  error types in variants.

### lambda-rs Public API

The `SoundBuffer` API MUST be implemented in `lambda-rs`.

Module layout

- `crates/lambda-rs/src/audio/buffer.rs`
  - Defines `SoundBuffer` and its file/byte loading entry points.
- `crates/lambda-rs/src/audio/mod.rs` exports the buffer and options types
  under the applicable decoder features.

Public API

```rust
// crates/lambda-rs/src/audio/buffer.rs

pub struct SoundBuffer {
  samples: std::sync::Arc<Vec<f32>>,
  sample_rate: u32,
  channels: u16,
}

impl SoundBuffer {
  #[cfg(feature = "audio-sound-buffer-wav")]
  pub fn from_wav_file(path: &std::path::Path) -> Result<Self, AudioError>;
  #[cfg(feature = "audio-sound-buffer-wav")]
  pub fn from_wav_bytes(bytes: &[u8]) -> Result<Self, AudioError>;
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  pub fn from_ogg_file(path: &std::path::Path) -> Result<Self, AudioError>;
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  pub fn from_ogg_bytes(bytes: &[u8]) -> Result<Self, AudioError>;

  pub fn sample_rate(&self) -> u32;
  pub fn channels(&self) -> u16;
  pub fn samples(&self) -> &[f32];
  pub fn frames(&self) -> usize;
  pub fn duration_seconds(&self) -> f32;
}
```

Each format-specific loading method also provides a `_with_options` variant
with a final `SoundBufferLoadOptions` argument. The options type is exported
from `lambda::audio` when either decoder feature is enabled.

```rust
use lambda::audio::{SoundBuffer, SoundBufferLoadOptions};
use std::path::Path;

let options = SoundBufferLoadOptions::default()
  .with_max_decoded_bytes(256 * 1024 * 1024);
let sound = SoundBuffer::from_wav_file_with_options(
  Path::new("impact.wav"),
  options,
)?;
```

### Behavior

- `SoundBuffer` samples MUST be interleaved `f32` samples in nominal range
  `[-1.0, 1.0]`.
- `from_*_file` MUST use a seekable file source without copying the entire
  encoded file into a memory buffer. The source MUST remain unchanged during
  loading. The resulting buffer is still fully decoded in memory.
- Both source types MUST validate the structure of the requested format and
  decode it to verified completion. The platform MAY preflight the source
  and rewind it before decoding.
- All four existing loaders MUST use a default decoded sample limit of
  134,217,728 bytes (128 MiB). The options-based methods MUST allow an
  individual load to specify a different finite limit in bytes.
  The budget is `frames * channels * size_of::<f32>()`. A zero limit rejects
  audio containing any decoded samples. Exact-limit loads MUST succeed
  when otherwise valid. The budget covers the decoded sample payload, not
  backend scratch, allocator overhead, encoded metadata, or process RSS.
- `from_*_bytes` MUST decode from the provided byte slice without attempting
  any filesystem access.
- `duration_seconds` MUST be computed as:
  - `frames = samples.len() / channels`
  - `duration = frames as f32 / sample_rate as f32`
- WAV decoding MUST support:
  - mono and stereo
  - 16-bit PCM, 24-bit PCM, and 32-bit float sample representations
- OGG decoding MUST support:
  - Ogg Vorbis in mono and stereo within one complete logical stream

### Validation and Errors

The public API MUST return actionable, backend-agnostic errors.

The existing `lambda::audio::AudioError` MUST be extended to represent decode
and I/O errors produced by sound buffer loading.

Error behavior

- Unsupported formats MUST return an explicit error variant indicating that
  the input format is not supported (for example, a WAV with an unsupported
  bit depth or a non-Vorbis Ogg stream).
- Invalid, corrupted, truncated, or unverifiably completed input MUST return
  `AudioError::InvalidData`; a mismatched container or unsupported encoding
  MUST return `AudioError::UnsupportedFormat`. No partial buffer is returned.
- Exceeding the decoded byte limit MUST return
  `AudioError::DecodeLimitExceeded` with `maximum_bytes` and the attempted
  decoded byte count. The platform MUST check authoritative size estimates
  before reservation and each packet before adding to decoded samples, using
  checked arithmetic and fallible reservation. Advisory metadata MUST NOT
  trigger an unbounded reservation.
- WAV validation MUST check RIFF/WAVE and chunk extents, padding, supported
  format metadata (including supported WAVE_FORMAT_EXTENSIBLE encodings),
  frame alignment, and exact decoded frame count. Valid ancillary chunks
  remain supported. Undefined lengths or incomplete frames MUST be rejected.
- Ogg Vorbis validation MUST check one logical stream, page bounds, checksums,
  page ordering, lacing and continuation, header order, terminal end-of-stream,
  and delivery and successful decoding of all audio packets. Frame metadata
  MAY be advisory; preserve the existing decoder padding behavior. Chained
  and multiplexed streams MUST return `UnsupportedFormat`.
- Structural checks establish stream completeness but cannot detect every
  alteration of checksum-free WAV sample data.
- Filesystem read failures MUST return an explicit error variant indicating an
  I/O failure and MUST include the input path for file loading.
- Errors MUST NOT panic.
- Errors MUST NOT expose vendor types.

### Cargo Features

| Crate                | Feature                     | Status   | Debug / release default | Purpose and behavior                                                    | Runtime cost                                    |
| -------------------- | --------------------------- | -------- | ----------------------- | ----------------------------------------------------------------------- | ----------------------------------------------- |
| `lambda-rs`          | `audio`                     | Existing | Off / off               | Composes output, buffer, playback, and mixer features.                  | Member costs only.                              |
| `lambda-rs`          | `audio-sound-buffer`        | Existing | Off / off               | Composes WAV and Vorbis decoding.                                       | Member costs only.                              |
| `lambda-rs`          | `audio-sound-buffer-wav`    | Changed  | Off / off               | Exposes WAV loaders and options; maps to platform WAV decode.           | Validation, decode and allocation at load time. |
| `lambda-rs`          | `audio-sound-buffer-vorbis` | Changed  | Off / off               | Exposes Ogg Vorbis loaders and options; maps to platform Vorbis decode. | Validation, decode and allocation at load time. |
| `lambda-rs-platform` | `audio`                     | Existing | Off / off               | Composes platform device and decoder features.                          | Member costs only.                              |
| `lambda-rs-platform` | `audio-decode-wav`          | Changed  | Off / off               | Validates and decodes bounded WAV data.                                 | Chunk validation and decoding at load time.     |
| `lambda-rs-platform` | `audio-decode-vorbis`       | Changed  | Off / off               | Validates and decodes bounded Ogg Vorbis data.                          | Page scan and decoding at load time.            |

All flags default to off in debug and release. The
`lambda::audio::SoundBuffer` type MUST be compiled when either granular
sound buffer feature is enabled. Format-specific entry points MUST be
compiled only when the corresponding granular feature is enabled.
The implementation change MUST update `docs/features.md`.

### Environment Variables

None.

## Constraints and Rules

- `SoundBuffer` MUST store decoded samples as `f32` to support future mixing
  and processing without requiring format-specific sample conversions.
- `SoundBuffer` MUST store sample rate and channel count from the decoded
  source.
- Loading functions MUST reject inputs with `channels == 0` or
  `sample_rate == 0` with a validation error.
- Audio decode dependencies MUST only be referenced from `lambda-rs-platform`
  modules located under `crates/lambda-rs-platform/src/audio/symphonia/`.

## Performance Considerations

Recommendations

- Decode paths SHOULD decode directly into the destination `Vec<f32>` without
  additional intermediate allocations where feasible.
  - Rationale: decoded output requires full-buffer storage; avoid additional
    encoded-file copies and speculative allocation from untrusted metadata.
- Preflight MAY scan the input with bounded scratch space; the scan adds
  linear load-time work for Ogg page validation. WAV validation MAY seek
  across sample data. Neither path adds playback callback work.
- Loading functions SHOULD use `Vec::try_reserve` (or equivalent) to surface
  allocation errors as `AudioError` rather than panicking.
  - Rationale: buffer sizes depend on file contents and may exceed memory
    availability.

## Requirements Checklist

- Functionality
  - [x] WAV decode implemented (16-bit PCM, 24-bit PCM, 32-bit float)
        (`crates/lambda-rs-platform/src/audio/symphonia/mod.rs`)
  - [x] OGG Vorbis decode implemented
        (`crates/lambda-rs-platform/src/audio/symphonia/mod.rs`)
  - [x] Load-from-file and load-from-bytes supported
        (`crates/lambda-rs/src/audio/buffer.rs`)
- API Surface
  - [x] `SoundBuffer` public API implemented in `lambda-rs`
        (`crates/lambda-rs/src/audio/buffer.rs`)
  - [x] `lambda-rs` does not expose vendor/platform decode types
        (`crates/lambda-rs/src/audio/buffer.rs`)
  - [x] `lambda::audio::SoundBuffer` is available when sound-buffer features
        enabled (`crates/lambda-rs/src/audio/mod.rs`)
- Validation and Errors
  - [x] Unsupported formats return actionable errors
        (`crates/lambda-rs-platform/src/audio/symphonia/mod.rs`,
        `crates/lambda-rs/src/audio/error.rs`)
  - [x] Corrupt, truncated and unverifiable inputs return actionable errors
        (`crates/lambda-rs/tests/audio_loading/mod.rs`,
        `crates/lambda-rs-platform/src/audio/symphonia/ogg_validation/tests.rs`).
  - [x] Each loader enforces its decoded sample byte limit
        (`crates/lambda-rs/tests/audio_loading/mod.rs`).
  - [x] Files decode from file-backed sources without a complete encoded copy
        (`crates/lambda-rs-platform/src/audio/symphonia/mod.rs`).
  - [x] Options and typed limit errors are available under both granular flags
        (`crates/lambda-rs/src/audio/buffer.rs`,
        `crates/lambda-rs/src/audio/error.rs`).
  - [x] File I/O errors return actionable errors
        (`crates/lambda-rs/src/audio/buffer.rs`)
- Documentation and Examples
  - [x] `docs/features.md` updated with new features and defaults
        (`docs/features.md`)
  - [x] Minimal example loads a sound file and prints metadata
        (`demos/audio/src/bin/sound_buffer.rs`)
- Tests
  - [x] Unit tests cover WAV mono and stereo
        (`crates/lambda-rs-platform/src/audio/symphonia/mod.rs`)
  - [x] Unit tests cover OGG Vorbis decode (stereo fixture)
        (`crates/lambda-rs-platform/src/audio/symphonia/mod.rs`)
  - [x] Test assets are stored under `crates/lambda-rs-platform/assets/audio/`
        (`crates/lambda-rs-platform/assets/audio/`)

For each checked item, include a reference to a commit, pull request, or file
path that demonstrates the implementation.

## Verification and Testing

### Unit Tests

Coverage targets

- WAV
  - mono 16-bit PCM (`tone_s16_mono_44100.wav`)
  - stereo 16-bit PCM (`tone_s16_stereo_44100.wav`)
  - mono 24-bit PCM (`tone_s24_mono_44100.wav`)
  - stereo 32-bit float (`tone_f32_stereo_44100.wav`)
- OGG Vorbis
  - stereo (`slash_vorbis_stereo_48000.ogg`)
  - synthetic mono silence with continued comment and audio packets
    (`crates/lambda-rs-platform/src/audio/symphonia/ogg_validation/tests.rs`)

### Completion and limit regression scenarios

- WAV: verify exact decoded sample counts for supported encodings; odd-sized
  chunks with padding and ancillary metadata; reject malformed lengths,
  zero sample rate, misaligned data and truncation across packet boundaries.
- Ogg Vorbis: verify complete mono and stereo streams, including continued
  packets; reject truncated or missing pages, invalid CRC/sequence/lacing,
  missing end-of-stream, and unsupported chained or multiplexed inputs.
- Public loaders: verify file/byte parity, error distinction, custom and
  default budget behavior, exact-limit success, over-limit failure, and
  unchanged samples for existing fixtures. Verify file I/O errors retain path
  context and enabled formats match granular feature flags.
- Verify existing audio profiling events and playback/mixer regression tests.

Commands

- `cargo test -p lambda-rs-platform --no-default-features --features audio-decode-wav,audio-decode-vorbis audio::symphonia --lib`
- `cargo test -p lambda-rs --no-default-features --features audio-sound-buffer --test integration audio_loading`
- Repeat with each granular decoder feature independently.
- `cargo test -p lambda-rs -- --nocapture`
- `cargo test --workspace`

### Example

- Provide `demos/audio/src/bin/sound_buffer.rs`.
- The example SHOULD load a file path provided via CLI args and print:
  - channels
  - sample rate
  - duration

## Compatibility and Migration

- Adding decoding variants to `lambda::audio::AudioError` is a source-breaking
  change for applications that match the enum exhaustively.
  - Migration: add a wildcard match arm or handle the new variants explicitly.
- Existing loader signatures remain available. Assets over 128 MiB of decoded
  samples require explicit options with a larger budget. Previously accepted
  incomplete or unsupported streams may now return errors.

## Changelog

- 2026-12-30 (v0.3.1) — Record bounded decoder implementation and regression
  coverage.
- 2026-12-30 (v0.3.0) — Specify verified completion, bounded decoding,
  file-backed loading, and typed limit errors.

- 2026-12-21 (v0.2.5) — Tabulate applicable Cargo features and simplify
  environment variable declarations.
- 2026-12-21 (v0.2.4) — Document environment variable applicability.
- 2026-02-05 (v0.2.3) — Update example references to demo crates under `demos/`.
- 2026-02-02 (v0.2.2) — Align spec with feature-gated `SoundBuffer` surface and
  implemented fixtures.
- 2026-01-31 (v0.2.0) — Center decoding on `symphonia` 0.5.5.
- 2026-01-31 (v0.1.1) — Align spec with platform audio module layout.
- 2026-01-31 (v0.1.0) — Initial draft.
