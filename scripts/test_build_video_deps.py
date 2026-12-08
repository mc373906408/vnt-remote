"""Regression tests for native build tool discovery; no SDK download is needed."""
import importlib.util
import os
from pathlib import Path
import shutil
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
        self.assertEqual(Path(video.find_ninja(self.root / "managed")), chosen)

    def test_invalid_explicit_executable_does_not_fall_back(self):
        self.executable("managed")
        os.environ["NINJA"] = str(self.root / "missing")
        with self.assertRaisesRegex(RuntimeError, "NINJA is not executable"):
            video.find_ninja(self.root)

    def test_path_executable_is_used(self):
        chosen = self.executable("system tools")
        self.executable("managed/nested")
        os.environ["PATH"] = str(chosen.parent)
        self.assertEqual(Path(video.find_ninja(self.root / "managed")), chosen)

    def test_managed_installation_does_not_assume_a_directory(self):
        chosen = self.executable("unusual wheel layout/tools")
        self.assertEqual(Path(video.find_ninja(self.root)), chosen)

    def test_missing_and_ambiguous_installations_fail_clearly(self):
        with self.assertRaisesRegex(RuntimeError, "found 0"):
            video.find_ninja(self.root)
        self.executable("one")
        self.executable("two")
        with self.assertRaisesRegex(RuntimeError, "found 2"):
            video.find_ninja(self.root)


class WindowsBuildToolOrderTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.environment = patch.dict(os.environ, {"PATH": ""}, clear=True)
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.msvc = self.root / "MSVC tools"
        self.msys = self.root / "MSYS2"
        self.git = self.root / "Git Bash/bin"

    def executable(self, directory, name):
        path = directory / (name + (".exe" if video.WINDOWS else ""))
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("test executable")
        path.chmod(0o755)
        return path

    def test_msvc_linker_wins_over_gnu_linker(self):
        compiler = self.executable(self.msvc, "cl")
        linker = self.executable(self.msvc, "link")
        self.executable(self.msys / "usr/bin", "link")
        os.environ["PATH"] = os.pathsep.join([str(self.msys / "usr/bin"), str(self.msvc)])
        video.prefer_windows_build_tools(self.msys)
        self.assertEqual(Path(shutil.which("cl")), compiler)
        self.assertEqual(Path(shutil.which("link")), linker)

    def test_msys_shell_tools_win_over_git_bash(self):
        self.executable(self.msvc, "cl")
        bash = self.executable(self.msys / "usr/bin", "bash")
        self.executable(self.git, "bash")
        os.environ["PATH"] = os.pathsep.join([str(self.git), str(self.msvc)])
        video.prefer_windows_build_tools(self.msys)
        self.assertEqual(Path(shutil.which("bash")), bash)

    def test_missing_msvc_fails_before_using_other_linkers(self):
        self.executable(self.msys / "usr/bin", "link")
        os.environ["PATH"] = str(self.msys / "usr/bin")
        with self.assertRaisesRegex(RuntimeError, "MSVC cl.exe is not executable"):
            video.prefer_windows_build_tools(self.msys)


if __name__ == "__main__":
    unittest.main()
