"""Regression tests for Ninja discovery; no native SDK download is needed."""
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "build_video_deps", Path(__file__).with_name("build-video-deps.py"))
video = importlib.util.module_from_spec(spec)
spec.loader.exec_module(video)


class NinjaDiscoveryTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.environment = patch.dict(os.environ, {"PATH": ""}, clear=True)
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.name = "ninja.exe" if video.WINDOWS else "ninja"

    def executable(self, directory):
        path = self.root / directory / self.name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("test executable")
        path.chmod(0o755)
        return path.resolve()

    def test_explicit_executable_takes_precedence(self):
        chosen = self.executable("custom tools")
        self.executable("managed/nested")
        os.environ["NINJA"] = str(chosen)
        self.assertEqual(video.find_ninja(self.root / "managed"), str(chosen))

    def test_invalid_explicit_executable_does_not_fall_back(self):
        self.executable("managed")
        os.environ["NINJA"] = str(self.root / "missing")
        with self.assertRaisesRegex(RuntimeError, "NINJA is not executable"):
            video.find_ninja(self.root)

    def test_path_executable_is_used(self):
        chosen = self.executable("system tools")
        self.executable("managed/nested")
        os.environ["PATH"] = str(chosen.parent)
        self.assertEqual(video.find_ninja(self.root / "managed"), str(chosen))

    def test_managed_installation_does_not_assume_a_directory(self):
        chosen = self.executable("unusual wheel layout/tools")
        self.assertEqual(video.find_ninja(self.root), str(chosen))

    def test_missing_and_ambiguous_installations_fail_clearly(self):
        with self.assertRaisesRegex(RuntimeError, "found 0"):
            video.find_ninja(self.root)
        self.executable("one")
        self.executable("two")
        with self.assertRaisesRegex(RuntimeError, "found 2"):
            video.find_ninja(self.root)


if __name__ == "__main__":
    unittest.main()
