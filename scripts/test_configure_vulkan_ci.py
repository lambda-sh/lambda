"""Check Ubuntu software driver selection without requiring a device."""

from pathlib import Path
import os
import tempfile
import unittest
from unittest.mock import patch

import configure_vulkan_ci
from configure_vulkan_ci import vulkan_environment


class VulkanEnvironmentTests(unittest.TestCase):
    """Check the headless device requirements on the hosted runner."""

    def test_software_driver_selection(self):
        """Select only Mesa's software driver across Ubuntu filename changes."""
        hardware = Path("intel_icd.json")
        for filename in ("lvp_icd.json", "lvp_icd.x86_64.json", "lavapipe.json"):
            with self.subTest(filename=filename):
                manifests = [hardware, Path(filename)]
                settings = vulkan_environment(manifests)
                self.assertEqual(settings["VK_ICD_FILENAMES"], filename)
                self.assertEqual(settings["WGPU_BACKEND"], "vulkan")

        settings = vulkan_environment([hardware])
        self.assertNotIn("VK_ICD_FILENAMES", settings)
        self.assertEqual(settings["LAMBDA_REQUIRE_GPU_ADAPTER"], "1")

    def test_publish_loader_isolation(self):
        """Serialize GPU tests in every workflow using an affected Vulkan loader."""
        for arguments in ([], ["--test-threads=1"]):
            with self.subTest(arguments=arguments), tempfile.TemporaryDirectory() as folder:
                environment = Path(folder) / "github-env"
                with (patch.dict(os.environ, {"GITHUB_ENV": str(environment)}),
                      patch.object(configure_vulkan_ci, "vulkan_test_arguments", return_value=arguments)):
                    configure_vulkan_ci.main()
                self.assertEqual("RUST_TEST_THREADS=1" in environment.read_text(), bool(arguments))


if __name__ == "__main__":
    unittest.main()
