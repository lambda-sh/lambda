"""Stage the current Cargo release build for the platform archive."""

import argparse
import json
from pathlib import Path
import shutil
import sys


def stage(messages, output, version, root):
    """Copy only artifacts emitted by this build, preserving executable permissions."""
    artifacts = {}
    for line in messages:
        item = json.loads(line)
        if item["reason"] != "compiler-artifact" or not item.get("executable"):
            continue
        target = item["target"]
        if item["profile"]["test"]:
            continue
        if target["kind"] == ["bin"]:
            destination = "bin"
        elif target["kind"] == ["example"] and target["name"] == "minimal":
            destination = "examples"
        else:
            continue
        source = Path(item["executable"])
        key = Path(destination) / source.name
        if key in artifacts and artifacts[key] != source:
            raise ValueError(f"two build outputs would overwrite {key}")
        artifacts[key] = source

    tools = {Path("bin/lambda-profile"), Path("bin/lambda-profile.exe")}
    if tools.isdisjoint(artifacts):
        raise ValueError("missing lambda-profile binary in the current Cargo build")
    output.mkdir(parents=True, exist_ok=False)
    for name, source in artifacts.items():
        (output / name).parent.mkdir(exist_ok=True)
        shutil.copy2(source, output / name)
    assets = root / "crates/lambda-rs/assets"
    if assets.is_dir():
        shutil.copytree(assets, output / "assets", ignore=shutil.ignore_patterns(".cache"))
    for name in ("LICENSE", "LICENSE.md", "README.md", "README"):
        if (root / name).is_file():
            shutil.copy2(root / name, output / name)
    (output / "VERSION").write_text(version + "\n", encoding="utf-8")


def main():
    """Read Cargo's JSON lines from standard input at the workspace root."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("version")
    args = parser.parse_args()
    try:
        stage(sys.stdin, args.output, args.version, Path.cwd())
    except (ValueError, OSError) as error:
        sys.exit(f"Could not stage release files. {error}")


if __name__ == "__main__":
    main()
