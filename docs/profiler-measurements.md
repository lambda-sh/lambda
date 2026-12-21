---
title: "Lambda Profiler Performance Measurements"
document_id: "profiler-measurements-2026-12-21"
status: "living"
created: "2026-12-21T17:59:19Z"
last_updated: "2026-12-21T17:59:19Z"
version: "0.1.0"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "1b902b66752e975c1a928696602c0be7ea217aaf"
owners: ["lambda-sh"]
reviewers: ["engine", "rendering"]
tags: ["report", "profiling", "performance"]
---

# Lambda Profiler Performance Measurements

## Findings

The four standard workloads retained every required measurement in the
accepted runs. Timing varied enough to exceed the [advisory targets](specs/runtime/profiler.md#performance-considerations)
even in some comparisons of identical binaries. These measurements do
not establish a general overhead guarantee.

- Across 40 accepted rendering runs, the 20 active sessions retained
  **307,710 graphics processing unit (GPU) pass durations**. Each active
  session includes 256 warmup presentations, 10,000 measured intervals
  and one closing presentation.
- Across 40 accepted windowless runs, the 20 active sessions recorded
  **200,000 steps**. Each step produced one simulation or physics scope.
- In the third physics comparison, automatic capture increased the
  99th percentile (p99) from 48.000 to 229.333 microseconds. Its worst
  interval was 6.687 ms. The longer repeat had a worst automatic interval
  of 0.096 ms. The cause of the original delay remains unresolved.

## Standard workloads

The December 21, 2026 runs used an Apple M4 Max, macOS 27.0, Metal and
Rust 1.100.1 in release mode. The rendering matrix used `c326735`.
The windowless matrix and longer comparisons used `1b902b6`. The latter
commit changed only the simulation benchmark and its regression test.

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

| Workload   | Mode      | Median | Range             | Over 1% |
| ---------- | --------- | ------ | ----------------- | ------- |
| simulation | inactive  | +2.88% | -20.01% to +5.86% | 4       |
| simulation | rolling   | +5.76% | -26.14% to +8.75% | 4       |
| simulation | automatic | +2.88% | -36.93% to +8.75% | 4       |
| physics    | inactive  | +1.02% | -0.79% to +2.92%  | 3       |
| physics    | rolling   | +0.11% | -1.92% to +0.45%  | 0       |
| physics    | automatic | +0.11% | -1.92% to +2.69%  | 2       |
| instanced  | inactive  | -0.33% | -1.88% to +0.36%  | 0       |
| instanced  | rolling   | -2.00% | -4.91% to +4.08%  | 1       |
| instanced  | automatic | -0.13% | -4.17% to +2.32%  | 1       |
| offscreen  | inactive  | +0.06% | -6.76% to +0.21%  | 0       |
| offscreen  | rolling   | +0.51% | -8.42% to +2.24%  | 2       |
| offscreen  | automatic | -4.33% | -15.97% to +2.32% | 1       |

| Workload   | Mode      | p99    | Range               | Over 3% |
| ---------- | --------- | ------ | ------------------- | ------- |
| simulation | inactive  | +5.95% | -22.58% to +11.09%  | 3       |
| simulation | rolling   | +7.97% | -34.40% to +13.33%  | 4       |
| simulation | automatic | +3.98% | -43.02% to +13.33%  | 3       |
| physics    | inactive  | -0.78% | -15.10% to +6.77%   | 1       |
| physics    | rolling   | +0.00% | -12.70% to +6.86%   | 2       |
| physics    | automatic | +5.28% | -12.32% to +377.78% | 3       |
| instanced  | inactive  | -0.37% | -2.25% to +0.89%    | 0       |
| instanced  | rolling   | +2.16% | -3.21% to +6.89%    | 1       |
| instanced  | automatic | -0.58% | -3.84% to +0.17%    | 0       |
| offscreen  | inactive  | -0.57% | -3.15% to +2.50%    | 0       |
| offscreen  | rolling   | +0.98% | -3.68% to +2.47%    | 0       |
| offscreen  | automatic | +1.11% | -3.32% to +2.79%    | 0       |

### Frame times and memory

Times are in microseconds. Median, active and p99 columns show the median
of the five run values. The worst interval and the peak sampled resident
memory in mebibytes (MiB) are maxima across those runs. The process sampler
can miss short peaks. Active work in the windowless loop spans the whole
interval. In the renderer it includes surface acquisition and submission
and excludes time between callbacks.

| Workload   | Mode      | Median    | Active    | p99        | Worst      |
| ---------- | --------- | --------- | --------- | ---------- | ---------- |
| simulation | off       | 1.458     | 1.458     | 2.042      | 12.250     |
| simulation | inactive  | 1.500     | 1.500     | 2.125      | 15.792     |
| simulation | rolling   | 1.541     | 1.541     | 2.167      | 17.875     |
| simulation | automatic | 1.500     | 1.500     | 2.167      | 14.917     |
| physics    | off       | 36.917    | 36.917    | 48.000     | 149.167    |
| physics    | inactive  | 36.958    | 36.958    | 48.000     | 120.167    |
| physics    | rolling   | 36.667    | 36.667    | 47.541     | 175.167    |
| physics    | automatic | 36.209    | 36.209    | 47.333     | 6,687.375  |
| instanced  | off       | 7,868.667 | 7,791.209 | 15,489.625 | 21,989.042 |
| instanced  | inactive  | 7,859.417 | 7,787.250 | 15,406.083 | 21,606.417 |
| instanced  | rolling   | 7,711.458 | 7,621.875 | 15,506.500 | 32,370.708 |
| instanced  | automatic | 7,838.375 | 7,751.500 | 15,180.875 | 28,359.833 |
| offscreen  | off       | 7,736.209 | 7,657.084 | 15,533.583 | 21,932.375 |
| offscreen  | inactive  | 7,631.833 | 7,557.500 | 15,327.375 | 21,415.500 |
| offscreen  | rolling   | 7,454.458 | 7,377.000 | 15,741.208 | 31,790.292 |
| offscreen  | automatic | 7,424.667 | 7,341.459 | 15,773.750 | 34,798.583 |

Peak sampled resident memory in MiB includes the entire process.

| Workload   | Off   | Inactive | Rolling | Automatic |
| ---------- | ----- | -------- | ------- | --------- |
| simulation | 7.67  | 6.05     | 6.11    | 6.05      |
| physics    | 8.84  | 9.03     | 13.72   | 14.38     |
| instanced  | 96.16 | 96.98    | 105.69  | 105.83    |
| offscreen  | 96.61 | 97.14    | 106.88  | 108.38    |

Immediate presentation has no fixed deadline. The following counts show
intervals longer than a 60 Hz reference across 50,000 measured intervals.
A long interval alone cannot confirm a missed presentation. Windowless
runs have no display deadline.

| Workload  | Off | Inactive | Rolling | Automatic |
| --------- | --- | -------- | ------- | --------- |
| instanced | 209 | 172      | 283     | 192       |
| offscreen | 288 | 290      | 309     | 294       |

### Longer comparisons

One longer comparison repeated the same compiled-out binary after the
other three modes. The control column shows how much timing changed
between those two runs. Every change uses the first run as its reference.
All original pairs remain in the tables above.

| Workload   | Frames  | Metric | Control | Inactive | Rolling | Automatic |
| ---------- | ------- | ------ | ------- | -------- | ------- | --------- |
| simulation | 100,000 | Median | +2.81%  | +5.69%   | +8.57%  | +8.50%    |
| simulation | 100,000 | p99    | -2.06%  | +4.06%   | +10.19% | +10.19%   |
| physics    | 100,000 | Median | +0.47%  | +1.52%   | +1.87%  | +2.45%    |
| physics    | 100,000 | p99    | +0.53%  | +0.18%   | +0.80%  | +1.78%    |
| instanced  | 20,000  | Median | -21.81% | -23.46%  | -18.25% | -22.59%   |
| instanced  | 20,000  | p99    | -0.03%  | +2.01%   | +1.35%  | +1.69%    |
| offscreen  | 20,000  | Median | -8.14%  | -4.00%   | -1.93%  | -5.54%    |
| offscreen  | 20,000  | p99    | -0.06%  | -0.13%   | -0.63%  | -1.41%    |

The instanced control alone became 21.81% faster at the median.
The negative rendering deltas cannot establish that profiling speeds
up rendering. The simulation showed positive overhead even on the
longer run. Further measurement is warranted before enforcing a budget.

## Optional costs

### Allocation tracking

Ten alternating groups measured 10,000 batches of 128 allocation and free
pairs after 512 warmup batches. Each allocation requested 64 to 176 bytes
in 16-byte increments. The test checked 1,280,000 pairs and 153,600,000
requested bytes per measured run. Values are median paired differences
in nanoseconds per pair, calculated from batch timings.

| Option                 | Compared with       | Median | p99   |
| ---------------------- | ------------------- | ------ | ----- |
| Idle allocator wrapper | Compiled out        | 0.81   | 0.82  |
| Startup accounting     | Idle wrapper        | 4.73   | 6.84  |
| Allocation totals      | Idle wrapper        | 9.93   | 13.02 |
| Scope attribution      | Idle wrapper        | 9.28   | 13.02 |
| Size filter, no walks  | Idle wrapper        | 9.60   | 12.53 |

Sampling every 8,192 eligible requests selected 157 stacks per run. Its
paired median difference from filtering alone ranged from −1.30 to
+1.30 ns. A second test measured 256 allocations per run so that full
tracing fit the bounded stack table. Across 20 alternating groups, the
median extra time per pair over a filter excluding every allocation was
6.19 ns for one walk in 16 and 47.77 ns for every walk. Restricting full
tracing to the active scope selected the same 256 requests and changed the
median by 0.57 ns. These short samples are sensitive to clock granularity.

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
| Continuous                 | 2,654,005             |
| Rolling with eight saves   | 12,716,102            |

A second check ran six consecutive sessions per mode in one process.
After each stop, rolling returned to the initial live byte count.
The save workload retained 48 bytes after the first session and the same
48 bytes after each subsequent session. Neither series showed growth.

With the consumer deliberately paused, the original simulation queue
accepted 1,024 of 1,054 events. Assigning its single producer the entire
default budget let it retain all 10,000 events without a drain. In a
separate saturation check, event 16,385 produced exactly one reported gap.
These are controlled capacity tests. The ordinary frame runs did not
sample queue occupancy.

### Storage and audio

Six alternating groups ran each storage mode with eight batches of
2,048 counters. The save test waited for completion outside the measured
producer loop. Each request took a median 0.40 microseconds to enqueue
and 3.80 ms to finish. Median elapsed time including setup and shutdown
was 1.04 ms for rolling, 30.60 ms with eight saves and 1.95 ms for
continuous recording. Reopening the continuous output verified all
16,384 records across four segments. Median detail throughput was
156.88 MiB/s for repeated saves and 305.43 MiB/s for continuous output.
These short writes include filesystem buffering.

Six matched audio comparisons changed the volume of a test context in
128 batches of 256 operations. Detailed recording added a median
33.49 ns per operation over standard audio monitoring. This measures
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
if a window becomes hidden. The primary runs retained two rejected sets,
one per scene. Each succeeded on the first full retry. All other failures
stop the driver. Keep raw sessions local.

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

- 2026-12-21 (v0.1.0) — Record the four workload comparisons, timing
  variability, memory limits and isolated optional costs.
