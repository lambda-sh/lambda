"""Run matched release benchmarks against the compiled-out engine.

From the workspace root on physical hardware, run
python3 scripts/testing/profiler_overhead.py --scene simulation --output .cache/simulation
Use --scene instanced or --scene offscreen with a visible desktop and a GPU
supporting pass timestamps. Keep the window visible throughout each batch.
Use --occlusion-retries 2 to restart a hidden surface set at most twice.
Use --control-only to measure variation between identical compiled-out runs.
Use --frames 100000 to repeat noisy measurements over a longer window.
Use a fresh directory for each repeat. Keep the JSON reports and raw sessions
together. Timing targets are advisory. Invalid runs, including incomplete
measurements and unexpected event loss, exit nonzero.
"""

import argparse
import json
from pathlib import Path
import platform
import re
import signal
from statistics import median
import subprocess
import sys

import ci_features
import run_benchmarks

FRAMES = 10_000
# Fixed simulation outputs, checked separately in the compiled-out controls.
CHECKSUMS = {10_000: "d7ab1d54666a0096", 100_000: "9dbbe0f2960c3ef3"}
WARMUP = 256
MODES = ("off", "inactive", "rolling", "automatic")
SURFACES = ("instanced", "offscreen")
TARGETS = {"median": 1, "p99": 3}


def distribution(intervals, frames=FRAMES):
    """Recompute nearest-rank percentiles directly from unsmoothed intervals."""
    if len(intervals) != frames or any(type(n) is not int or n <= 0 for n in intervals):
        raise ValueError(f"expected {frames} positive nanosecond intervals")
    ordered = sorted(intervals)
    return {
        "median_ns": ordered[(frames + 1) // 2 - 1],
        "p99_ns": ordered[(99 * frames + 99) // 100 - 1],
        "worst_ns": ordered[-1],
        "slowest_frame": intervals.index(ordered[-1]) + 1,
    }


def compare(control, candidate, frames=FRAMES):
    """Use exact integer comparisons at the limits. Round only for display."""
    before = distribution(control, frames)
    after = distribution(candidate, frames)
    result = {"within_targets": True}
    for name, limit in TARGETS.items():
        key = name + "_ns"
        difference = after[key] - before[key]
        result[name + "_percent"] = 100 * difference / before[key]
        if 100 * difference > limit * before[key]:
            result["within_targets"] = False
    return result


def verify_buffers(summary):
    """Check observed buffer pressure independently of process memory."""
    settings = summary["metadata"]
    buffers = summary.get("buffers") or {}
    peaks = buffers.get("queue_peaks")
    capacity = buffers.get("queue_capacity")
    if (type(capacity) is not int or capacity != settings.get("capacity")
            or not isinstance(peaks, list) or len(peaks) != settings.get("threads")
            or not any(peaks)
            or any(type(value) is not int or not 0 <= value <= capacity for value in peaks)):
        raise ValueError("missing or invalid producer queue occupancy")
    detail = buffers.get("detail_capacity")
    peak = buffers.get("detail_peak")
    if (type(detail) is not int or type(peak) is not int
            or not 0 < peak <= detail <= settings.get("max_events", 0)):
        raise ValueError("missing or invalid detail occupancy")
    for field in ("queue_bytes", "detail_bytes"):
        if type(buffers.get(field)) is not int or buffers[field] <= 0:
            raise ValueError(f"missing or invalid recorder storage {field}")


def verify_recording(summary, scene, mode, frames=FRAMES):
    """Reject fast runs with missing probes, partial coverage or lost samples."""
    if summary["gaps"]:
        lost = sum(gap["count"] for gap in summary["gaps"])
        raise ValueError(f"lost {lost} events in {scene} {mode}")
    verify_buffers(summary)
    settings = summary["metadata"]
    threshold = 50_000_000 if mode == "automatic" else None
    if (settings["mode"] != mode or settings["threshold_ns"] != threshold
            or settings["detail"] != []):
        raise ValueError("unexpected capture mode, trigger threshold or detail")
    if scene in SURFACES:
        required = ["runtime", "render", "gpu"]
    else:
        stream, key = {
            "simulation": ("application", "benchmark.simulation"),
            "physics": ("physics", "physics.step"),
        }[scene]
        required = [stream]
    for source in [*required, "resources"]:
        status = "sampled" if source == "resources" else "complete"
        if source not in settings["streams"] or not any(
            row["stream"] == source and row["status"] == status
            and row["start_ns"] == 0 and row["end_ns"] == summary["elapsed_ns"]
            for row in summary["coverage"]
        ):
            raise ValueError(f"incomplete {source} coverage")
    # Session totals must survive eviction of earlier events. A measured
    # zero is valid when children account for the whole interval.
    for scope in summary["scopes"]:
        if scope.get("self_ns") is None:
            raise ValueError(
                f"missing self time for metric {scope['metric']} in {scene} {mode}"
            )
    memory = summary["process_memory"]
    if memory["reading"]["status"] != "sampled" or memory["interval_ns"] != 10**9:
        raise ValueError("missing standard process memory sample")
    if scene in SURFACES:
        verify_render(summary, scene, frames)
        return
    identifiers = [metric["id"] for metric in summary["metrics"]
                   if metric["stream"] == stream and metric["key"] == key]
    counts = [row["count"] for row in summary["scopes"] if row["metric"] in identifiers]
    if counts != [frames]:
        raise ValueError(f"expected {frames} {key} scopes, got {counts}")


def verify_physics(summary, frames, collisions):
    """Check measured totals against the events drained by the actual world."""
    names = {metric["id"]: metric["key"] for metric in summary["metrics"]
             if metric["stream"] == "physics"}
    counts = {names[row["metric"]]: (row["samples"], row["value"])
              for row in summary["counters"] if row["metric"] in names}
    for key, value in [("physics.steps", frames), ("physics.bodies", 65),
                       ("physics.collisions", collisions)]:
        if counts.get(key) != (frames, value):
            raise ValueError(f"expected {frames} samples and value {value} for {key}")


def verify_render(summary, scene, frames):
    """Check all updates including warmup and the final closing presentation."""
    updates = frames + WARMUP + 1
    offscreen = scene == "offscreen"
    names = {metric["id"]: metric["key"] for metric in summary["metrics"]}
    counts = {names[row["metric"]]: row["value"] for row in summary["counters"]}
    expected = {
        "runtime.updates": updates, "runtime.submissions": updates,
        "runtime.presentations": updates, "render.acquire_attempts": updates,
        "render.draws": updates * (2 if offscreen else 1),
        "render.instances": updates * (2 if offscreen else 100),
        "render.failed_lists": 0, "render.skipped": 0, "render.rejected": 0,
    }
    for name, value in expected.items():
        if counts.get(name) != value:
            raise ValueError(f"expected {value} for {name}, got {counts.get(name)}")
    if "memory.logical.depth_bytes" not in counts or (
            offscreen and "memory.logical.resolve_bytes" not in counts):
        raise ValueError("missing logical render target measurements")
    scopes = {names[row["metric"]]: row["count"] for row in summary["scopes"]}
    for name in ("render.acquire", "render.encode", "render.submit", "render.present"):
        if scopes.get(name) != updates:
            raise ValueError(f"missing CPU phase {name}")
    passes = summary.get("gpu", {})
    if set(passes) != ({"surface", "offscreen"} if offscreen else {"surface"}):
        raise ValueError("expected one set of GPU timings per render pass")
    missing = ("invalid", "lost", "timed_out", "exhausted", "unsupported", "disabled")
    for name, timing in passes.items():
        if (timing["measured"] != updates or timing["total_ns"] <= 0
                or any(timing[key] != 0 for key in missing)):
            raise ValueError(f"incomplete timing for {name}: {timing}")


def verify_inputs(run, scene, mode, frames):
    """Cross-check the recorded workload and the independent frame timer."""
    if (run["scene"], run["mode"], run["warmup_frames"], run["frames"]) != (
            scene, mode, WARMUP, frames):
        raise ValueError("wrong scene, mode, warmup or frame count")
    timings = distribution(run["intervals_ns"], frames)
    if any(run[key] != value for key, value in timings.items()):
        raise ValueError("reported percentiles differ from the measured frames")
    if scene in SURFACES:
        if run["updates"] != frames + WARMUP + 1 or run["presentations"] != run["updates"]:
            raise ValueError("missing visible presentation")
        for key in ("viewport", "resolution"):
            if len(run[key]) != 2 or any(type(n) is not int or n <= 0 for n in run[key]):
                raise ValueError(f"invalid {key}")
        if not run["presentation"]:
            raise ValueError("missing negotiated presentation mode")
        timings["active"] = distribution(run["active_ns"], frames)
        if any(work > elapsed for work, elapsed in zip(run["active_ns"], run["intervals_ns"])):
            raise ValueError("active work exceeds the corresponding frame interval")
        # Immediate presentation has no deadline. Report a fixed reference separately.
        timings["over_60hz_interval"] = sum(t * 60 > 10**9 for t in run["intervals_ns"])
        timings["frames_per_second"] = frames * 10**9 / sum(run["intervals_ns"])
    elif scene == "simulation":
        if (run["seed"], run["bodies"], run["checksum"]) != (
                0x4C414D42, 4096, CHECKSUMS[frames]):
            raise ValueError("simulation workload changed")
    elif (run["bodies"], run["substeps"]) != (65, 4) or run["collisions"] <= 0:
        raise ValueError("physics workload changed")
    return timings


def build(root, name, features):
    """Locate the exact release artifact, even with stale binaries in target."""
    command = ["cargo", "bench", "--locked", "-p", "lambda-rs", "--bench",
               "profiler_overhead", "--no-run", "--message-format=json",
               "--features", ",".join(features)]
    log = root / ("control-build.jsonl" if name == "off" else "standard-build.jsonl")
    with log.open("w") as output:
        subprocess.run(command, check=True, stdout=output)
    with log.open() as source:
        binary, = (item["executable"] for item in map(json.loads, source)
                   if item.get("target", {}).get("name") == "profiler_overhead"
                   and item.get("executable"))
    return str(Path(binary).resolve(strict=True))


class Occluded(RuntimeError):
    """A surface became hidden before all presentations completed."""


def measure(root, executable, scene, mode, label, frames):
    """Keep sessions out of the project's history and supervise the direct child."""
    path = root / f"{label}.json"
    command = [executable, "--scene", scene, "--mode", mode, "--frames", str(frames), "--bench"]
    log = path.with_suffix(".log")
    try:
        with path.open("x") as output, log.open("x") as errors:
            # Allow a display that falls back to vertical sync to finish all frames.
            timeout = 30 + frames // 30 if scene in SURFACES else 120
            peak = run_benchmarks.supervise(command, timeout, 768, cwd=root,
                                            stdout=output, stderr=errors)
    except RuntimeError as failure:
        # Never retry a memory limit, timeout, or invalid recording.
        if scene in SURFACES and str(failure) == f"{executable} exited with status 1":
            with log.open() as errors:
                for line in errors:
                    if re.fullmatch(r"profiler_overhead: update [0-9]+ failed after [0-9]+ "
                                    r"visible presentations: Render error: Surface\(Occluded\)",
                                    line.strip()):
                        raise Occluded(f"{log}: {line.strip()}") from failure
        raise RuntimeError(f"{failure}. See {log}") from failure
    run = json.loads(path.read_text())
    result = verify_inputs(run, scene, mode, frames)
    result["sampled_peak_bytes"] = peak
    capture = run["capture"]
    if mode in ("rolling", "automatic"):
        summary = json.loads((root / capture["directory"] / "summary.json").read_text())
        verify_recording(summary, scene, mode, frames)
        if scene == "physics":
            verify_physics(summary, frames, run["collisions"])
        if scene in SURFACES:
            result["gpu"] = summary["gpu"]
            result["captures"] = summary["capture_count"]
            result["publications"] = summary["last_publication"]["sequence"]
        result.update(session=summary["session"], lost_events=0,
                      buffers=summary["buffers"],
                      process_bytes=summary["process_memory"]["reading"]["bytes"])
        settings = summary["metadata"]
        limits = {key: settings[key] for key in (
            "threads", "capacity", "max_events", "history_ns", "history_bytes", "streams")}
        limits["streams"] = sorted(limits["streams"])
    else:
        if capture is not None:
            raise ValueError("unexpected recording in a control run")
        limits = None
    return run, result, limits


def measure_set(scene, root, binaries, frames, control_only, modes, order, label, workload, settings):
    """Return data only when every mode completes with the same workload."""
    timings = {}
    row = {}
    for mode in order:
        policy = "off" if control_only else mode
        executable = binaries["off" if policy == "off" else "standard"]
        run, row[mode], limits = measure(
            root, executable, scene, policy, f"{label}-{mode}", frames,
        )
        if scene in SURFACES:
            identity = {key: run[key] for key in ("presentation", "resolution", "viewport")}
        else:
            identity = {"checksum": run["checksum"], "collisions": run.get("collisions")}
        if workload is not None and identity != workload:
            raise ValueError("workload output changed between runs")
        workload = identity
        if limits is not None:
            if settings is not None and settings != limits:
                raise ValueError("stream selection or recording limits changed")
            settings = limits
        timings[mode] = run["intervals_ns"]
    for mode in modes[1:]:
        row[mode].update(compare(timings["off"], timings[mode], frames))
    return row, workload, settings


def run_pairs(scene, root, pairs, binaries, frames=FRAMES, control_only=False, occlusion_retries=0):
    """Rotate launch order and retain every matched comparison and its spread."""
    modes = ("off", "control1", "control2", "control3") if control_only else MODES
    rows = []
    rejected = []
    workload = None
    settings = None
    for index in range(pairs):
        offset = index % len(modes)
        order = modes[offset:] + modes[:offset]
        for attempt in range(occlusion_retries + 1):
            label = str(index + 1) if not attempt else f"{index + 1}-retry{attempt}"
            try:
                row, workload, settings = measure_set(
                    scene, root, binaries, frames, control_only, modes, order,
                    label, workload, settings,
                )
            except Occluded as error:
                rejected.append(label)
                print(f"Rejected set {label}. {error}", file=sys.stderr, flush=True)
                if attempt == occlusion_retries:
                    raise
            else:
                rows.append(row)
                break

    spread = {}
    for mode in modes[1:]:
        spread[mode] = {}
        for name in TARGETS:
            key = name + "_percent"
            values = [row[mode][key] for row in rows]
            spread[mode][key] = {
                "min": min(values), "median": median(values), "max": max(values),
                "over_target": sum(value > TARGETS[name] for value in values),
            }
    return {
        **workload, "settings": settings, "pairs": rows, "spread": spread,
        "rejected_sets": rejected,
        "control_only": control_only, "timing_policy": "advisory",
        "within_targets": all(row[mode]["within_targets"] for row in rows for mode in modes[1:]),
    }


def environment():
    """Collect machine and compiler details once for the full batch."""
    cpu = platform.processor()
    if sys.platform == "darwin":
        cpu = subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
    return {
        "cpu": cpu, "system": platform.platform(), "presentation": "windowless",
        "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "compiler": subprocess.check_output(["rustc", "-Vv"], text=True).strip(),
    }


def main():
    """Bind both builds and all raw samples to one machine and compiler."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scene", choices=["simulation", "physics", *SURFACES], required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--pairs", type=int, default=5)
    parser.add_argument("--frames", type=int, choices=sorted(CHECKSUMS), default=FRAMES)
    parser.add_argument("--control-only", action="store_true",
                        help="compare identical binaries to quantify noise")
    parser.add_argument("--occlusion-retries", type=int, choices=range(3), default=0,
                        help="restart the entire matched set if a surface is hidden")
    options = parser.parse_args()
    if options.occlusion_retries and options.scene not in SURFACES:
        parser.error("occlusion retries require a rendering scene")
    if options.pairs < 5:
        parser.error("at least five matched runs are required")
    root = options.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    inventory = ci_features.cargo_inventory()
    configurations = {"off": "control"}
    if not options.control_only:
        configurations["standard"] = "full"
    feature_sets = {name: ci_features.selection(inventory, "engine", configuration)
                    for name, configuration in configurations.items()}
    report = {
        **environment(), "scene": options.scene, "frames": options.frames,
        "warmup": WARMUP, "targets_percent": TARGETS, "cargo_features": feature_sets,
    }
    with run_benchmarks.exclusive_run():
        binaries = {}
        for name, configuration in configurations.items():
            ci_features.verify(inventory, "engine", configuration, system=sys.platform)
            binaries[name] = build(root, name, feature_sets[name])
        if not options.control_only and binaries["off"] == binaries["standard"]:
            raise ValueError("expected separate compiled-out and standard builds")
        report.update(run_pairs(options.scene, root, options.pairs, binaries,
                                options.frames, options.control_only, options.occlusion_retries))
    (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report["spread"], indent=2))
    for mode, changes in report["spread"].items():
        for name, target in TARGETS.items():
            over = changes[name + "_percent"]["over_target"]
            if over:
                print(f"Warning: {options.scene} {mode} exceeded the advisory "
                      f"{target}% {name} target in {over} of {options.pairs} pairs. "
                      f"See {root / 'report.json'}", file=sys.stderr)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, run_benchmarks.interrupt)
    if hasattr(signal, "SIGHUP"):
        signal.signal(signal.SIGHUP, run_benchmarks.interrupt)
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except (KeyError, OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f"Invalid benchmark. {error}")
