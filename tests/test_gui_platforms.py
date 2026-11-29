"""The vault window on macOS and Linux. The system's commands are stood in for, so these run anywhere."""
import os
import plistlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from sw2sc import gui


def done(code=0, out=b"", err=b""):
    return subprocess.CompletedProcess([], code, out, err)


class MacTests(unittest.TestCase):
    def setUp(self):
        patch = mock.patch.object(gui.sys, "platform", "darwin")
        patch.start()
        self.addCleanup(patch.stop)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = os.path.realpath(tmp.name)

    def bundle(self):
        app = os.path.join(self.dir, "SolidCraft.app")
        os.makedirs(os.path.join(app, "Contents", "MacOS"))
        open(os.path.join(app, "Contents", "MacOS", "SolidCraft"), "w").close()
        with open(os.path.join(app, "Contents", "Info.plist"), "wb") as fh:
            plistlib.dump({"CFBundleShortVersionString": "0.52.0"}, fh)
        return app

    def test_folder_dialog(self):
        with mock.patch.object(gui.subprocess, "run", return_value=done(out=b"/chosen/folder/\n")) as run:
            self.assertEqual(gui.pick_folder("Title", self.dir), "/chosen/folder")
        command = run.call_args[0][0]
        self.assertEqual(command[0], "osascript")
        self.assertEqual(command[-2:], ["Title", self.dir])  # arguments, not part of the script
        with mock.patch.object(gui.subprocess, "run", return_value=done(1, err=b"User canceled. (-128)")):
            self.assertIsNone(gui.pick_folder("Title"))

    def test_finds_and_opens_the_app(self):
        app = self.bundle()
        with mock.patch.object(gui, "load_settings", return_value={"solidcraft": app}):
            self.assertEqual(gui.find_solidcraft(), app)
            self.assertEqual(gui.app_version(app), (0, 52, 0))
            with mock.patch.object(gui.subprocess, "run", return_value=done()) as run:
                gui.open_in_solidcraft("part.solidcraft")
            self.assertEqual(run.call_args[0][0], ["open", "-a", app, os.path.abspath("part.solidcraft")])
            with mock.patch.object(gui.subprocess, "run", return_value=done(1, err=b"no")):
                with self.assertRaises(OSError):
                    gui.open_in_solidcraft("part.solidcraft")

    def test_show_selects_a_file_and_opens_a_folder(self):
        path = os.path.join(self.dir, "part.solidcraft")
        open(path, "w").close()
        plain = os.path.join(self.dir, "vault")
        os.mkdir(plain)
        with mock.patch.object(gui.subprocess, "run", return_value=done()) as run:
            self.assertTrue(gui.show_in_file_manager(path))
            self.assertEqual(run.call_args[0][0], ["open", "-R", os.path.abspath(path)])
            self.assertTrue(gui.show_in_file_manager(plain))
            self.assertEqual(run.call_args[0][0], ["open", os.path.abspath(plain)])
            self.assertFalse(gui.show_in_file_manager(os.path.join(self.dir, "missing")))


@unittest.skipIf(os.name == "nt", "Linux paths and processes")
class LinuxTests(unittest.TestCase):
    def setUp(self):
        patch = mock.patch.object(gui.sys, "platform", "linux")
        patch.start()
        self.addCleanup(patch.stop)

    def test_folder_dialog(self):
        with mock.patch.object(gui.shutil, "which", side_effect=lambda n: "/bin/zenity" if n == "zenity" else None), \
                mock.patch.object(gui.subprocess, "run", return_value=done(out=b"/chosen\n")) as run:
            self.assertEqual(gui.pick_folder("Title"), "/chosen")
            self.assertIn("--directory", run.call_args[0][0])
            self.assertIsNone(gui.dialog_problem())
        with mock.patch.object(gui.shutil, "which", return_value=None):
            self.assertIsNone(gui.pick_folder("Title"))
            self.assertIn("zenity", gui.dialog_problem())

    def test_open_starts_a_flatpak(self):
        with mock.patch.object(gui, "load_settings", return_value={"reuse_window": False}), \
                mock.patch.object(gui, "find_solidcraft", return_value="flatpak:" + gui.FLATPAK_ID), \
                mock.patch.object(gui.subprocess, "Popen") as started:
            gui.open_in_solidcraft("part.solidcraft")
        self.assertEqual(started.call_args[0][0], ["flatpak", "run", gui.FLATPAK_ID, "--new-instance",
                                                   os.path.abspath("part.solidcraft")])

    def test_show_falls_back_to_the_folder(self):
        with tempfile.NamedTemporaryFile() as fh, \
                mock.patch.object(gui.shutil, "which", return_value=None), \
                mock.patch.object(gui.subprocess, "Popen") as started:
            started.return_value.wait.return_value = 0
            self.assertTrue(gui.show_in_file_manager(fh.name))
            self.assertEqual(started.call_args[0][0], ["xdg-open", os.path.dirname(fh.name)])


if __name__ == "__main__":
    unittest.main()
