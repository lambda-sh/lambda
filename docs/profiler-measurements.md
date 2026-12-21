---
title: "Lambda Profiler Performance Measurements"
document_id: "profiler-measurements-2026-12-21"
status: "living"
created: "2026-12-21T17:59:19Z"
last_updated: "2026-12-21T22:51:01Z"
version: "0.1.3"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "d7eb3f99ea7cdbede954d33b608c40695a687854"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["report", "profiling", "performance"]
---

# Lambda Profiler Performance Measurements

## Findings

The [integrated profiler](#verification-after-integration) retained every
expected GPU pass duration in the accepted windowed runs. Both active
modes exceeded the advisory median target in both rendering workloads.
The earlier results below refer to `bb7491b` unless otherwise specified.

Rolling and automatic recordings on `bb7491b` preserved self time for all
216 scope aggregates across 48 active sessions. The updated
[validator](../scripts/profiler_overhead.py) rejects a missing self time
even when the event count matches. No accepted run lost an event.

Simulation exceeded the [advisory targets](specs/runtime/profiler.md#performance-considerations)
for both median and 99th percentile (p99) time in the longer active runs.
Rendering intervals varied between runs, including identical
controls. These measurements do not establish a general overhead guarantee.

- Across 40 accepted rendering runs, the 20 active sessions retained
  **307,710 graphics processing unit (GPU) pass durations**. Each active
  session includes 256 warmup presentations, 10,000 measured intervals
  and one closing presentation.
- Across 40 accepted windowless runs, the 20 active sessions recorded
  **200,000 steps**. Each step produced one simulation or physics scope.
- The longer comparisons added **121,542 GPU timings** and **400,000
  steps**. Across both sets, peak sampled process memory reached
  114.81 mebibytes (MiB) in offscreen rendering and 15.83 MiB in
  windowless physics.
- Automatic capture saved a **99.097 ms** interval at frame 3,270 of the
  second offscreen set. The CPU spent 88.055 ms in submission and 9.598 ms
  in acquisition. The two GPU passes measured 0.032 ms and 0.058 ms.
  The trace identifies the slow CPU call. It cannot establish why
  submission took that long.

## Verification after integration

Revision `d7eb3f9` integrates `main` at `2b2d985`. The rendering tests ran
on an Apple M4 Max with macOS 27.0, Metal, Rust 1.100.1 and immediate
presentation. The [renderer](../crates/lambda-rs/src/render/mod.rs) now
uses the physical surface dimensions at startup. Both the viewport and
surface measured 1,600 × 1,200 pixels. Compare modes within this revision.
The earlier [standard workloads](#standard-workloads) used an 800 × 600
viewport.

### Windowed results

Each scene completed five matched sets with rotating launch order. Each
run included 256 warmup presentations, 10,000 measured intervals and one
closing presentation. The 40 accepted runs totaled **410,280 presentations**.
The 20 active sessions retained all **307,710 GPU pass durations** with
zero unexpected loss. Instancing contributed 102,570 durations and the
two-pass offscreen scene contributed 205,140.

The time columns show the median of the five run medians and the median
of the five p99 values, both in milliseconds.
Each change (Δ) is the median of five paired percentage changes against
the corresponding compiled-out run. Peak memory is the largest sampled
process resident set in each group. Queue peak is the largest observed
occupancy of any one producer queue, in entries out of 1,024.

| Scene     | Mode      | Median ms | p99 ms | Δ median |  Δ p99 | Peak MiB | Queue peak |
| --------- | --------- | --------: | -----: | -------: | -----: | -------: | ---------: |
| Instanced | Off       |     2.737 | 16.996 |        — |      — |    96.05 |          — |
| Instanced | Inactive  |     2.727 | 17.018 |   +0.86% | +1.16% |    96.36 |          — |
| Instanced | Rolling   |     2.932 | 16.894 |  +10.64% | -1.24% |   107.36 |        138 |
| Instanced | Automatic |     2.873 | 17.004 |   +5.60% | +0.95% |   106.17 |        118 |
| Offscreen | Off       |     2.969 | 17.255 |        — |      — |    97.62 |          — |
| Offscreen | Inactive  |     2.895 | 17.592 |   -5.43% | +0.19% |    97.23 |          — |
| Offscreen | Rolling   |     3.661 | 17.676 |  +22.11% | +0.03% |   108.05 |         81 |
| Offscreen | Automatic |     3.661 | 17.311 |  +23.33% | -0.44% |   107.62 |        138 |

Active recording exceeded the advisory 1% median target in 16 of 20
comparisons and the 3% p99 target in two. The offscreen medians rose in
four of five sets for each active mode. The compiled-out medians ranged
from 2.789 to 4.692 ms for offscreen rendering and from 2.650 to 5.457 ms
for instancing. This variation limits how precisely the paired changes
estimate recorder cost.

The verifier discarded instanced sets 1, 2, 4 and 5 and offscreen set 2
after a hidden surface prevented the first presentation of one run in
each set. Each replacement repeated all four modes. The discarded
attempts contributed no samples.

### Hosted results

The [profiler jobs](https://github.com/lambda-sh/lambda/actions/runs/50910770659)
passed all 40 Cargo configurations and strict Clippy on Linux, macOS and
Windows. The first [Windows release test process](https://github.com/lambda-sh/lambda/actions/runs/50910770659/job/157154589192)
exited with access violation `0xc0000005`. The log did not identify the
active test. The [Windows retry](https://github.com/lambda-sh/lambda/actions/runs/50910770659/job/157162226783)
passed on the same commit. The cause remains unknown.

The three passing jobs each verified ten active simulation recordings and
ten active physics recordings without event loss. Linux and Windows
verified individual draws on software adapters, including query exhaustion
and recovery. The virtual Mac verified the fallback when individual draw
timing is unavailable. Physical per-draw timing remains open in
[step 18d](specs/runtime/profiler.md#cpu-runner-checks).

## Standard workloads

The December 21, 2026 runs used an Apple M4 Max, macOS 27.0, Metal and
Rust 1.100.1 in release mode. The tables use the same recorder revision
for all workloads. The earlier results in `49a166b` predate the
[self-time fix](../crates/lambda-rs-profiler/tests/history_scopes.rs).
The earlier 6.687 ms physics outlier did not recur in this matrix.

Each workload used five sets of four runs with rotating launch order.
`off` compiles out the recorder. `inactive` prepares the same instrumentation
as `rolling` and `automatic` without starting a session. Both active modes
include standard resource sampling. Automatic mode uses a 50 ms threshold.
Only the rendering workloads drive the runtime's frame trigger.

- Simulation advances 4,096 bodies with a fixed seed. Its single producer
  uses 16,384 entries. The physics workload uses 65 bodies, four substeps
  and a raycast per step, with 8,192 producer entries.
- Instanced rendering draws 100 instances in one pass. Offscreen rendering
  submits one offscreen pass and one surface pass. Both use an 800 × 600
  viewport, a 1,600 × 1,200 surface and immediate presentation. Each uses
  the default 16 producer queues with 1,024 entries per queue.

### Paired changes

For each pair, compute `100 × (measured / off − 1)` on the independent
frame timer. Each central value is the median of five changes. Ranges
show the smallest and largest changes. The two overage columns count
pairs above the respective targets before rounding.

| Workload   | Mode      | Median | Range              | Over 1% |
| ---------- | --------- | ------ | ------------------ | ------- |
| simulation | inactive  | +5.86% | +0.00% to +39.05%  | 4       |
| simulation | rolling   | +5.86% | +0.00% to +8.75%   | 4       |
| simulation | automatic | +5.86% | -2.40% to +8.82%   | 4       |
| physics    | inactive  | -0.58% | -0.92% to +0.46%   | 0       |
| physics    | rolling   | -0.23% | -1.85% to +0.93%   | 0       |
| physics    | automatic | -0.81% | -1.61% to +0.00%   | 0       |
| instanced  | inactive  | +1.71% | -1.52% to +2.56%   | 4       |
| instanced  | rolling   | +5.04% | +2.11% to +15.57%  | 5       |
| instanced  | automatic | +4.69% | +2.04% to +26.95%  | 5       |
| offscreen  | inactive  | -1.38% | -4.82% to +3.38%   | 2       |
| offscreen  | rolling   | +1.30% | -1.83% to +132.61% | 3       |
| offscreen  | automatic | +4.50% | -2.87% to +98.79%  | 4       |

| Workload   | Mode      | p99    | Range             | Over 3% |
| ---------- | --------- | ------ | ----------------- | ------- |
| simulation | inactive  | +0.00% | -5.88% to +39.67% | 2       |
| simulation | rolling   | +4.06% | +0.00% to +27.92% | 3       |
| simulation | automatic | +6.12% | -3.76% to +20.94% | 3       |
| physics    | inactive  | -0.73% | -12.92% to +0.46% | 0       |
| physics    | rolling   | -1.26% | -12.44% to +3.60% | 1       |
| physics    | automatic | -1.38% | -14.26% to +1.47% | 0       |
| instanced  | inactive  | -0.55% | -1.11% to -0.20%  | 0       |
| instanced  | rolling   | -0.10% | -1.67% to +1.18%  | 0       |
| instanced  | automatic | -0.25% | -1.60% to +1.70%  | 0       |
| offscreen  | inactive  | +0.30% | -1.23% to +1.07%  | 0       |
| offscreen  | rolling   | +0.01% | -1.50% to +1.05%  | 0       |
| offscreen  | automatic | -0.51% | -4.86% to +4.52%  | 1       |

### Frame times and memory

Times are in microseconds. Median, active and p99 columns show the median
of the five run values. The worst interval and the peak sampled resident
memory in MiB are maxima across those runs. The process sampler
can miss short peaks. Active work in the windowless loop spans the whole
interval. In the renderer it includes surface acquisition and submission
and excludes time between callbacks.

| Workload   | Mode      | Median    | Active    | p99        | Worst      |
| ---------- | --------- | --------- | --------- | ---------- | ---------- |
| simulation | off       | 1.417     | 1.417     | 2.042      | 16.667     |
| simulation | inactive  | 1.500     | 1.500     | 2.000      | 21.625     |
| simulation | rolling   | 1.500     | 1.500     | 2.125      | 17.875     |
| simulation | automatic | 1.541     | 1.541     | 2.166      | 18.417     |
| physics    | off       | 35.917    | 35.917    | 45.750     | 80.958     |
| physics    | inactive  | 35.792    | 35.792    | 45.417     | 140.042    |
| physics    | rolling   | 35.750    | 35.750    | 45.625     | 79.125     |
| physics    | automatic | 35.542    | 35.542    | 45.083     | 91.708     |
| instanced  | off       | 2,962.708 | 2,905.917 | 18,152.167 | 27,257.375 |
| instanced  | inactive  | 2,992.875 | 2,939.958 | 18,043.834 | 23,872.958 |
| instanced  | rolling   | 3,067.042 | 3,003.833 | 18,129.833 | 27,920.125 |
| instanced  | automatic | 3,101.625 | 3,032.708 | 18,114.875 | 30,422.209 |
| offscreen  | off       | 5,592.583 | 5,522.792 | 17,961.458 | 24,636.625 |
| offscreen  | inactive  | 5,626.208 | 5,561.417 | 17,953.916 | 24,465.959 |
| offscreen  | rolling   | 5,784.750 | 5,718.875 | 17,813.875 | 32,550.542 |
| offscreen  | automatic | 5,836.042 | 5,775.250 | 18,014.208 | 99,097.208 |

Peak sampled resident memory in MiB includes the entire process.

| Workload   | Off   | Inactive | Rolling | Automatic |
| ---------- | ----- | -------- | ------- | --------- |
| simulation | 6.09  | 5.97     | 6.14    | 6.05      |
| physics    | 8.86  | 8.98     | 13.75   | 13.77     |
| instanced  | 95.62 | 96.48    | 105.38  | 105.80    |
| offscreen  | 97.22 | 97.17    | 106.95  | 114.81    |

Immediate presentation has no fixed deadline. The following counts show
intervals longer than a 60 Hz reference across 50,000 measured intervals.
A long interval alone cannot confirm a missed presentation. Windowless
runs have no display deadline.

| Workload  | Off   | Inactive | Rolling | Automatic |
| --------- | ----- | -------- | ------- | --------- |
| instanced | 1,150 | 1,132    | 1,135   | 1,121     |
| offscreen | 977   | 1,001    | 847     | 856       |

### Longer comparisons

One longer comparison repeated the same compiled-out binary after the
other three modes. The control column shows how much timing changed
between those two runs. Every change uses the first run as its reference.
All original pairs remain in the tables above.

| Workload   | Frames  | Metric | Control | Inactive | Rolling | Automatic |
| ---------- | ------- | ------ | ------- | -------- | ------- | --------- |
| simulation | 100,000 | Median | +0.00%  | +2.88%   | +8.57%  | +8.57%    |
| simulation | 100,000 | p99    | +0.00%  | +6.25%   | +10.45% | +12.50%   |
| physics    | 100,000 | Median | +0.93%  | -0.46%   | -0.12%  | -0.23%    |
| physics    | 100,000 | p99    | +1.11%  | +0.09%   | +0.37%  | +0.09%    |
| instanced  | 20,000  | Median | -15.86% | -15.27%  | -15.17% | -17.17%   |
| instanced  | 20,000  | p99    | +0.55%  | +0.33%   | +0.01%  | +1.00%    |
| offscreen  | 20,000  | Median | -4.34%  | -1.54%   | -2.43%  | -4.55%    |
| offscreen  | 20,000  | p99    | +1.60%  | +1.16%   | +2.46%  | +1.42%    |

The instanced control alone became 15.86% faster at the median.
The first offscreen set measured 2.936 ms with recording compiled out
and 6.829 ms in rolling mode. The next compiled-out median was 5.749 ms.
Retain the full range and repeat on a stable display before attributing
the difference to recording. The longer simulation control reproduced its
original median and p99 while both active modes exceeded both targets.

## Optional costs

### Allocation tracking

Ten alternating groups measured 10,000 batches of 128 allocation and free
pairs after 512 warmup batches. Each allocation requested 64 to 176 bytes
in 16-byte increments. The test checked 1,280,000 pairs and 153,600,000
requested bytes per measured run. Values are median paired differences
in nanoseconds per pair, calculated from batch timings.

| Option                 | Compared with       | Median | p99   |
| ---------------------- | ------------------- | ------ | ----- |
| Idle allocator wrapper | Compiled out        | 0.98   | 1.63  |
| Startup accounting     | Idle wrapper        | 3.74   | 5.37  |
| Allocation totals      | Idle wrapper        | 9.93   | 12.53 |
| Scope attribution      | Idle wrapper        | 10.26  | 13.84 |
| Size filter, no walks  | Idle wrapper        | 9.28   | 11.56 |

Sampling every 8,192 eligible requests selected 157 stacks per run. Its
paired median difference from filtering alone ranged from −0.97 to
+4.23 ns. A second test measured 256 allocations per run so that full
tracing fit the bounded stack table. Across 20 alternating groups, the
median extra time per pair over a filter excluding every allocation was
0.41 ns for one walk in 16 and 39.88 ns for every walk. Restricting full
tracing to the active scope selected the same 256 requests and changed the
median by −4.80 ns. These short samples are sensitive to clock granularity.

### Memory and queue capacity

An isolated counting allocator measured peak additional live requested
bytes from preparation through finalization. Three processes per mode
emitted 16,384 application counters in 64 batches for each active run.
These totals exclude device allocations, driver memory and thread stacks.
They overlap the process memory figures above.

| Configuration              | Peak additional bytes |
| -------------------------- | --------------------- |
| Prepared and idle          | 1,702                 |
| Rolling                    | 6,564,903             |
| Automatic                  | 6,564,911             |
| Continuous                 | 2,654,167             |
| Rolling with eight saves   | 12,716,102            |

A second check ran six consecutive sessions per mode in one process.
After each stop, rolling returned to the initial live byte count.
The save workload retained 48 bytes after the first session and the same
48 bytes after each subsequent session. Neither series showed growth.

With the consumer deliberately paused, the original simulation queue
accepted 1,024 of 1,054 events. Assigning its single producer the entire
default budget let it retain all 10,000 events without a drain. In a
separate saturation check, event 16,385 produced exactly one reported gap.
These controlled tests predate the consumer sampling below.

### Recorder buffer usage

Revision `9348aec` adds occupancy measurements to ordinary recordings.
The following windowless results use five matched sets per workload and
length. Each set included compiled-out, inactive, rolling and automatic
runs. All 40 active recordings passed the zero-loss and coverage checks.
The long runs filled and wrapped their rolling history. The queues still
had space when sampled. The table reports the largest sampled process
resident set size (RSS) in each group.

| Scene      |   Steps | Mode      | Queue peak       | History peak     | Reserved bytes | Peak RSS (MiB) |  Median |      p99 |
| ---------- | ------: | --------- | ---------------- | ---------------- | -------------: | -------------: | ------: | -------: |
| Simulation |  10,000 | Rolling   | 725 of 16,384    | 10,003 of 45,590 |      7,072,160 |           6.20 |  +7.69% |  +21.60% |
| Simulation |  10,000 | Automatic | 730 of 16,384    | 10,003 of 45,590 |      7,072,160 |           6.12 |  +7.69% | +113.43% |
| Simulation | 100,000 | Rolling   | 749 of 16,384    | 45,590 of 45,590 |      7,072,160 |          15.80 |  +7.69% |  +41.90% |
| Simulation | 100,000 | Automatic | 752 of 16,384    | 45,590 of 45,590 |      7,072,160 |          15.77 |  +7.69% |  +84.00% |
| Physics    |  10,000 | Rolling   | 140 of 8,192     | 40,003 of 45,590 |      6,089,120 |          13.94 |  +1.24% |   +6.80% |
| Physics    |  10,000 | Automatic | 144 of 8,192     | 40,003 of 45,590 |      6,089,120 |          13.95 |  +1.01% |   +2.30% |
| Physics    | 100,000 | Rolling   | 144 of 8,192     | 45,590 of 45,590 |      6,089,120 |          16.42 |  +0.46% |   −5.44% |
| Physics    | 100,000 | Automatic | 144 of 8,192     | 45,590 of 45,590 |      6,089,120 |          16.41 |  +0.45% |   +0.68% |

Queue peak is the largest occupancy the consumer observed at the start
of a drain. Bursts between samples can exceed it. History peak counts
retained entries. Reserved bytes include the producer rings and active
history. The operating system can leave untouched pages nonresident, so
reservations may exceed the sampled process RSS.
These measurements overlap. Do not add them together.

The timing columns use the median of five paired changes relative to
the compiled-out build. At 10,000 steps, inactive simulation added 5.11%
at the median and 13.74% at p99. Inactive physics added 1.24% and 0.96%.
At 100,000 steps the values were 7.69% and 79.74% for simulation and
0.22% and −4.63% for physics. Three identical-binary comparisons at
10,000 steps gave simulation p99 medians from −3.66% to +94.50%.
Simulation exceeded the advisory targets. The p99 variation prevents
attributing the entire change to recording.

Revision `b71cd65` also passed one instanced rendering set before
integration. Each mode presented 10,257 frames. Both active modes
retained 10,257 GPU pass durations with zero gaps. The verifier discarded
four attempts that lost visibility, including one with 748 lost runtime
events. This limited check establishes presentation accounting only.
The [integrated matrix](#windowed-results) covers both rendering scenes.

### Storage and audio

Six alternating groups ran each storage mode with eight batches of
2,048 counters. The save test waited for completion outside the measured
producer loop. Each request took a median 0.35 microseconds to enqueue
and 3.87 ms to finish. Median elapsed time including setup and shutdown
was 1.03 ms for rolling, 30.63 ms with eight saves and 1.92 ms for
continuous recording. Reopening the continuous output verified all
16,384 records across four segments. Median detail throughput was
156.67 MiB/s for repeated saves and 310.56 MiB/s for continuous output.
These short writes include filesystem buffering.

Six matched audio comparisons changed the volume of a test context in
128 batches of 256 operations. Detailed recording added a median
31.41 ns per operation over standard audio monitoring. This measures
application control calls. The fixture opens no device.

### Earlier subsystem checks

These narrower measurements come from earlier revisions. They provide
context for enabling each option and use different workloads from the
standard comparisons.

- Runtime detail at `e04f963` increased the median by 0.67% over the
  compiled-out control across six paired 10,000-frame runs. Standard
  recording increased it by 0.14%.
- Render detail at `956eb29` changed median encoding time from 93.38 to
  110.07 microseconds for instancing and from 62.74 to 56.02 microseconds
  for two passes. Five groups per scene measured 512 intervals each.
  Paired changes varied in sign.
- Physics detail at `29092dc` increased the median by 1.16% over the
  compiled-out control across ten pairs. Standard recording increased it
  by 0.52%.
- The Metal draw-timing check at `8df2e13` exercised the unsupported
  capability path. Native per-draw timing costs require compatible
  hardware. Overlay costs require native user interface support.

## Reproduction

Run the [benchmark driver](../scripts/profiler_overhead.py) from the
workspace root with a fresh output directory for each workload. Keep the
desktop visible throughout the two rendering batches. The driver
supervises one process at a time with a sampled 768 MiB limit. Inspect
`report.json` alongside the raw samples and session summaries.

```sh
for scene in simulation physics instanced offscreen
do
  python3 -B scripts/profiler_overhead.py --scene "$scene" \
    --output ".cache/performance/$scene" --pairs 5 --frames 10000 || exit 1
done
```

Use `--control-only` to compare identical binaries. Use
`--occlusion-retries 2` on surface workloads to repeat a full matched set
if a window becomes hidden. On `bb7491b`, instanced set four needed one
full retry and set five needed two. Offscreen and longer repeats on that
revision needed no retries. See the [integrated results](#windowed-results)
for retries on `d7eb3f9`. All other failures stop the driver. Keep raw
sessions local.

For isolated tests, run one release test process per mode in a separate
working directory. The [storage test](../crates/lambda-rs/tests/profiling/launch.rs)
uses `profiling-continuous` with `LAMBDA_STORAGE_BENCH` set to `rolling`,
`saves` or `continuous`. The [audio test](../crates/lambda-rs/src/audio/playback/measurements.rs)
uses `audio-playback,profiling-audio-detail` with `LAMBDA_AUDIO_BENCH`
set to `recording` or `detail`.

```sh
LAMBDA_STORAGE_BENCH=saves cargo test --release -p lambda-rs \
  --features profiling-continuous --test integration \
  profiling::launch::storage_overhead -- --ignored --exact --nocapture
LAMBDA_AUDIO_BENCH=detail cargo test --release -p lambda-rs --lib \
  --features audio-playback,profiling-audio-detail \
  audio::playback::context::measurements::playback_operation_overhead \
  -- --ignored --exact --nocapture
```

## Changelog

- 2026-12-21 (v0.1.3) — Record the integrated rendering matrix, hosted
  verification and the Windows retry.

- 2026-12-21 (v0.1.2) — Report recorder buffer occupancy, reservation sizes,
  repeat measurements and the limited pre-integration presentation check.

- 2026-12-21 (v0.1.1) — Repeat the four workloads and longer controls
  after restoring rolling and automatic self time. Include the captured
  submission delay and repeated heap, memory, save and audio measurements.

- 2026-12-21 (v0.1.0) — Record the four workload comparisons, timing
  variability, memory limits and isolated optional costs.
