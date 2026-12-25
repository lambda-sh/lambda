"""Verify timing warnings and mandatory benchmark validation."""

import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import profiler_cpu
import profiler_overhead as budget


def frames(median, tail):
    """Place the first tail sample at the exact nearest-rank p99 index."""
    return [median] * 9899 + [tail] * 101


def recording():
    """Minimal evidence for a complete windowless recording."""
    return {
        "gaps": [], "elapsed_ns": 40_000_000,
        "metadata": {
            "mode": "rolling", "detail": [], "threshold_ns": None,
            "threads": 2, "capacity": 64, "max_events": 512,
            "streams": ["application", "resources", "runtime"],
        },
        "buffers": {
            "queue_capacity": 64, "queue_peaks": [64, 0], "queue_bytes": 8192,
            "detail_capacity": 256, "detail_peak": 100, "detail_bytes": 20480,
        },
        "process_memory": {"interval_ns": 10**9, "reading": {"status": "sampled", "bytes": 1024}},
        "coverage": [
            {"stream": stream, "start_ns": 0, "end_ns": 40_000_000, "status": status}
            for stream, status in [("application", "complete"), ("resources", "sampled")]
        ],
        "metrics": [{"id": 7, "key": "benchmark.simulation", "stream": "application"}],
        "scopes": [{"metric": 7, "count": 10_000, "self_ns": 0}],
    }


class OverheadTests(unittest.TestCase):
    """Keep invalid evidence separate from advisory timing results."""

    def test_buffer_evidence_is_required_and_bounded(self):
        """Accept a full sampled queue without loss and reject impossible peaks."""
        budget.verify_buffers(recording())
        for field, value in [
            ("queue_peaks", []), ("queue_peaks", [0, 0]), ("queue_peaks", [2, 65]),
            ("queue_capacity", 65), ("detail_peak", 257), ("detail_capacity", 513),
            ("queue_bytes", 0), ("detail_bytes", None),
        ]:
            example = recording()
            example["buffers"][field] = value
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                budget.verify_buffers(example)

    def test_short_preflight_uses_nearest_rank(self):
        """The renderer rounds fractional ranks up for the 64-frame check."""
        self.assertEqual(budget.distribution(list(range(1, 65)), 64)["p99_ns"], 64)
        self.assertEqual(budget.distribution([1, 2, 3], 3)["median_ns"], 2)

    def test_exact_bounds_pass(self):
        """The two limits are inclusive even with floating-point rounding."""
        result = budget.compare(frames(1000, 2000), frames(1010, 2060))
        self.assertTrue(result["within_targets"])
        self.assertEqual(result["median_percent"], 1)
        self.assertEqual(result["p99_percent"], 3)

    def test_either_regression_exceeds_targets(self):
        """A good typical frame must not hide a slow tail, or vice versa."""
        for median, tail in [(1011, 2000), (1000, 2061)]:
            with self.subTest(median=median, tail=tail):
                result = budget.compare(frames(1000, 2000), frames(median, tail))
                self.assertFalse(result["within_targets"])

    def test_fast_but_lossy_recording_is_invalid(self):
        """The recorded time looks excellent if the queue discards work."""
        fast = frames(100, 200)
        self.assertTrue(budget.compare(frames(1000, 2000), fast)["within_targets"])
        summary = recording()
        budget.verify_recording(summary, "simulation", "rolling")
        summary["gaps"] = [{"stream": "application", "count": 25}]
        with self.assertRaisesRegex(ValueError, "lost"):
            budget.verify_recording(summary, "simulation", "rolling")

    def test_missing_observations_rejected_without_reported_gaps(self):
        """Require actual scopes, a completed sample and the requested mode."""
        for key, value in [
            ("coverage", []), ("scopes", [{"metric": 7, "count": 9999, "self_ns": 0}]),
            ("process_memory", {"reading": {"status": "pending"}}),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                budget.verify_recording({**recording(), key: value}, "simulation", "rolling")
        with self.assertRaises(ValueError):
            budget.verify_recording(recording(), "simulation", "automatic")

    def test_history_requires_final_self_times(self):
        """A complete event count can still hide missing exclusive times."""
        for mode in ("rolling", "automatic"):
            summary = recording()
            if mode == "automatic":
                summary["metadata"].update(mode=mode, threshold_ns=50_000_000)
            budget.verify_recording(summary, "simulation", mode)
            summary["scopes"][0]["self_ns"] = None
            with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, "self time"):
                budget.verify_recording(summary, "simulation", mode)

    def test_longer_repeat_preserves_the_workload_and_limits(self):
        """Ten times the frames exercises eviction without smoothing the samples."""
        samples = [1000] * 98_999 + [2000] * 1001
        slower = [1011] * 98_999 + [2061] * 1001
        self.assertFalse(budget.compare(samples, slower, 100_000)["within_targets"])
        with self.assertRaises(ValueError):
            budget.compare(samples, slower)
        summary = recording()
        with self.assertRaises(ValueError):
            budget.verify_recording(summary, "simulation", "rolling", 100_000)
        summary["scopes"][0]["count"] = 100_000
        budget.verify_recording(summary, "simulation", "rolling", 100_000)

    def test_noise_uses_only_the_compiled_out_artifact(self):
        """All four launch positions are controls with no instrumented process."""
        samples = frames(1000, 2000)

        def control(*args):
            return {"checksum": "fixed", "intervals_ns": samples}, {}, None

        with patch.object(budget, "measure", side_effect=control) as measure:
            report = budget.run_pairs("simulation", None, 5, {"off": "a"}, control_only=True)
        self.assertEqual(measure.call_count, 20)
        self.assertTrue(all(call.args[1:4] == ("a", "simulation", "off")
                            for call in measure.call_args_list))
        self.assertEqual(len({call.args[4] for call in measure.call_args_list}), 20)
        self.assertTrue(report["control_only"])
        self.assertEqual(set(report["pairs"][0]), {"off", "control1", "control2", "control3"})

    def test_overruns_warn_without_blocking_the_command(self):
        """The command writes every result and warns even on noisy controls."""
        for noise in (False, True):
            with self.subTest(noise=noise), tempfile.TemporaryDirectory() as folder:
                root = Path(folder) / "batch"
                args = ["profiler_overhead.py", "--scene", "simulation", "--output", str(root)]
                if noise:
                    args.append("--control-only")

                def timed(_root, _binary, _scene, _mode, label, _frames):
                    typical = 1011 if label in ("3-automatic", "3-control3") else 1000
                    samples = frames(typical, 2000)
                    return {"checksum": "fixed", "intervals_ns": samples}, {}, None

                errors = io.StringIO()
                with (patch("sys.argv", args), patch.object(budget, "measure", side_effect=timed),
                      patch.object(budget, "build", side_effect=["a", "b"]) as build,
                      patch.object(budget.ci_features, "verify") as verify,
                      patch.object(budget, "environment", return_value={}),
                      contextlib.redirect_stderr(errors), contextlib.redirect_stdout(io.StringIO())):
                    budget.main()
                report = json.loads((root / "report.json").read_text())
                self.assertEqual(report["targets_percent"], {"median": 1, "p99": 3})
                self.assertEqual(report["timing_policy"], "advisory")
                self.assertFalse(report["within_targets"])
                self.assertIn("warning", errors.getvalue().lower())
                self.assertIn("control" if noise else "automatic", errors.getvalue())
                self.assertEqual(len(report["pairs"]), 5)
                selected = report["cargo_features"]
                self.assertEqual([call.args[2] for call in build.call_args_list], list(selected.values()))
                self.assertEqual(verify.call_count, len(selected))
                self.assertIn("lambda-rs/audio", selected["off"])
                self.assertIn("lambda-rs/physics-2d", selected["off"])
                self.assertNotIn("lambda-rs/profiling-all", selected["off"])
                if noise:
                    self.assertEqual(set(selected), {"off"})
                else:
                    self.assertIn("lambda-rs/profiling-all", selected["standard"])
                    self.assertEqual(selected["off"], [flag for flag in selected["standard"]
                                                       if not flag.startswith("lambda-rs/profiling")])

    def test_one_overrun_cannot_hide_in_the_spread(self):
        """Rotate each launch and report one slow automatic run among five."""
        def timed(_root, _binary, _scene, mode, label, _frames):
            typical = 1011 if label == "3-automatic" else 1000
            samples = frames(typical, 2000)
            return {"checksum": "fixed", "intervals_ns": samples}, {}, None

        with patch.object(budget, "measure", side_effect=timed) as measure:
            report = budget.run_pairs("simulation", None, 5, {"off": "a", "standard": "b"})
        self.assertFalse(report["within_targets"])
        self.assertEqual(report["spread"]["automatic"]["median_percent"]["over_target"], 1)
        self.assertEqual(report["spread"]["rolling"]["median_percent"]["over_target"], 0)
        self.assertEqual([call.args[3] for call in measure.call_args_list[::4]],
                         ["off", "inactive", "rolling", "automatic", "off"])

    def test_physics_requires_each_counter_and_collision(self):
        """A step timer alone cannot prove that standard counts were collected."""
        summary = recording()
        summary["metrics"] = [
            {"id": index, "key": name, "stream": "physics"}
            for index, name in enumerate(["physics.steps", "physics.bodies", "physics.collisions"])
        ]
        summary["counters"] = [{"metric": index, "samples": 10_000, "value": value}
                               for index, value in enumerate([10_000, 65, 620])]
        budget.verify_physics(summary, 10_000, 620)
        with self.assertRaises(ValueError):
            budget.verify_physics(summary, 10_000, 621)
        summary["counters"][1]["samples"] -= 1
        with self.assertRaises(ValueError):
            budget.verify_physics(summary, 10_000, 620)

    def test_surface_work_needs_visible_matched_intervals(self):
        """An extra update closes the last interval. Never time the closing update."""
        run = {
            "scene": "instanced", "mode": "off", "warmup_frames": 256, "frames": 10_000,
            "viewport": [800, 600], "resolution": [1600, 1200], "presentation": "Immediate",
            "updates": 10_257, "presentations": 10_257, "intervals_ns": frames(1000, 2000),
            "active_ns": frames(500, 1800), "median_ns": 1000, "p99_ns": 2000,
            "worst_ns": 2000, "slowest_frame": 9900,
        }
        result = budget.verify_inputs(run, "instanced", "off", 10_000)
        self.assertEqual(result["active"]["median_ns"], 500)
        for change in ({"updates": 10_256}, {"presentations": 10_256}, {"active_ns": []},
                       {"presentation": ""}, {"resolution": [0, 0]}, {"active_ns": frames(1001, 1800)}):
            with self.subTest(fields=list(change)), self.assertRaises(ValueError):
                budget.verify_inputs({**run, **change}, "instanced", "off", 10_000)

    def test_occlusion_restarts_the_whole_set(self):
        """Keep the first attempt on disk but exclude its completed control."""
        labels = []

        def measure(_root, _binary, _scene, mode, label, _frames):
            labels.append(label)
            if len(labels) == 2:
                raise budget.Occluded("hidden")
            return {"presentation": "Immediate", "viewport": [800, 600],
                    "resolution": [1600, 1200], "intervals_ns": frames(100, 200)}, {
                        "label": label}, None

        with patch.object(budget, "measure", side_effect=measure):
            report = budget.run_pairs("instanced", None, 2, {"off": "a", "standard": "b"},
                                      occlusion_retries=2)
        self.assertEqual(labels[:4], ["1-off", "1-inactive", "1-retry1-off", "1-retry1-inactive"])
        self.assertEqual(labels[6], "2-inactive")
        self.assertEqual(report["pairs"][0]["off"]["label"], "1-retry1-off")
        self.assertEqual(report["rejected_sets"], ["1"])

    def test_only_occlusion_can_retry_and_only_twice(self):
        """Exercise stderr detection and preserve each failed attempt separately."""
        message = ("profiler_overhead: update 114 failed after 113 visible presentations: "
                   "Render error: Surface(Occluded)")
        for error, line, retries, expected in (
            ("a exited with status 1", message, 2, 3),
            ("a exited with status 1", message, 0, 1),
            ("a exceeded the 363s timeout", message, 2, 1),
            ("a exited with status 1", "lost events", 2, 1),
        ):
            def fail(*args, stderr, **kwargs):
                print(line, file=stderr)
                raise RuntimeError(error)

            with self.subTest(error=error), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                with (patch.object(budget.run_benchmarks, "supervise", side_effect=fail) as run,
                      self.assertRaises(RuntimeError)):
                    budget.run_pairs("offscreen", root, 1, {"off": "a", "standard": "b"},
                                     occlusion_retries=retries)
                self.assertEqual(run.call_count, expected)
                self.assertEqual(len(list(root.glob("*.log"))), expected)

    def test_display_changes_between_runs_are_rejected(self):
        """An early change in pixel density also changes the rendering cost."""
        def measure(_root, _binary, _scene, mode, _label, _frames):
            return {"presentation": "Immediate", "viewport": [800, 600],
                    "resolution": [1600, 1200] if mode == "off" else [800, 600],
                    "intervals_ns": frames(100, 200)}, {}, None

        with patch.object(budget, "measure", side_effect=measure), self.assertRaises(ValueError):
            budget.run_pairs("instanced", None, 5, {"off": "a", "standard": "b"})

    def test_surface_runs_require_every_gpu_result(self):
        """A missing pass, invalid readback or surface retry invalidates a pair."""
        updates = 10_257
        counts = {"runtime.updates": updates, "runtime.submissions": updates,
                  "runtime.presentations": updates, "render.draws": 2 * updates,
                  "render.instances": 2 * updates, "render.failed_lists": 0,
                  "render.skipped": 0, "render.rejected": 0, "render.acquire_attempts": updates,
                  "memory.logical.depth_bytes": 0, "memory.logical.resolve_bytes": 0}
        scopes = ["render.acquire", "render.encode", "render.submit", "render.present"]
        good = {"measured": updates, "total_ns": updates * 3, "invalid": 0, "lost": 0,
                "exhausted": 0, "timed_out": 0, "unsupported": 0, "disabled": 0}
        summary = {
            "metrics": [{"id": name, "key": name} for name in [*counts, *scopes]],
            "counters": [{"metric": name, "value": value} for name, value in counts.items()],
            "scopes": [{"metric": name, "count": updates} for name in scopes],
            "gpu": {"surface": good, "offscreen": good},
        }
        budget.verify_render(summary, "offscreen", 10_000)
        for change in ({"measured": updates - 1}, {"timed_out": 1}, {"invalid": 1},
                       {"total_ns": 0}, {"unsupported": 1}, {"exhausted": 1}):
            summary["gpu"]["surface"] = {**good, **change}
            with self.subTest(change=change), self.assertRaises(ValueError):
                budget.verify_render(summary, "offscreen", 10_000)
        del summary["gpu"]["surface"]
        with self.assertRaises(ValueError):
            budget.verify_render(summary, "offscreen", 10_000)
        summary["gpu"]["surface"] = good
        summary["counters"][1]["value"] += 1
        with self.assertRaises(ValueError):
            budget.verify_render(summary, "offscreen", 10_000)

    def test_incomplete_run_or_invalid_clock(self):
        """Reject a short distribution and invalid denominators."""
        for samples in [[100] * 9999, frames(0, 10), frames(100, -1)]:
            with self.assertRaises(ValueError):
                budget.compare(samples, frames(100, 200))


class RunnerProbeTests(unittest.TestCase):
    """A feature report alone cannot verify a timestamp pair."""

    def test_draw_check_requires_restored_budget_after_restart(self):
        """A successful raw timestamp test cannot substitute for the recorder."""
        log = """profiled detail=false overflow=false passes=2 draws=0 exhausted=0
profiled detail=true overflow=false passes=2 draws=6 exhausted=0
profiled detail=true overflow=true passes=2 draws=64 exhausted=4
profiled detail=true overflow=false passes=2 draws=6 exhausted=0
test result: ok. 1 passed; 0 failed"""
        self.assertEqual(len(profiler_cpu.check_recording(log, True)), 4)
        serialized = f"test {profiler_cpu.ENGINE_PROBE} ... {log}"
        self.assertEqual(profiler_cpu.check_recording(serialized, True),
                         profiler_cpu.check_recording(log, True))
        with self.assertRaises(ValueError):
            profiler_cpu.check_recording(log.replace("draws=6", "draws=0"), True)

    def test_software_requires_three_positive_ticks(self):
        log = ("adapter=Vulkan name=llvmpipe draw=Available\n"
               "headless pixels=white ticks=[2, 3, 4]\n"
               "test result: ok. 1 passed; 0 failed\n")
        self.assertEqual(profiler_cpu.check_probe(log, True)["draw_ticks"], [2, 3, 4])
        serialized = f"test {profiler_cpu.PLATFORM_PROBE} ... {log}"
        self.assertEqual(profiler_cpu.check_probe(serialized, True),
                         profiler_cpu.check_probe(log, True))
        with self.assertRaises(ValueError):
            profiler_cpu.check_probe(serialized.replace(profiler_cpu.PLATFORM_PROBE, "unrelated"), True)
        for before, after in [("1 passed", "0 passed"), ("2, 3, 4", "2, 3"),
                              ("2, 3, 4", "2, 0, 4"), ("white", "black")]:
            with self.subTest(change=after), self.assertRaises(ValueError):
                profiler_cpu.check_probe(log.replace(before, after), True)
        fallback = log.replace("Available", "Unsupported").replace("[2, 3, 4]", "[]")
        self.assertEqual(profiler_cpu.check_probe(fallback, False)["draw_ticks"], [])
        with self.assertRaises(ValueError):
            profiler_cpu.check_probe(fallback, True)


if __name__ == "__main__":
    unittest.main()
