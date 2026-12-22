#!/usr/bin/env python3
"""Check interactive demos on a visible desktop with GPU timestamps and audio output."""

import argparse
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from run_benchmarks import exclusive_run, supervise


def launch(directory, demo, mode, detail=None):
    """Start a regular demo without arguments and inspect its files after normal exit."""
    executable = directory / (demo + ".exe" if os.name == "nt" else demo)
    windowed = demo != "sine_wave"
    if windowed:
        print(f"Keep {demo} ({mode}) visible for a few seconds, then close the window.",
              flush=True)

    with TemporaryDirectory(prefix="lambda-native-") as temporary:
        root = Path(temporary)
        sessions = root / "sessions"
        with patch.dict(os.environ, LAMBDA_PROFILE=mode, LAMBDA_PROFILE_DIR=str(sessions)):
            os.environ.pop("LAMBDA_PROFILE_DETAIL", None)
            if detail:
                os.environ["LAMBDA_PROFILE_DETAIL"] = detail
            supervise([str(executable.resolve(strict=True))], timeout=30, memory_mib=768, cwd=root)

        assert not (root / ".cache/lambda/profiles").exists(), "ignored output directory"
        if mode == "off":
            assert not sessions.exists(), f"{demo} recorded while disabled"
            return None

        summary_path, = sessions.glob("*/summary.json")
        summary = json.loads(summary_path.read_text(encoding="utf-8"))
        assert summary["metadata"]["mode"] == mode, demo
        assert not summary["gaps"], (demo, summary["gaps"])
        names = {metric["id"]: metric["key"] for metric in summary["metrics"]}
        counters = {names[row["metric"]]: row["value"] for row in summary["counters"]}
        scopes = {names[row["metric"]]: row["count"] for row in summary["scopes"]}
        assert not {"physics.demo_hitch", "instanced.demo_hitch"}.intersection(names.values())
        if windowed:
            updates = counters["runtime.updates"]
            assert updates >= 8, "leave the window open longer"
            presentations = counters["runtime.presentations"]
            assert presentations == updates, (
                f"{demo} presented {presentations:g} times in {updates:g} updates, "
                "keep the window visible"
            )
            progress = f"{updates:g} updates"
        else:
            progress = f"{counters['audio.callbacks']:g} callbacks"

        if mode == "manual":
            trace = json.loads(summary_path.with_name("trace.json").read_text(encoding="utf-8"))
            assert trace["traceEvents"] and not trace["lambda"]["gaps"], demo
        print(f"Verified {demo} in {mode} mode ({progress})")
        return counters, scopes, summary.get("gpu", {})


def verify(directory):
    """Keep the normal workload and compare independent native measurements."""
    for demo in ["instanced_quads", "offscreen_post", "physics_collision_events_2d"]:
        launch(directory, demo, "off")

    counters, scopes, _ = launch(directory, "instanced_quads", "manual", "render,render-errors")
    updates = counters["runtime.updates"]
    assert counters["render.draws"] == scopes["render.command.draw_indexed"] == updates
    assert counters["render.instances"] == 100 * updates
    assert counters["render.backend_checks"] > 0 and counters["render.backend_errors"] == 0

    counters, _, passes = launch(directory, "offscreen_post", "manual", "gpu")
    updates = counters["runtime.updates"]
    assert counters["render.draws"] == 2 * updates
    assert set(passes) == {"offscreen-pass", "post-pass"}
    for timing in passes.values():
        assert timing["measured"] == updates and timing["total_ns"] > 0, timing
        assert "draw_support" in timing

    counters, scopes, _ = launch(directory, "physics_collision_events_2d", "manual", "physics")
    assert counters["physics.steps"] == scopes["physics.step"] > 0
    assert scopes["physics.substep"] == 4 * scopes["physics.step"]
    assert counters["physics.bodies"] == 2

    # Cross both former injection points without synthesizing a stall or a launch.
    counters, _, _ = launch(directory, "instanced_quads", "automatic")
    assert counters["render.draws"] == counters["runtime.updates"]
    assert counters["render.instances"] == 100 * counters["runtime.updates"]
    counters, scopes, _ = launch(directory, "physics_collision_events_2d", "automatic")
    assert counters["runtime.updates"] >= 90, "leave the physics window open longer"
    assert "physics.substep" not in scopes, "detail must remain opt-in"

    counters, scopes, _ = launch(directory, "sine_wave", "manual")
    assert scopes["audio.enumerate_devices"] == scopes["audio.device_init"] == 1
    assert counters["audio.callbacks"] > 0


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization to enable verification checks")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory containing the four demo binaries")
    with exclusive_run():
        verify(parser.parse_args().directory)
