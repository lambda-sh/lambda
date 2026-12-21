"""Broken Cargo resolutions must fail before expensive platform tests."""

import unittest

import profiler_matrix as matrix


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
        for library in ["rapier2d", "cpal", "symphonia"]:
            with self.subTest(library=library), self.assertRaisesRegex(ValueError, library):
                matrix.check_graph(matrix.ENGINE, selection, tree + f"\n{library} v1|")


if __name__ == "__main__":
    unittest.main()
