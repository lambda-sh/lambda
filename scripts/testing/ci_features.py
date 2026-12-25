"""Select and verify platform-supported Cargo features for CI and profiling."""

import argparse
import json
import os
import subprocess
import sys

ENGINE = "lambda-rs"
PLATFORM = "lambda-rs-platform"
DEFAULT_EXCLUDES = ("lambda-audio-tool", "lambda-demos-audio", "lambda-demos-physics")

BACKENDS = {
    ENGINE: {
        "linux": {"with-vulkan", "with-wgpu-vulkan", "with-opengl", "with-wgpu-gl"},
        "darwin": {"with-metal", "with-wgpu-metal"},
        "win32": {"with-dx11", "with-dx12", "with-wgpu-dx12", "with-vulkan",
                  "with-wgpu-vulkan", "with-opengl", "with-wgpu-gl"},
    },
    PLATFORM: {
        "linux": {"wgpu-with-vulkan", "wgpu-with-gl"},
        "darwin": {"wgpu-with-metal"},
        "win32": {"wgpu-with-dx12", "wgpu-with-vulkan", "wgpu-with-gl"},
    },
}
SCOPES = {"engine": ENGINE, "platform": PLATFORM, "workspace": None}


def cargo_inventory():
    """Read feature names directly from the workspace manifests."""
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        encoding="utf-8",
    )
    return {package["name"]: set(package["features"])
            for package in json.loads(metadata)["packages"]}


def resolve_target(system=None, target=None):
    """Determine the backend platform from the explicit or configured Cargo target."""
    target = target or os.environ.get("CARGO_BUILD_TARGET") or None
    if target is None:
        return system or sys.platform, None

    configuration = subprocess.check_output(
        ["rustc", "--print", "cfg", "--target", target], encoding="utf-8",
    )
    target_os = next((line.removeprefix('target_os="').removesuffix('"')
                      for line in configuration.splitlines() if line.startswith('target_os="')), None)
    target_system = {"linux": "linux", "macos": "darwin", "windows": "win32"}.get(target_os)
    if target_system is None:
        raise ValueError(f"Unsupported operating system {target_os!r} for Cargo target {target}")
    if system is not None and system != target_system:
        raise ValueError(f"Cargo target {target} requires --system {target_system}, got {system}")
    return target_system, target


def supported_features(package, available, system):
    """Filter only backend switches, rejecting unclassified new backend flags."""
    available = set(available) - {"default"}
    if package not in BACKENDS:
        return available

    supported = BACKENDS[package][system]
    known = set().union(*BACKENDS[package].values())
    prefix = "with-" if package == ENGINE else "wgpu-with-"
    classified = known | ({"with-wgpu"} if package == ENGINE else set())
    unknown = {flag for flag in available if flag.startswith(prefix)} - classified
    if unknown or not known <= available:
        raise ValueError(f"{package}: update backend mapping for {unknown | (known - available)}")
    return (available - known) | supported


def selection(inventory, scope, configuration, system=None):
    """Return package-qualified features for one configuration on a supported OS."""
    system = system or sys.platform
    if system not in BACKENDS[ENGINE]:
        raise ValueError(f"Unsupported CI platform: {system}")
    if configuration == "control" and scope != "engine":
        raise ValueError("The profiling control applies to the engine only")
    if configuration == "default":
        return []

    packages = inventory if scope == "workspace" else [SCOPES[scope]]
    selected = []
    for package in packages:
        flags = supported_features(package, inventory[package], system)
        if configuration == "control":
            flags = {flag for flag in flags if not flag.startswith("profiling")}
        selected.extend(f"{package}/{flag}" for flag in flags)
    return sorted(selected)


def cargo_arguments(scope, configuration, inventory=None, system=None):
    """Return feature arguments and exclusions, without a blank feature option."""
    if inventory is None:
        inventory = cargo_inventory()
    features = selection(inventory, scope, configuration, system)
    if features:
        return ["--features", ",".join(features)]
    if scope == "workspace" and configuration == "default":
        return [argument for package in DEFAULT_EXCLUDES for argument in ("--exclude", package)]
    return []


def resolved_features(listing):
    """Read package features from Cargo's dependency tree."""
    resolved = {}
    for line in listing.splitlines():
        if not line:
            continue
        description, flags = line.split("|", 1)
        package = description.split()[0]
        resolved.setdefault(package, set()).update(flags.removesuffix(" (*)").split(","))
    return {package: flags - {""} for package, flags in resolved.items()}


def verify(inventory, scope, configuration, system=None, target=None):
    """Verify the resolved graph and return the exact feature and target arguments."""
    system, target = resolve_target(system, target)
    if target is None and system != sys.platform:
        raise ValueError(f"Verifying --system {system} requires an explicit --target")
    packages = ["--workspace"] if scope == "workspace" else ["-p", SCOPES[scope]]
    arguments = cargo_arguments(scope, configuration, inventory, system)
    if target:
        arguments.extend(["--target", target])
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", *packages, *arguments,
         "--edges", "normal,build,dev", "--prefix", "none", "--format", "{p}|{f}"],
        encoding="utf-8",
    )
    resolved = resolved_features(tree)

    if configuration == "default":
        defaults = {ENGINE: {"default", "with-wgpu"},
                    PLATFORM: {"default", "wgpu", "shader-backend-naga"}}
        for package, expected in defaults.items():
            if package == ENGINE and scope == "platform":
                continue
            if resolved.get(package) != expected:
                raise ValueError(f"{package}: expected {expected}, resolved {resolved.get(package)}")
        for package in ("rapier2d", "cpal", "symphonia", "harfrust", "skrifa"):
            if package in resolved:
                raise ValueError(f"Default build unexpectedly includes {package}")
        if resolved.get("lambda-rs-profiler", set()) - {"default"}:
            raise ValueError("Default build unexpectedly enables recording")
        if scope == "engine" and "lambda-rs-profiler" in resolved:
            raise ValueError("Default engine unexpectedly includes the profiler")
        return arguments

    for feature in selection(inventory, scope, configuration, system):
        package, flag = feature.split("/", 1)
        if flag not in resolved.get(package, set()):
            raise ValueError(f"Missing selected feature: {feature}")
    for package, backends in BACKENDS.items():
        unexpected = (set().union(*backends.values()) - backends[system]) & resolved.get(package, set())
        if unexpected:
            raise ValueError(f"{package}: unsupported backend features {unexpected}")
    if configuration == "control":
        if (any(flag.startswith("profiling") for flag in resolved.get(ENGINE, set()))
                or "lambda-rs-profiler" in resolved):
            raise ValueError("Benchmark control unexpectedly includes profiling")
    return arguments


def main():
    """Print Cargo arguments for a CI shell, optionally verifying the resolved tree."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scope", choices=SCOPES, required=True)
    parser.add_argument("--configuration", choices=("default", "full", "control"), required=True)
    parser.add_argument("--system", choices=BACKENDS[ENGINE],
                        help="Select a platform or confirm the platform of a Cargo target")
    parser.add_argument("--target", help="Cargo target triple for feature selection and graph verification")
    parser.add_argument("--verify", action="store_true")
    options = parser.parse_args()
    inventory = cargo_inventory()
    try:
        if options.verify:
            arguments = verify(inventory, options.scope, options.configuration, options.system, options.target)
        else:
            system, target = resolve_target(options.system, options.target)
            arguments = cargo_arguments(options.scope, options.configuration, inventory, system)
            if target:
                arguments.extend(["--target", target])
    except (ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
    print(" ".join(arguments), end="")


if __name__ == "__main__":
    main()
