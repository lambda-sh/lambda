"""Broken Cargo resolutions must fail before expensive platform tests."""

import unittest
from unittest.mock import call, patch

import profiler_matrix as matrix


class VulkanTestIsolation(unittest.TestCase):
    """Limit serialization to the affected test commands on Linux."""

    @patch.object(matrix.sys, "platform", "linux")
    def test_loader_version_boundary(self):
        """Cover the failing Ubuntu package and the first fixed release."""
        for version in ("1.4.341.0-1", "1.4.344-1ubuntu1", "unknown"):
            with patch.object(matrix.subprocess, "check_output", return_value=version):
                self.assertEqual(matrix.vulkan_test_arguments(), ["--test-threads=1"])

        for version in ("1.4.345.0-1", "1.5.0-1", "1:1.4.345-1"):
            with patch.object(matrix.subprocess, "check_output", return_value=version):
                self.assertEqual(matrix.vulkan_test_arguments(), [])

        with patch.object(matrix.subprocess, "check_output", side_effect=FileNotFoundError):
            self.assertEqual(matrix.vulkan_test_arguments(), ["--test-threads=1"])

    def test_other_platforms_keep_parallel_tests(self):
        """Avoid querying an Ubuntu package on macOS and Windows."""
        with patch.object(matrix.subprocess, "check_output") as query:
            for platform in ("darwin", "win32"):
                with patch.object(matrix.sys, "platform", platform):
                    self.assertEqual(matrix.vulkan_test_arguments(), [])
            query.assert_not_called()

    def test_device_arguments_stay_on_test_commands(self):
        """Keep Clippy and isolated integration runs free of harness options."""
        serial = ["--test-threads=1"]
        features = "profiling-all,physics-2d,audio"
        engine = ["-p", matrix.ENGINE, "--features"]
        with patch.object(matrix, "cargo") as cargo:
            matrix.test(matrix.ENGINE, features, serial)
            matrix.test(matrix.ENGINE, "profiling", serial)
            matrix.test(matrix.ENGINE, "profiling-core", serial)
            matrix.test(matrix.PLATFORM, "", serial)
        self.assertEqual(cargo.call_args_list, [
            call("test", *engine, features, "--", *serial),
            call("clippy", *engine, features, "--all-targets", "--", "-D", "warnings"),
            call("test", *engine, "profiling", "--release", "--", *serial),
            call("test", *engine, "profiling-core", "--test", "integration"),
            call("test", "-p", matrix.PLATFORM, "--lib", "--", "--nocapture", *serial),
        ])


class FeatureResolutionTests(unittest.TestCase):
    """Exercise the same checks used against independent Cargo trees."""

    def test_default_and_reader_exclude_recorder(self):
        """Even an unused recorder dependency costs a default build."""
        default = "lambda-rs v1|default,with-wgpu\nlambda-rs-platform v1|wgpu"
        reader = "lambda-profile-tool v1|\nlambda-rs-profiler v1|"
        matrix.check_graph(matrix.ENGINE, "", default)
        matrix.check_graph(matrix.TOOL, "", reader)
        for package, tree in [(matrix.ENGINE, default), (matrix.TOOL, reader)]:
            with self.assertRaisesRegex(ValueError, "lambda-rs-profiler"):
                matrix.check_graph(package, "", tree + "\nlambda-rs-profiler v1|record")

    def test_draws_require_the_entire_pass_path(self):
        """A working umbrella can conceal a broken individual mapping."""
        tree = (
            "lambda-rs v1|profiling-core,profiling-gpu,profiling-gpu-detail\n"
            "lambda-rs-platform v1|profile-gpu-timestamps,profile-gpu-draw-timestamps\n"
            "lambda-rs-profiler v1|record"
        )
        selection = "profiling-gpu-detail"
        matrix.check_graph(matrix.ENGINE, selection, tree)
        for feature in ["profiling-core", "profiling-gpu,", "profile-gpu-timestamps", "record"]:
            with self.subTest(feature=feature), self.assertRaises(ValueError):
                matrix.check_graph(matrix.ENGINE, selection, tree.replace(feature, ""))

    def test_observers_do_not_install_subsystems(self):
        """Detect implicit optional libraries even if the flags look right."""
        tree = (
            "lambda-rs v1|profiling-core,profiling-audio,profiling-physics\n"
            "lambda-rs-platform v1|wgpu\nlambda-rs-profiler v1|record"
        )
        selection = "profiling-audio,profiling-physics"
        matrix.check_graph(matrix.ENGINE, selection, tree)
        for library in ["rapier2d", "cpal", "symphonia", "harfrust", "skrifa"]:
            with self.subTest(library=library), self.assertRaisesRegex(ValueError, library):
                matrix.check_graph(matrix.ENGINE, selection, tree + f"\n{library} v1|")


if __name__ == "__main__":
    unittest.main()
