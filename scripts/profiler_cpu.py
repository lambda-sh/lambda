"""Run the headless profiler checks and publish only compact comparison reports."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

import profiler_overhead
import run_benchmarks


def check_probe(log, software):
    """Prevent empty selections and capability-only results from passing."""
    lines = log.splitlines()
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


def probe(root):
    """Run one isolated device check on a private texture without a surface."""
    software = os.environ.get("LAMBDA_REQUIRE_SOFTWARE_DRAWS") == "1"
    command = [
        "cargo", "test", "--locked", "-p", "lambda-rs-platform", "--features",
        "profile-gpu-draw-timestamps", "--lib", "wgpu::gpu::headless::headless_draw_clock",
        "--", "--exact", "--ignored", "--nocapture",
    ]
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            text=True, timeout=900)
    print(result.stdout, flush=True)
    result.check_returncode()
    evidence = check_probe(result.stdout, software)
    evidence["revision"] = profiler_overhead.environment()["revision"]
    evidence["software_required"] = software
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
