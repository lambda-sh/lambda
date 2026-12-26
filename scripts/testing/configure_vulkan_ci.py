"""Configure Ubuntu's headless Vulkan tests in GitHub Actions."""

import os
from pathlib import Path

from profiler_matrix import vulkan_test_arguments


def vulkan_environment(manifests):
    """Select Mesa when available and require a working device on the runner."""
    settings = {"WGPU_BACKEND": "vulkan", "LAMBDA_REQUIRE_GPU_ADAPTER": "1"}
    for manifest in sorted(manifests):
        if "lvp_icd" in manifest.name or "lavapipe" in manifest.name:
            settings["VK_ICD_FILENAMES"] = str(manifest)
            break

    return settings


def main():
    """Publish settings for subsequent steps, including Cargo's test harness."""
    manifests = Path("/usr/share/vulkan/icd.d").glob("*.json")
    settings = vulkan_environment(manifests)
    if vulkan_test_arguments():
        settings["RUST_TEST_THREADS"] = "1"
    print(f"Vulkan test environment {settings}")
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as output:
        for name, value in settings.items():
            print(f"{name}={value}", file=output)


if __name__ == "__main__":
    main()
