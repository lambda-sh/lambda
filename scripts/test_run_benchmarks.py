"""Regression tests for bounded, sequential benchmark execution."""

import contextlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import run_benchmarks as runner


class SupervisionTests(unittest.TestCase):
    """Use real direct children with deliberately short limits."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.log = self.root / "events"
        self.executable = self.root / "demo"
        self.executable.write_text(
            f"#!{sys.executable}\n"
            "import os, sys, time\n"
            f"with open({str(self.log)!r}, 'a', buffering=1) as log:\n"
            "    print(os.getpid(), *sys.argv[1:], file=log)\n"
            "    time.sleep(0.1)\n"
            "    print('finished', file=log)\n"
        )
        self.executable.chmod(0o700)
        original = subprocess.Popen

        def track_child(*args, **kwargs):
            child = original(*args, **kwargs)
            if kwargs.get("start_new_session"):
                self.child = child.pid
            return child

        monitor = patch.object(subprocess, "Popen", side_effect=track_child)
        monitor.start()
        self.addCleanup(monitor.stop)

    def test_serial_frame_limits(self):
        """The first executable exits before the second begins."""
        runner.main(["--frames", "3", str(self.executable), str(self.executable)])
        events = self.log.read_text().splitlines()
        self.assertEqual(events[1::2], ["finished", "finished"])
        for event in events[::2]:
            self.assertEqual(event.split()[1:], ["--frames", "3"])
            self.assert_gone(int(event.split()[0]))

    def assert_gone(self, process):
        """A zombie or a surviving worker still has a process identifier."""
        with self.assertRaises(ProcessLookupError):
            os.kill(process, 0)

    def test_invalid_arguments_never_start_a_process(self):
        """A broken limit must never trigger an unlimited fallback."""
        for flags in [[], ["--frames", "0"], ["--frames", "-1"],
                      ["--frames", "3", "--timeout", "0"],
                      ["--frames", "3", "--memory-mib", "-1"]]:
            with self.subTest(flags=flags), self.assertRaises(SystemExit):
                with contextlib.redirect_stderr(io.StringIO()):
                    runner.main([*flags, str(self.executable)])
        self.assertFalse(self.log.exists())

    def test_deadline_and_memory_reap_the_child(self):
        """Force both cutoffs without actually allocating excessive memory."""
        for timeout, memory, reason in [(0.3, 1024, "timeout"), (5, 1, "memory")]:
            with self.subTest(reason=reason):
                with self.assertRaisesRegex(RuntimeError, reason):
                    runner.supervise([sys.executable, "-c", "import time; time.sleep(10)"],
                                     timeout, memory)
                self.assert_gone(self.child)

    def test_monitor_failure_and_cancellation_reap_the_child(self):
        """Every path through the monitor must clean up its worker."""
        for error in [RuntimeError("monitor unavailable"), KeyboardInterrupt()]:
            with patch.object(runner, "resident_bytes", side_effect=error):
                with self.assertRaises(type(error)):
                    runner.supervise([sys.executable, "-c", "import time; time.sleep(10)"],
                                     5, 1024)
            self.assert_gone(self.child)

    def test_failed_workload_stops_the_batch(self):
        """A failed first command precludes launching the next one."""
        with self.assertRaisesRegex(RuntimeError, "exited"):
            runner.main(["--frames", "1", shutil.which("false"), str(self.executable)])
        self.assertFalse(self.log.exists())

    def test_isolated_results(self):
        """Collect one machine-readable report without mixing supervisor messages."""
        output = self.root / "sample.json"
        with output.open("w") as handle:
            peak = runner.supervise(
                [sys.executable, "-c", "import os, time; print(os.getcwd()); time.sleep(0.2)"],
                5, 512, cwd=self.root, stdout=handle,
            )
        self.assertGreater(peak, 0)
        self.assertEqual(Path(output.read_text().strip()), self.root.resolve())
        self.assert_gone(self.child)

    def test_parallel_runner_rejected(self):
        """Separate invocations in one workspace must also serialize."""
        with runner.exclusive_run(), self.assertRaisesRegex(RuntimeError, "already"):
            runner.main(["--frames", "1", str(self.executable)])
        self.assertFalse(self.log.exists())


if __name__ == "__main__":
    unittest.main()
