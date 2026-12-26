"""Verify release staging and downstream use of the local profiler packages.

Run python3 -B scripts/testing/test_profiler_packages.py from the workspace root.
The integration check needs Python 3.12+ and a populated Cargo cache.
It never publishes crates or downloads external dependencies.
"""

import io
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest

# Release staging remains alongside the production build and release tools.
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import stage_release


def artifact(path, kind="bin", test=False):
    """Describe one executable from Cargo's build message stream."""
    return json.dumps({
        "reason": "compiler-artifact",
        "target": {"name": path.stem, "kind": [kind]},
        "profile": {"test": test},
        "executable": str(path),
    }) + "\n"


class StagingTests(unittest.TestCase):
    """A release must include this run's CLI and exclude unrelated outputs."""

    def test_missing_tool_cannot_use_a_stale_binary(self):
        """A failed or excluded CLI build must stop release packaging."""
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            stale = root / "lambda-profile"
            stale.touch()
            with self.assertRaisesRegex(ValueError, "lambda-profile"):
                stage_release.stage(io.StringIO(artifact(stale, test=True)),
                                    root / "release", "1.0.0", root)

    def test_current_binaries_only(self):
        """Handle Windows extensions and spaces, excluding build tests."""
        for extension in ["", ".exe"]:
            with self.subTest(extension=extension), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary) / "build outputs"
                root.mkdir()
                tool = root / ("lambda-profile" + extension)
                other = root / ("obj-loader" + extension)
                benchmark = root / ("profiler_overhead" + extension)
                for path in (tool, other, benchmark, root / "trace.json"):
                    path.touch()
                messages = artifact(tool) + artifact(benchmark, "bench") + artifact(other)
                stage_release.stage(io.StringIO(messages), root / "release", "1.0.0", root)
                self.assertEqual({p.name for p in (root / "release/bin").iterdir()},
                                 {tool.name, other.name})
                self.assertFalse((root / "release/trace.json").exists())
                self.assertEqual((root / "release/VERSION").read_text(), "1.0.0\n")


READER = "lambda-rs-profiler"
ENGINE = "lambda-rs"
TOOL = "lambda-profile-tool"
PACKAGES = (READER, "lambda-rs-args", "lambda-rs-logging",
            "lambda-rs-platform", ENGINE, TOOL)

CONSUMER = """
use lambda::profiling;

fn main() {
  #[cfg(feature = "profile")]
  let profiler = profiling::ProfilerBuilder::new().build().unwrap();
  #[cfg(feature = "profile")]
  let recording = profiler.start().unwrap();

  let evaluated = std::cell::Cell::new(false);
  profiling::counter!("game.items", {
    evaluated.set(true);
    42
  });
  assert_eq!(evaluated.get(), cfg!(feature = "profile"));

  #[cfg(feature = "profile")]
  {
    let path = recording.stop().unwrap().wait().unwrap();
    let view = profiling::SessionReader::open(path).unwrap().snapshot();
    let metric = view.counter("game.items", profiling::SnapshotWindow::Cumulative);
    assert_eq!(metric.unwrap().value, 42.0);
    assert_eq!(view.dropped(profiling::ProfileStream::Application), 0);
  }
}
"""


def cargo(directory, *arguments):
    """Run Cargo offline, with diagnostics on stderr for reproducible failures."""
    return subprocess.check_output(["cargo", *arguments, "--offline"],
                                   cwd=directory, text=True)


def build(directory, package, *options):
    """Return the executable messages produced by this package alone."""
    return cargo(directory, "build", "--message-format=json-render-diagnostics",
                 "--bins", "-p", package, *options)


def unpack_packages(folder):
    """Produce real .crate files together so Cargo resolves unpublished versions."""
    target = folder / "packages"
    selection = [arg for name in PACKAGES for arg in ("-p", name)]
    cargo(ROOT, "package", "--allow-dirty", "--no-verify", "--target-dir",
          str(target), *selection)
    sources = {}
    for archive in (target / "package").glob("*.crate"):
        with tarfile.open(archive) as package:
            package.extractall(folder / "sources", filter="data")
        source = folder / "sources" / archive.stem
        manifest = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf-8"))
        sources[manifest["package"]["name"]] = source
    return sources


def prepare_consumer(folder, sources):
    """Patch registry sources to the extracted packages, preserving version checks."""
    shutil.copy2(ROOT / "rust-toolchain.toml", folder / "rust-toolchain.toml")
    project = folder / "consumer"
    (project / "src").mkdir(parents=True)
    (project / "src/main.rs").write_text(CONSUMER, encoding="utf-8")
    version = tomllib.loads((sources[ENGINE] / "Cargo.toml").read_text())["package"]["version"]
    (project / "Cargo.toml").write_text(f"""
[package]
name = "consumer"
version = "0.1.0"
edition = "2021"

[features]
profile = ["lambda-rs/profiling"]

[dependencies]
lambda-rs = "={version}"
""", encoding="utf-8")
    # Keep every extracted manifest intact. A separate workspace and lockfile
    # prevent the original path dependencies from satisfying the test.
    patches = [f'{name} = {{ path = "{path.relative_to(folder).as_posix()}" }}'
               for name, path in sources.items() if name != TOOL]
    member = sources[TOOL].relative_to(folder).as_posix()
    (folder / "Cargo.toml").write_text(
        f'[workspace]\nresolver = "2"\nmembers = ["consumer", "{member}"]\n'
        '[patch.crates-io]\n' + "\n".join(patches) + "\n", encoding="utf-8")


class PackageTests(unittest.TestCase):
    """Build the packaged reader, tool, and external application offline."""

    def test_staged_consumer_and_cli(self):
        """Check real graph isolation, staged files, and the fixture after unpacking."""
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            sources = unpack_packages(folder)
            self.assertEqual(set(sources), set(PACKAGES))
            for package in (ENGINE, TOOL):
                manifest = tomllib.loads((sources[package] / "Cargo.toml").read_text())
                dependency = manifest["dependencies"][READER]
                self.assertTrue(dependency["version"])
                self.assertNotIn("path", dependency)
                self.assertFalse(dependency["default-features"])
                self.assertEqual(dependency.get("optional", False), package == ENGINE)
            prepare_consumer(folder, sources)

            # Build the tool first. Its only Lambda dependencies are the
            # packaged reader and argument parser, with recording disabled.
            messages = build(folder, TOOL, "--release")
            graph = cargo(folder, "tree", "-p", TOOL, "--prefix", "none",
                          "-e", "normal", "--format", "{p}|{f}")
            self.assertIn(f"({sources[READER]})|", graph)
            self.assertNotIn("lambda-rs v", graph)
            self.assertNotIn("lambda-rs-platform", graph)
            self.assertNotIn("record", next(line.split("|")[1] for line in graph.splitlines()
                                            if line.startswith(READER + " ")))
            self.verify_archive(folder, sources, messages)

            for enabled in (False, True):
                flags = ["--features", "profile"] if enabled else []
                graph = cargo(folder, "tree", "-p", "consumer", "-e", "normal", *flags)
                self.assertIn(str(sources[ENGINE]), graph)
                self.assertIn(str(sources["lambda-rs-platform"]), graph)
                self.assertEqual(READER in graph, enabled)
                if enabled:
                    self.assertIn(str(sources[READER]), graph)
                cargo(folder, "run", "--locked", "-p", "consumer", *flags)

    def verify_archive(self, folder, sources, messages):
        """Check both archive layouts and run the binary extracted from the tarball."""
        version = tomllib.loads((sources[TOOL] / "Cargo.toml").read_text())["package"]["version"]
        release = folder / "stage"
        stage_release.stage(io.StringIO(messages), release, version, ROOT)
        for kind in ("gztar", "zip"):
            archive = shutil.make_archive(str(folder / "lambda"), kind, release)
            restored = folder / kind
            shutil.unpack_archive(archive, restored)
            files = {p.relative_to(restored).as_posix() for p in restored.rglob("*") if p.is_file()}
            executable = "bin/lambda-profile" + (".exe" if sys.platform == "win32" else "")
            self.assertIn(executable, files)
            self.assertIn("assets/shaders/triangle.vert", files)
            self.assertFalse(any(".cache/" in p or "profiler_overhead" in p
                                 or p.endswith((".json", ".segment", ".trace")) for p in files))
            if kind == "gztar":
                fixture = sources[READER] / "tests/fixtures"
                result = subprocess.check_output(
                    [str(restored / executable), "summary", str(fixture), "--json"],
                    cwd=folder, text=True, timeout=30)
                report = json.loads(result)
                self.assertEqual(report["session"], 73)
                self.assertEqual(report["hot_scopes"][0]["key"], "physics.step")
                self.assertEqual(report["hot_scopes"][0]["self_ns"], 9_000_000)
                self.assertEqual(report["gaps"], [])


if __name__ == "__main__":
    unittest.main()
