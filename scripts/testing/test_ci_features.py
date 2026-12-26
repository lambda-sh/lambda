"""Verify the shared feature selection against the workspace manifests."""

import contextlib
import io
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

    def test_cross_target_cli_selects_target_features(self):
        """A macOS host must select Windows features when the Cargo target is Windows."""
        target = "x86_64-pc-windows-msvc"
        selected = features.selection(self.inventory, "engine", "full", "win32")
        expected = ["--features", ",".join(selected), "--target", target]
        flags = [feature.split("/", 1)[1] for feature in selected]
        tree = (f"lambda-rs v1|{','.join(flags)}\n"
                "lambda-rs-platform v1|wgpu-with-dx12,wgpu-with-gl,wgpu-with-vulkan\n")

        for source, verify_graph in (("argument", True), ("environment", True), ("argument", False)):
            arguments = ["ci_features.py", "--scope", "engine", "--configuration", "full"]
            if source == "argument":
                arguments.extend(["--target", target])
            responses = ['target_os="windows"\n']
            if verify_graph:
                arguments.append("--verify")
                responses.append(tree)
            environment_target = target if source == "environment" else ""

            with (self.subTest(source=source, verify=verify_graph),
                  patch.object(features.sys, "platform", "darwin"),
                  patch.object(features.sys, "argv", arguments),
                  patch.dict(features.os.environ, {"CARGO_BUILD_TARGET": environment_target}),
                  patch.object(features, "cargo_inventory", return_value=self.inventory),
                  patch.object(features.subprocess, "check_output",
                               side_effect=responses) as commands,
                  contextlib.redirect_stdout(io.StringIO()) as output):
                features.main()

                self.assertEqual(output.getvalue(), " ".join(expected))
                self.assertEqual(commands.call_args_list[0].args[0],
                                 ["rustc", "--print", "cfg", "--target", target])
                self.assertEqual(commands.call_count, len(responses))
                if verify_graph:
                    tree_command = commands.call_args_list[1].args[0]
                    self.assertEqual(tree_command[5:5 + len(expected)], expected)

    def test_target_rejects_conflicting_platform(self):
        """Explicit OS selection must agree with the resolved Cargo target."""
        target = "x86_64-pc-windows-msvc"
        with patch.object(features.subprocess, "check_output", return_value='target_os="windows"\n') as command:
            self.assertEqual(features.resolve_target("win32", target), ("win32", target))
            with self.assertRaisesRegex(ValueError, "requires --system win32"):
                features.verify(self.inventory, "engine", "full", "darwin", target)
            self.assertEqual(command.call_count, 2)

        with (patch.object(features.sys, "platform", "darwin"),
              patch.dict(features.os.environ, {"CARGO_BUILD_TARGET": ""}),
              patch.object(features.subprocess, "check_output") as command):
            with self.assertRaisesRegex(ValueError, "requires an explicit --target"):
                features.verify(self.inventory, "engine", "full", "win32")
            command.assert_not_called()

    def test_target_rejects_unsupported_operating_system(self):
        """Do not mistake Android triples containing linux for desktop Linux targets."""
        with patch.object(features.subprocess, "check_output", return_value='target_os="android"\n'):
            with self.assertRaisesRegex(ValueError, "Unsupported operating system 'android'"):
                features.resolve_target(target="aarch64-linux-android")

    def test_default_graph_rejects_optional_dependencies(self):
        """A successful Cargo resolution must still fail if defaults activate optional features."""
        tree = ("lambda-rs v1|default,with-wgpu\n"
                "lambda-rs-platform v1|default,shader-backend-naga,wgpu\n\n")
        with patch.dict(features.os.environ, {"CARGO_BUILD_TARGET": ""}):
            with patch.object(features.subprocess, "check_output", return_value=tree):
                features.verify(self.inventory, "engine", "default")
            for extra in ("lambda-rs v1|physics-2d\n", "rapier2d v1|\n", "harfrust v1|\n",
                          "skrifa v1|\n", "lambda-rs-profiler v1|\n"):
                with self.subTest(extra=extra), patch.object(features.subprocess, "check_output", return_value=tree + extra):
                    with self.assertRaises(ValueError):
                        features.verify(self.inventory, "engine", "default")


if __name__ == "__main__":
    unittest.main()
