"""Check Ubuntu software driver selection without requiring a device."""

from pathlib import Path
import unittest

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


if __name__ == "__main__":
    unittest.main()
