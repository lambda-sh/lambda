"""Verify the shared feature selection against the workspace manifests."""

import unittest
from unittest.mock import patch

import ci_features as features


class FeatureSelectionTests(unittest.TestCase):
    """Check platform exclusions and completeness of the selected engine features."""

    @classmethod
    def setUpClass(cls):
        """Read the actual feature inventory to detect additions to Cargo.toml."""
        cls.inventory = features.cargo_inventory()

    def test_platform_backend_selection(self):
        """Full builds must cover every non-backend feature and only native backends."""
        expected = {
            "linux": {"with-vulkan", "with-wgpu-vulkan", "with-opengl", "with-wgpu-gl"},
            "darwin": {"with-metal", "with-wgpu-metal"},
            "win32": {"with-dx11", "with-dx12", "with-wgpu-dx12", "with-vulkan",
                      "with-wgpu-vulkan", "with-opengl", "with-wgpu-gl"},
        }
        common = {flag for flag in self.inventory[features.ENGINE]
                  if flag != "default" and not flag.startswith("with-")} | {"with-wgpu"}
        for system, backends in expected.items():
            with self.subTest(system=system):
                selected = features.selection(self.inventory, "engine", "full", system)
                self.assertEqual(set(selected), {f"{features.ENGINE}/{flag}"
                                                 for flag in common | backends})

    def test_workspace_enables_demo_and_independent_features(self):
        """A full workspace must also build gated demos and profiler crate tests."""
        required_features = {"lambda-demos-render/input-mapping",
                             "lambda-demos-render/text",
                             "lambda-demos-physics/physics-2d",
                             "lambda-demos-audio/audio",
                             "lambda-rs-profiler/record-all",
                             "lambda-rs-platform/profile-probes",
                             "lambda-rs-platform/text",
                             "lambda-rs/text"}
        for system in ("linux", "darwin", "win32"):
            with self.subTest(system=system):
                selected = set(features.selection(self.inventory, "workspace", "full", system))
                engine_features = set(features.selection(self.inventory, "engine", "full", system))
                self.assertLessEqual(engine_features, selected)
                self.assertLessEqual(required_features, selected)
                platform_flags = {flag.split("/", 1)[1] for flag in selected
                                  if flag.startswith("lambda-rs-platform/wgpu-with-")}
                expected = {"linux": {"wgpu-with-vulkan", "wgpu-with-gl"},
                            "darwin": {"wgpu-with-metal"},
                            "win32": {"wgpu-with-dx12", "wgpu-with-vulkan", "wgpu-with-gl"}}
                self.assertEqual(platform_flags, expected[system])

    def test_defaults_exclude_feature_activating_packages(self):
        """Do not pass empty features or let demo and tool features leak into defaults."""
        for system in ("linux", "darwin", "win32"):
            with self.subTest(system=system):
                self.assertEqual(features.cargo_arguments("engine", "default", self.inventory, system), [])
                self.assertEqual(features.cargo_arguments("workspace", "default", self.inventory, system),
                                 ["--exclude", "lambda-audio-tool", "--exclude", "lambda-demos-audio",
                                  "--exclude", "lambda-demos-physics"])

    def test_control_only_removes_profiling(self):
        """Both benchmark binaries must use identical non-profiling engine features."""
        for system in ("linux", "darwin", "win32"):
            with self.subTest(system=system):
                full = features.selection(self.inventory, "engine", "full", system)
                control = features.selection(self.inventory, "engine", "control", system)
                self.assertIn("lambda-rs/profiling-all", full)
                self.assertEqual(control, [flag for flag in full if not flag.startswith("lambda-rs/profiling")])

    def test_unclassified_backends_fail(self):
        """Require a platform policy for any new graphics backend switch."""
        for package, flag in ((features.ENGINE, "with-example"),
                              (features.PLATFORM, "wgpu-with-example")):
            with self.subTest(package=package), self.assertRaisesRegex(ValueError, flag):
                features.supported_features(package, self.inventory[package] | {flag}, "linux")

    def test_default_graph_rejects_optional_dependencies(self):
        """A successful Cargo resolution must still fail if defaults activate optional features."""
        tree = ("lambda-rs v1|default,with-wgpu\n"
                "lambda-rs-platform v1|default,shader-backend-naga,wgpu\n\n")
        with patch.object(features.subprocess, "check_output", return_value=tree):
            features.verify(self.inventory, "engine", "default", "linux")
        for extra in ("lambda-rs v1|physics-2d\n", "rapier2d v1|\n", "harfrust v1|\n",
                      "skrifa v1|\n", "lambda-rs-profiler v1|\n"):
            with self.subTest(extra=extra), patch.object(features.subprocess, "check_output", return_value=tree + extra):
                with self.assertRaises(ValueError):
                    features.verify(self.inventory, "engine", "default", "linux")


if __name__ == "__main__":
    unittest.main()
