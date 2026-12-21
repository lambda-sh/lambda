#!/usr/bin/env python3
"""Run prebuilt Lambda demos or profiler workloads serially on macOS and Linux."""

import argparse
from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


@contextmanager
def exclusive_run():
    """Hold a workspace lock until every child in this batch has exited."""
    root = Path(__file__).resolve().parents[1] / ".cache" / "lambda"
    root.mkdir(parents=True, exist_ok=True)
    with (root / "benchmark.lock").open("a") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise RuntimeError("a benchmark is already running in this workspace") from error
        yield


def resident_bytes(process):
    """Read resident memory for the actual binary. Never assume zero on failure."""
    sample = subprocess.run(
        ["ps", "-o", "rss=", "-p", str(process.pid)],
        capture_output=True, text=True, timeout=1, check=False,
    )
    if process.poll() is not None:
        return None
    value = sample.stdout.strip()
    if sample.returncode or not value.isdecimal():
        raise RuntimeError(f"cannot measure memory for process {process.pid}")
    return int(value) * 1024


def supervise(command, timeout, memory_mib, *, cwd=None, stdout=None, stderr=None):
    """Reap one executable and return its sampled peak resident bytes.

    Use a separate working directory for local sessions and a file for the
    report. Never pipe a large report through the monitoring loop.
    """
    started = time.monotonic()
    peak = 0
    print(f"Starting {command}", file=sys.stderr, flush=True)
    process = subprocess.Popen(command, start_new_session=True, cwd=cwd, stdout=stdout, stderr=stderr)
    try:
        while process.poll() is None:
            sample = resident_bytes(process)
            if sample is None:
                break
            peak = max(peak, sample)
            if sample >= memory_mib * 1024**2:
                raise RuntimeError(f"{command[0]} reached the {memory_mib} MiB memory limit")
            remaining = timeout - (time.monotonic() - started)
            if remaining <= 0:
                raise RuntimeError(f"{command[0]} exceeded the {timeout}s timeout")
            try:
                process.wait(timeout=min(remaining, 0.1))
            except subprocess.TimeoutExpired:
                continue
        if process.returncode:
            raise RuntimeError(f"{command[0]} exited with status {process.returncode}")
    finally:
        if process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        process.wait()
        elapsed = time.monotonic() - started
        print(f"Reaped {process.pid} in {elapsed:.2f}s, sampled peak {peak / 1024**2:.1f} MiB",
              file=sys.stderr, flush=True)
    return peak or None


def positive(value):
    """Reject missing or invalid safety limits before opening a window."""
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return number


def main(arguments):
    """Forward one explicit frame count to each binary, stopping on first failure."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frames", type=positive, required=True)
    parser.add_argument("--timeout", type=positive, default=120, help="seconds per executable")
    parser.add_argument("--memory-mib", type=positive, default=1024, help="sampled resident memory limit")
    parser.add_argument("--scene", help="profiler_overhead scene")
    parser.add_argument("--mode", help="profiler_overhead recording mode")
    parser.add_argument("executables", type=Path, nargs="+", help="paths to built binaries")
    options = parser.parse_args(arguments)
    if options.frames > 1_000_000:
        parser.error("--frames must be at most 1000000")
    flags = ["--frames", str(options.frames)]
    for flag, value in [("--scene", options.scene), ("--mode", options.mode)]:
        if value is not None:
            flags.extend([flag, value])
    with exclusive_run():
        for binary in options.executables:
            supervise([str(binary.resolve(strict=True)), *flags], options.timeout, options.memory_mib)


def interrupt(_signal, _frame):
    """Let the supervisor finish cleanup if its controlling terminal closes."""
    raise KeyboardInterrupt


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGHUP, interrupt)
    try:
        main(sys.argv[1:])
    except KeyboardInterrupt:
        sys.exit(130)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        sys.exit(f"Benchmark stopped. {error}")
