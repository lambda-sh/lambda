"""Verify timing warnings and mandatory benchmark validation."""

import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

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
            "streams": ["application", "resources", "runtime"],
        },
        "process_memory": {"interval_ns": 10**9, "reading": {"status": "sampled", "bytes": 1024}},
        "coverage": [
            {"stream": stream, "start_ns": 0, "end_ns": 40_000_000, "status": status}
            for stream, status in [("application", "complete"), ("resources", "sampled")]
        ],
        "metrics": [{"id": 7, "key": "benchmark.simulation", "stream": "application"}],
        "scopes": [{"metric": 7, "count": 10_000}],
    }


class OverheadTests(unittest.TestCase):
    """Keep invalid evidence separate from advisory timing results."""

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
            ("coverage", []), ("scopes", [{"metric": 7, "count": 9999}]),
            ("process_memory", {"reading": {"status": "pending"}}),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                budget.verify_recording({**recording(), key: value}, "simulation", "rolling")
        with self.assertRaises(ValueError):
            budget.verify_recording(recording(), "simulation", "automatic")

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
                      patch.object(budget, "build", side_effect=["a", "b"]),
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

    def test_incomplete_run_or_invalid_clock(self):
        """Reject a short distribution and invalid denominators."""
        for samples in [[100] * 9999, frames(0, 10), frames(100, -1)]:
            with self.assertRaises(ValueError):
                budget.compare(samples, frames(100, 200))


if __name__ == "__main__":
    unittest.main()
