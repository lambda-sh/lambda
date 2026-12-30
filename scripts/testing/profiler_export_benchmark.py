#!/usr/bin/env python3
"""Compare the real profiler export methods at two revisions with paired samples."""

import argparse
import contextlib
import filecmp
import hashlib
import itertools
import json
import math
import os
from pathlib import Path
import platform
import queue
import random
import shlex
import statistics
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
CASES = ("complete-modern", "complete-legacy", "host-only", "modern-sparse",
         "modern-dense", "mixed", "legacy-only", "unframed")
TESTS = {"finish": ("--lib", "export::benchmark::benchmark_finish"),
         "export": ("--test", "export_benchmark", "benchmark_trace_export")}


def command(arguments, *, cwd=ROOT, env=None):
    """Run an argument vector and return its checked stdout."""
    print(shlex.join(map(str, arguments)), flush=True)
    return subprocess.check_output(arguments, cwd=cwd, env=env, text=True)


def digest(path):
    """Hash the exact bytes of a source, fixture, or executable."""
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def inventory(root):
    """Return stable relative file names and byte identities for a fixture."""
    return {str(path.relative_to(root)): digest(path)
            for path in sorted(root.rglob("*")) if path.is_file()}


def build(source, target, scope, *, segments=False):
    """Resolve exactly one Cargo test executable in the chosen configuration."""
    test = TESTS[scope]
    cargo_target = list(test[:-1])
    features = ["--features", "segments"] if segments else []
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    arguments = ["cargo", "test", "--locked", "--release", "-p", "lambda-rs-profiler",
                 "--no-default-features", *features, *cargo_target, "--no-run", "--message-format=json"]
    messages = command(arguments, cwd=source, env=env)
    executables = [Path(message["executable"]) for line in messages.splitlines()
                   if (message := json.loads(line)).get("reason") == "compiler-artifact"
                   and message.get("executable") and message["profile"]["test"]]
    if len(executables) != 1:
        raise RuntimeError(f"Expected exactly one executable for {scope}, got {executables}")
    return executables[0], arguments


def extract(revision, destination, archive):
    """Materialize an immutable revision without modifying the working checkout."""
    destination.mkdir(parents=True, exist_ok=False)
    with archive.open("wb") as output:
        subprocess.run(["git", "archive", "--format=tar", revision], cwd=ROOT, stdout=output, check=True)
    subprocess.run(["tar", "-xf", str(archive), "-C", str(destination)], check=True)
    return destination


def cases(smoke):
    """Yield the finish and public-reader matrix in deterministic order."""
    if smoke:
        yield "finish", "modern-sparse", 1024, "repeated"
        yield "export", "modern-sparse", 1024, "repeated"
        return
    for scope, sizes in [("finish", (1024, 16384, 131072)), ("export", (16384, 131072))]:
        for count, kind in itertools.product(sizes, CASES):
            yield scope, kind, count, "repeated"
        for layout in ("unique", "interleaved"):
            yield scope, "modern-dense", 131072, layout
    yield "export", "continuous", 131072, "repeated"


def configuration(kind, count, layout, fixture, proof=None):
    """Prepare matching input selection and optional proof path for a worker."""
    env = dict(os.environ, LAMBDA_EXPORT_BENCH_CASE=kind,
               LAMBDA_EXPORT_BENCH_EVENTS=str(count), LAMBDA_EXPORT_BENCH_LAYOUT=layout,
               LAMBDA_EXPORT_BENCH_FIXTURES=str(fixture))
    if proof is not None:
        env.update(LAMBDA_EXPORT_BENCH_PROOF=str(proof), LAMBDA_EXPORT_BENCH_WORKER="1")
    else:
        env.pop("LAMBDA_EXPORT_BENCH_PROOF", None)
        env.pop("LAMBDA_EXPORT_BENCH_WORKER", None)
    return env


class Worker:
    """Keep one initialized test process blocked between individual samples."""

    def __init__(self, executable, test, env, log):
        """Start the named ignored test and asynchronously collect output lines."""
        self.process = subprocess.Popen([str(executable), test, "--ignored", "--exact", "--nocapture", "--test-threads=1"],
                                        cwd=ROOT, env=env, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        text=True, bufsize=1)
        self.lines = queue.Queue()
        self.log = log
        self.history = []
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        """Read complete lines without blocking the driver's timeout checks."""
        try:
            for line in self.process.stdout:
                self.lines.put(line)
        finally:
            self.lines.put(None)

    def expect(self, marker):
        """Wait for the requested protocol record or report the worker failure."""
        deadline = time.monotonic() + 180
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise RuntimeError(f"Worker timed out expecting {marker}: {self.log}")
            try:
                line = self.lines.get(timeout=remaining)
            except queue.Empty as error:
                raise RuntimeError(f"Worker timed out expecting {marker}: {self.log}") from error
            if line is None:
                raise RuntimeError(f"Worker exited before {marker}: {''.join(self.history)}")
            self.history.append(line)
            if marker in line:
                return json.loads(line.split(marker, 1)[1])

    def sample(self, repeats):
        """Request one summed measurement and validate its repetition count."""
        self.process.stdin.write(f"{repeats}\n")
        self.process.stdin.flush()
        value = self.expect("LAMBDA_BENCH_SAMPLE ")
        if value["repeats"] != repeats or value["ns"] <= 0:
            raise RuntimeError(f"Invalid timing sample: {value}")
        return value["ns"]

    def finish(self):
        """Stop a responsive worker and require precisely one successful test."""
        self.process.stdin.write("stop\n")
        self.process.stdin.flush()
        self.process.wait(timeout=30)
        while True:
            line = self.lines.get(timeout=10)
            if line is None:
                break
            self.history.append(line)
        result = "".join(self.history)
        if self.process.returncode or "1 passed; 0 failed" not in result or "running 1 test" not in result:
            raise RuntimeError(f"Worker did not execute the expected test: {result}")

    def close(self):
        """Terminate any failed worker and preserve its diagnostic transcript."""
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()
        self.thread.join(timeout=5)
        while not self.lines.empty():
            line = self.lines.get_nowait()
            if line is not None:
                self.history.append(line)
        self.log.write_text("".join(self.history))
        self.process.stdin.close()
        self.process.stdout.close()


def interval(changes, seed):
    """Bootstrap the paired median reduction using a fixed resampling seed."""
    generator = random.Random(seed)
    medians = sorted(statistics.median(generator.choices(changes, k=len(changes))) for _ in range(10000))
    return [medians[249], medians[9749]]


def summarize(samples, seed):
    """Calculate paired speedups, slowdown controls, and descriptive p95s."""
    old = [row["ns"]["A"] / row["repeats"] for row in samples]
    new = [row["ns"]["B"] / row["repeats"] for row in samples]
    control = [row["ns"]["A2"] / row["repeats"] for row in samples]
    reductions = [100 * (left - right) / left for left, right in zip(old, new)]
    controls = [100 * (left - right) / left for left, right in zip(old, control)]
    return {"old_median_ns": statistics.median(old), "new_median_ns": statistics.median(new),
            "old_p95_ns": statistics.quantiles(old, n=100, method="inclusive")[94],
            "new_p95_ns": statistics.quantiles(new, n=100, method="inclusive")[94],
            "speedup": statistics.median(left / right for left, right in zip(old, new)),
            "reduction_percent": statistics.median(reductions), "interval": interval(reductions, seed),
            "control_percent": statistics.median(controls), "control_interval": interval(controls, seed + 1)}


def compare(case, binaries, output, pairs, seed, raw):
    """Validate outputs, then execute balanced sequential triplets for one case."""
    scope, kind, count, layout = case
    identity = "-".join(map(str, case))
    fixture = output / "fixtures" / f"{kind}-{count}-{layout}"
    proofs = {name: output / "proofs" / f"{identity}-{name}.json" for name in binaries}
    counts = {}
    with contextlib.ExitStack() as stack:
        workers = {}
        for name, executable in binaries.items():
            worker = Worker(executable, TESTS[scope][-1], configuration(kind, count, layout, fixture, proofs[name]),
                            output / "logs" / f"{identity}-{name}.log")
            stack.callback(worker.close)
            workers[name] = worker
            counts[name] = worker.expect("LAMBDA_BENCH_READY ")
        if any(value != counts["A"] for value in counts.values()):
            raise RuntimeError(f"Count mismatch in {identity}: {counts}")
        if any(not filecmp.cmp(proofs["A"], path, shallow=False) for path in proofs.values()):
            raise RuntimeError(f"Byte mismatch in {identity}")
        proof_hash = digest(proofs["A"])
        proof_bytes = proofs["A"].stat().st_size
        for path in proofs.values():
            path.unlink()
        fixture_hashes = inventory(fixture) if scope == "export" else {}
        warmups = {name: [worker.sample(1) for _ in range(3)] for name, worker in workers.items()}
        cap = 256 if scope == "finish" else 8
        repeats = min(cap, max(1, math.ceil(50_000_000 / statistics.median(warmups["A"]))))
        # Each pair of reverse orders balances both the A/B and A/A comparisons.
        generator = random.Random(seed)
        orders = []
        for _ in range(pairs // 2):
            order = generator.sample(list(workers), len(workers))
            orders.extend([order, list(reversed(order))])
        generator.shuffle(orders)
        samples = []
        for index, order in enumerate(orders):
            sample = {"case": identity, "pair": index, "order": order, "repeats": repeats,
                      "ns": {name: workers[name].sample(repeats) for name in order}}
            samples.append(sample)
            raw.write(json.dumps(sample) + "\n")
            raw.flush()
        for worker in workers.values():
            worker.finish()
        if scope == "export" and inventory(fixture) != fixture_hashes:
            raise RuntimeError(f"Fixture changed during comparison: {identity}")
    results = {"case": identity, "scope": scope, "kind": kind, "layout": layout,
               "counts": counts["A"], "proof_sha256": proof_hash, "proof_bytes": proof_bytes,
               "fixture_sha256": fixture_hashes, "warmup_ns": warmups, "repeats": repeats,
               **summarize(samples, seed)}
    print(f"{identity}: {results['old_median_ns']/1e6:.3f} -> {results['new_median_ns']/1e6:.3f} ms, "
          f"{results['reduction_percent']:+.2f}%", flush=True)
    return results


def report(results, manifest, destination):
    """Write a human-readable comparison with results separated by scope."""
    lines = ["# Profiler export frame-index benchmark", "", f"Baseline: `{manifest['revisions']['A']}`",
             f"Candidate: `{manifest['revisions']['B']}`", "",
             f"Host: {manifest['host']}; {manifest['cpu']}; {manifest['memory']} bytes RAM.",
             f"Compiler: {manifest['rustc'].splitlines()[0]}", "",
             (f"{manifest['pairs']} matched triplets per case, three untimed warmups per worker, "
              + "balanced randomized order. A2 is a separate process using the baseline binary. "
              + "Only one worker measures at a time. All outputs were compared byte-for-byte before timing."), "",
             ("Finish times include production counter carry and sorting; fixture reset is outside timing. "
              + "Public export times include cached file reads, decode, selection and JSON serialization to a sink. "
              + "Memory savings are algorithmic estimates; these measurements do not describe live frame time."), "",
             ("Positive reduction is faster. Intervals are paired bootstrap 95% intervals. "
              + "A/A reports the same-code control. All medians and p95 values are milliseconds per operation."), ""]
    for scope in ("finish", "export"):
        lines += [f"## {scope.capitalize()}", "", "| Case | E/M/F/P/L | Old | New | Old p95 | New p95 | Speedup | Reduction (95% interval) | A/A (95% interval) | Outcome |",
                  "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |"]
        for row in (item for item in results if item["scope"] == scope):
            values = row["counts"]
            counts = "/".join(str(values[key]) for key in ("events", "linked", "frames", "devices", "legacy"))
            low, high = row["interval"]
            control_low, control_high = row["control_interval"]
            noise = max(abs(control_low), abs(control_high))
            if low > 0 and row["reduction_percent"] > noise:
                outcome = "Speedup"
            elif high < 0 and row["reduction_percent"] < -noise:
                outcome = "Regression" if row["reduction_percent"] <= -5 else "Small slowdown"
            else:
                outcome = "Inconclusive"
            lines.append(f"| {row['case']} | {counts} | {row['old_median_ns']/1e6:.4f} | {row['new_median_ns']/1e6:.4f} | "
                         f"{row['old_p95_ns']/1e6:.4f} | {row['new_p95_ns']/1e6:.4f} | {row['speedup']:.3f}× | "
                         f"{row['reduction_percent']:+.2f}% [{low:+.2f}, {high:+.2f}] | "
                         f"{row['control_percent']:+.2f}% [{control_low:+.2f}, {control_high:+.2f}] | {outcome} |")
        lines.append("")
    lines.extend(["## Reproduction", "", "```sh", manifest["invocation"], "```", "",
                  ("See `manifest.json` for compiler/build configuration and executable hashes, "
                   + "`results.json` for proof and fixture hashes, and `samples.jsonl` for every measured triplet."), ""])
    destination.write_text("\n".join(lines))


def sysctl(key):
    """Read optional macOS hardware metadata without changing system state."""
    try:
        return subprocess.check_output(["sysctl", "-n", key], text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.CalledProcessError):
        return "unavailable"


def main():
    """Build revision-pinned executables, run the matrix, and preserve evidence."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--baseline")
    parser.add_argument("--candidate")
    parser.add_argument("--pairs", type=int, default=20)
    parser.add_argument("--seed", type=int, default=20261228)
    parser.add_argument("--output-dir", type=Path, required=True)
    options = parser.parse_args()
    if options.smoke:
        options.pairs = 2
    if options.pairs < 2 or options.pairs % 2 or (not options.smoke and not (options.baseline and options.candidate)):
        parser.error("provide both revisions and an even number of at least two pairs")
    output = options.output_dir.resolve()
    output.mkdir(parents=True, exist_ok=False)
    for name in ("fixtures", "proofs", "logs"):
        (output / name).mkdir()
    revisions = {"A": "working tree", "B": "working tree"} if options.smoke else {
        name: command(["git", "rev-parse", f"{value}^{{commit}}"]).strip()
        for name, value in [("A", options.baseline), ("B", options.candidate)]}
    manifest = {"revisions": revisions, "pairs": options.pairs, "seed": options.seed,
                "host": platform.platform(), "cpu": sysctl("machdep.cpu.brand_string"),
                "memory": sysctl("hw.memsize"), "rustc": command(["rustc", "-Vv"]),
                "cargo": command(["cargo", "--version"]),
                "invocation": shlex.join(["python3", "-B", *sys.argv]), "builds": {},
                "rustflags": os.environ.get("RUSTFLAGS", ""),
                "cargo_profile": {key: value for key, value in os.environ.items() if key.startswith("CARGO_PROFILE_")}}
    executables = {}
    sources = {}
    for name, revision in revisions.items():
        if options.smoke and name == "B":
            executables[name] = executables["A"]
            manifest["builds"][name] = manifest["builds"]["A"]
            continue
        source = ROOT if options.smoke else extract(revision, output / f"source-{name}", output / f"source-{name}.tar")
        sources[name] = source
        target = output / f"target-{name}"
        manifest["builds"][name] = {"lock_sha256": digest(source / "Cargo.lock"), "executables": {}}
        executables[name] = {}
        for scope in TESTS:
            executable, arguments = build(source, target, scope)
            executables[name][scope] = executable
            manifest["builds"][name]["executables"][scope] = {"path": str(executable), "sha256": digest(executable), "command": arguments}
        manifest["builds"][name]["feature_graph"] = command(["cargo", "tree", "--locked", "-p", "lambda-rs-profiler", "--no-default-features", "-e", "features"], cwd=source)
    if not options.smoke:
        executable, arguments = build(sources["A"], output / "target-A", "export", segments=True)
        fixture = output / "fixtures" / "continuous-131072-repeated"
        generation = [str(executable), "continuous::generate_continuous_fixture", "--ignored", "--exact", "--nocapture"]
        result = command(generation, env=configuration("continuous", 131072, "repeated", fixture))
        if "1 passed; 0 failed" not in result or not fixture.exists():
            raise RuntimeError(f"Continuous fixture generation failed: {result}")
        manifest["continuous_generation"] = {"build": arguments, "command": generation, "output": result, "sha256": inventory(fixture)}
    (output / "manifest.json").write_text(json.dumps(manifest, indent=2))
    results = []
    with (output / "samples.jsonl").open("w") as raw:
        for index, case in enumerate(cases(options.smoke)):
            scope = case[0]
            binaries = {"A": executables["A"][scope], "B": executables["B"][scope], "A2": executables["A"][scope]}
            results.append(compare(case, binaries, output, options.pairs, options.seed + index, raw))
            (output / "results.json").write_text(json.dumps(results, indent=2))
    report(results, manifest, output / "report.md")
    print(f"Report: {output / 'report.md'}", flush=True)


if __name__ == "__main__":
    main()
