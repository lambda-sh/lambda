"""Run the headless profiler checks and publish only compact comparison reports."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

import ci_features
import profiler_overhead
import run_benchmarks

PLATFORM_PROBE = "wgpu::gpu::headless::headless_draw_clock"
ENGINE_PROBE = "render::encoder::draw_tests::headless_profiler_draws"


def probe_lines(log, test_name):
    """Remove the expected test's inline libtest prefix when execution is serialized."""
    prefix = f"test {test_name} ... "
    return [line.removeprefix(prefix) for line in log.splitlines()]


def check_probe(log, software):
    """Prevent empty selections and capability-only results from passing."""
    lines = probe_lines(log, PLATFORM_PROBE)
    if not any(line.startswith("test result: ok. 1 passed;") for line in lines):
        raise ValueError("expected exactly one passing device test")
    adapter, = [line for line in lines if line.startswith("adapter=")]
    ticks, = [json.loads(line.split("ticks=", 1)[1]) for line in lines
              if line.startswith("headless pixels=white ticks=")]
    if software and not adapter.endswith("draw=Available"):
        raise ValueError("software rendering must support draw timestamps")
    if adapter.endswith("draw=Available"):
        if len(ticks) != 3 or any(type(value) is not int or value <= 0 for value in ticks):
            raise ValueError("expected three positive draw durations")
    elif ticks or not adapter.endswith("draw=Unsupported"):
        raise ValueError("unexpected draw timestamp result")
    return {"adapter": adapter, "draw_ticks": ticks}


def check_recording(log, capable):
    """Require pass-only, detailed, deliberately exhausted and restarted sessions."""
    lines = probe_lines(log, ENGINE_PROBE)
    if not any(line.startswith("test result: ok. 1 passed;") for line in lines):
        raise ValueError("expected exactly one passing engine test")
    records = [line for line in lines if line.startswith("profiled ")]
    expected = [
        "profiled detail=false overflow=false passes=2 draws=0 exhausted=0",
        f"profiled detail=true overflow=false passes=2 draws={6 if capable else 0} exhausted=0",
        f"profiled detail=true overflow=true passes=2 draws={64 if capable else 0} exhausted={4 if capable else 0}",
    ]
    if records != [*expected, expected[1]]:
        raise ValueError(f"incomplete draw recording checks: {records}")
    return records


def probe(root):
    """Run one isolated device check on a private texture without a surface."""
    software = os.environ.get("LAMBDA_REQUIRE_SOFTWARE_DRAWS") == "1"
    inventory = ci_features.cargo_inventory()
    feature_sets = {scope: ci_features.selection(inventory, scope, "full")
                    for scope in ("platform", "engine")}
    for scope in feature_sets:
        ci_features.verify(inventory, scope, "full", system=sys.platform)
    command = [
        "cargo", "test", "--locked", "-p", "lambda-rs-platform", "--features",
        ",".join(feature_sets["platform"]), "--lib", PLATFORM_PROBE,
        "--", "--exact", "--ignored", "--nocapture",
    ]
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            text=True, timeout=900)
    print(result.stdout, flush=True)
    result.check_returncode()
    evidence = check_probe(result.stdout, software)
    command = [
        "cargo", "test", "--locked", "-p", "lambda-rs", "--features",
        ",".join(feature_sets["engine"]), "--lib", ENGINE_PROBE,
        "--", "--exact", "--ignored", "--nocapture",
    ]
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            text=True, timeout=900)
    print(result.stdout, flush=True)
    result.check_returncode()
    evidence["recordings"] = check_recording(result.stdout, bool(evidence["draw_ticks"]))
    evidence["revision"] = profiler_overhead.environment()["revision"]
    evidence["software_required"] = software
    evidence["cargo_features"] = feature_sets
    (root / "device.json").write_text(json.dumps(evidence, indent=2) + "\n")


def main():
    """Reuse the controlled workloads. Keep raw measurements local to the job."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    options = parser.parse_args()
    root = options.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    with run_benchmarks.exclusive_run():
        probe(root)
    for scene in ("simulation", "physics"):
        subprocess.run([sys.executable, "-B", str(Path(profiler_overhead.__file__)),
                        "--scene", scene, "--output", str(root / scene)], check=True)
        report = json.loads((root / scene / "report.json").read_text())
        if len(report["pairs"]) != 5 or report["control_only"] or report["rejected_sets"]:
            raise ValueError(f"incomplete comparison for {scene}")
        print(f"Verified {scene} on {sys.platform} with five complete sets", flush=True)


if __name__ == "__main__":
    main()
