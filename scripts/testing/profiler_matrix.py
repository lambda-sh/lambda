"""Verify profiler feature isolation and run each selection in its own Cargo process.

Run from the workspace root with Python 3. Use --graph-only to inspect the
resolved normal dependencies without compiling or running the test binaries.
"""

import argparse
import json
import re
import subprocess
import sys

ENGINE = "lambda-rs"
PLATFORM = "lambda-rs-platform"
READER = "lambda-rs-profiler"
TOOL = "lambda-profile-tool"

# Mirror the public contract independently of the manifests under test.
STANDARD = {f"profiling-{name}" for name in ("runtime", "render", "gpu", "physics", "audio")}
HEAP = {"profiling-allocations", "profiling-heap-baseline",
        "profiling-allocation-scopes", "profiling-allocation-stacks"}
PROBES = {
    "profiling-gpu": "profile-gpu-timestamps",
    "profiling-gpu-detail": "profile-gpu-draw-timestamps",
    "profiling-render-errors": "profile-render-errors",
    "profiling-resources": "profile-process-memory",
    "profiling-allocation-stacks": "profile-stack-capture",
}
RECORDER = {"record", "record-all", "segments"}
REQUIRES = {
    "profiling-core": {"record"},
    "profiling": STANDARD | {"profiling-resources", "profiling-continuous"},
    "profiling-all": {"profiling", "profiling-render-errors"} | HEAP
                     | {name + "-detail" for name in STANDARD},
    "profiling-render-errors": {"profiling-render"},
    "profiling-continuous": {"segments"},
    "profile-probes": set(PROBES.values()),
    "profile-gpu-draw-timestamps": {"profile-gpu-timestamps"},
    "record-all": {"segments"},
    "segments": {"record"},
    **{name + "-detail": {name} for name in STANDARD},
    **{name: {"profiling-allocator"} for name in HEAP},
}


def dependencies(selection):
    """Expand profile switches and their platform mappings to a fixed point."""
    resolved = set()
    pending = selection.split(",")
    while pending:
        name = pending.pop()
        if not name or name in resolved:
            continue
        resolved.add(name)
        pending.extend(REQUIRES.get(name, ()))
        if name in PROBES:
            pending.append(PROBES[name])
        if name.startswith("profiling-"):
            pending.append("profiling-core")
    return resolved


def profile_flags(package, flags):
    """Exclude unrelated backend, validation and operating system features."""
    if package == ENGINE:
        return {name for name in flags if name.startswith("profiling")}
    if package == PLATFORM:
        return {name for name in flags if name.startswith("profile-")}
    return set(flags) - {"", "default"}


def check_graph(package, selection, listing):
    """Reject missing and extra features, including unwanted optional libraries."""
    actual = {}
    for line in listing.splitlines():
        description, flags = line.split("|", 1)
        name = description.split()[0]
        actual.setdefault(name, set()).update(flags.removesuffix(" (*)").split(","))
    expected = dependencies(selection)
    owners = {package}
    if package == ENGINE:
        owners.add(PLATFORM)
    if package == TOOL or "record" in expected:
        owners.add(READER)
    for owner in (ENGINE, PLATFORM, READER):
        if (owner in actual) != (owner in owners):
            raise ValueError(f"unexpected dependency state for {owner}: {owner in actual}")
        if owner not in owners:
            continue
        enabled = profile_flags(owner, actual[owner])
        wanted = expected & RECORDER if owner == READER else profile_flags(owner, expected)
        if enabled != wanted:
            raise ValueError(f"{owner}: missing {wanted - enabled}, extra {enabled - wanted}")

    libraries = {
        "rapier2d": {"physics-2d"},
        "cpal": {"audio", "audio-playback", "audio-output-device"},
        "symphonia": {"audio", "audio-playback", "audio-sound-buffer-wav",
                      "audio-sound-buffer-vorbis"},
        "harfrust": {"text", "text-layout", "text-rendering", "text-markup"},
        "skrifa": {"text", "text-layout", "text-rendering", "text-markup"},
    }
    if package in (READER, TOOL):
        libraries.update({"wgpu": set(), "winit": set()})
    for library, triggers in libraries.items():
        if (library in actual) != bool(triggers & expected):
            raise ValueError(f"unexpected dependency state for {library}: {library in actual}")


def cargo(*arguments, capture=False):
    """Fail the current job at the first unsuccessful Cargo invocation."""
    command = ["cargo", arguments[0], "--locked", *arguments[1:]]
    print(" ".join(command), flush=True)
    return subprocess.run(command, check=True, text=True, encoding="utf-8",
                          stdout=subprocess.PIPE if capture else None).stdout


def cases():
    """Require a deliberate matrix update whenever the feature inventory changes."""
    metadata = json.loads(cargo("metadata", "--no-deps", "--format-version", "1", capture=True))
    manifests = {item["name"]: item["features"] for item in metadata["packages"]}
    inventory = dependencies("profiling-all,profile-probes,record-all")
    for package in (READER, PLATFORM, ENGINE):
        features = profile_flags(package, manifests[package])
        required = RECORDER if package == READER else profile_flags(package, inventory)
        if features != required:
            raise ValueError(f"{package}: update matrix or manifest for {features ^ required}")
        yield package, ""
        for feature in sorted(features):
            yield package, feature
    yield TOOL, ""
    for subsystem in ("audio-output-device", "audio-sound-buffer-wav",
                      "audio-sound-buffer-vorbis", "audio-playback"):
        yield ENGINE, f"profiling-audio-detail,{subsystem}"
    yield ENGINE, "profiling-physics-detail,physics-2d"
    yield ENGINE, "profiling-all,physics-2d,audio"


def verify(package, selection):
    """Resolve only normal edges, so dev dependencies cannot mask a leak."""
    flags = ["--features", selection] if selection else []
    arguments = ["-p", package, *flags]
    tree = cargo("tree", *arguments, "--edges", "normal", "--prefix", "none",
                 "--format", "{p}|{f}", capture=True)
    check_graph(package, selection, tree)
    print(f"Verified {package} {selection or 'default'}", flush=True)


def vulkan_test_arguments():
    """Serialize Linux GPU tests if the loader lacks the upstream locking fix.

    Concurrent instances can race debug object naming before Vulkan 1.4.345.
    See https://github.com/KhronosGroup/Vulkan-Loader/pull/1866. Pass the
    option to libtest directly so child processes keep their output format.
    """
    if sys.platform != "linux":
        return []
    try:
        version = subprocess.check_output(
            ["dpkg-query", "-W", "-f=${Version}", "libvulkan1"],
            text=True, stderr=subprocess.DEVNULL,
        )
    except (FileNotFoundError, subprocess.CalledProcessError):
        version = ""

    release = re.match(r"^(?:\d+:)?(\d+)\.(\d+)\.(\d+)", version)
    if release is None or tuple(map(int, release.groups())) < (1, 4, 345):
        return ["--test-threads=1"]
    return []


def test(package, selection, device_arguments):
    """Exercise individual gates, release recording and full subsystem suites."""
    arguments = ["-p", package]
    if selection:
        arguments.extend(["--features", selection])
    if package == ENGINE:
        harness = ["--", *device_arguments] if device_arguments else []
        if selection == "profiling":
            cargo("test", *arguments, "--release", *harness)
        elif selection == "profiling-all,physics-2d,audio":
            cargo("test", *arguments, *harness)
            cargo("clippy", *arguments, "--all-targets", "--", "-D", "warnings")
        else:
            cargo("test", *arguments, "--test", "integration")
    elif package == PLATFORM:
        cargo("test", *arguments, "--lib", "--", "--nocapture", *device_arguments)
    else:
        cargo("test", *arguments)
        if selection == "segments":
            cargo("test", *arguments, "--example", "frame_hitch")


def main():
    """Check all resolutions first, then exercise the same isolated selections."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--graph-only", action="store_true")
    options = parser.parse_args()
    selections = list(cases())
    for package, selection in selections:
        verify(package, selection)
    if not options.graph_only:
        device_arguments = vulkan_test_arguments()
        cargo("build", "-p", ENGINE, "--release")
        for package, selection in selections:
            test(package, selection, device_arguments)
    print(f"Passed {len(selections)} profiler configurations on {sys.platform}")


if __name__ == "__main__":
    main()
