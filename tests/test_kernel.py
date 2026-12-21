import os
import tempfile
import unittest

from sw2sc import verify


class VersionTests(unittest.TestCase):
    def test_portable_release_is_discovered_without_an_inherited_environment(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            directory = os.path.join(tmp, "0.99.0", "extracted", "solidcraft-cli-0.99.0-windows-x64")
            os.makedirs(directory)
            cli = os.path.join(directory, "solidcraft-cli.exe")
            open(cli, "w").close()
            open(os.path.join(directory, "solidcraft-cli.release.json"), "w").close()
            with mock.patch.dict(os.environ, {"SOLIDCRAFT_CLI": "", "SOLIDCRAFT_RELEASES": tmp}), \
                 mock.patch.object(verify, "_cli_rank", side_effect=lambda p: (p == cli,)):
                self.assertEqual(verify.find_cli(), cli)

    def test_rebuild_budget_is_five_minutes(self):
        self.assertEqual(verify.TIME_BUDGET, 300)

    def test_a_nightly_suffix_reads_as_its_release(self):
        # the daily build: the suffix must not throw the parse away (an older release would win)
        self.assertEqual(verify._parse_version("solidcraft-cli 0.47.0-nightly.20261123.157.1"), (0, 47, 0))

    def test_a_release(self):
        self.assertEqual(verify._parse_version("solidcraft-cli 0.44.1"), (0, 44, 1))

    def test_no_numbers_at_all(self):
        self.assertEqual(verify._parse_version("solidcraft-cli unknown"), ())


class SignatureTests(unittest.TestCase):
    def ev(self, volume=100.0, area=200.0, lo=(0, 0, 0), hi=(10, 10, 10), errors=()):
        return {"volume": volume, "area": area, "lo": list(lo), "hi": list(hi), "errors": list(errors)}

    def test_too_much_material_points_at_an_island_or_a_cut(self):
        s = verify.mismatch_signature(self.ev(volume=112.0), self.ev())
        self.assertIn("too much material", s)
        self.assertIn("cut", s)

    def test_too_little_material_points_at_a_missing_feature(self):
        self.assertIn("too little material", verify.mismatch_signature(self.ev(volume=80.0), self.ev()))

    def test_same_volume_and_area_off_points_at_a_fillet(self):
        s = verify.mismatch_signature(self.ev(area=260.0), self.ev())
        self.assertIn("fillet", s)

    def test_a_shifted_box_is_named_by_axis(self):
        s = verify.mismatch_signature(self.ev(lo=(5, 0, 0)), self.ev())
        self.assertIn("box", s)

    def test_a_design_that_does_not_build_says_what_stopped_it(self):
        s = verify.mismatch_signature(self.ev(errors=["not supported yet: the fillet is larger"]), self.ev())
        self.assertIn("does not build", s)
        self.assertIn("the fillet is larger", s)

    def test_nothing_built(self):
        self.assertIn("no build", verify.mismatch_signature(None, self.ev()))


class CheckoutTests(unittest.TestCase):
    def setUp(self):
        from unittest import mock
        source = mock.patch.dict(os.environ, {"SOLIDCRAFT_SRC": ""})
        source.start()
        self.addCleanup(source.stop)

    def checkout(self):
        tmp = tempfile.mkdtemp(prefix="sw2sc-k-")
        with open(os.path.join(tmp, "Cargo.toml"), "w", encoding="utf-8") as fh:
            fh.write('[workspace.package]\nversion = "0.99.0"\nedition = "2024"\n')
        os.makedirs(os.path.join(tmp, "target", "release"))
        cli = os.path.join(tmp, "target", "release", "solidcraft-cli.exe")
        open(cli, "w").close()
        return tmp, cli

    def test_the_checkout_a_cli_sits_in_is_found(self):
        tmp, cli = self.checkout()
        self.assertEqual(verify.checkout_dir(cli), tmp)
        self.assertEqual(verify.checkout_version(tmp), (0, 99, 0))

    def test_an_unreadable_cli_is_stale_against_its_checkout(self):
        tmp, cli = self.checkout()
        status = verify.kernel_status(cli)
        self.assertTrue(status["stale"])
        line = verify.kernel_line(status)
        self.assertIn("0.99.0", line)           # the checkout's version
        self.assertIn("STALE", line)

    def test_a_newer_cli_is_also_stale_against_the_checkout(self):
        from unittest import mock
        _tmp, cli = self.checkout()
        with mock.patch.object(verify, "cli_version", return_value=(1, 0, 0)), \
             mock.patch.object(verify, "checkout_commit", return_value=(None, None)):
            status = verify._kernel_status(cli)
        self.assertTrue(status["stale"])
        self.assertIn("0.99.0", status["why"])

    def test_a_checkout_build_outranks_an_installed_copy_at_the_same_version(self):
        from unittest import mock
        # the app updates itself: same version, not the checkout's build (B-022)
        tmp, built = self.checkout()
        with tempfile.TemporaryDirectory() as other:
            installed = os.path.join(other, "solidcraft-cli.exe")
            open(installed, "w").close()
            with mock.patch.object(verify, "checkout_dir", return_value=tmp), \
                 mock.patch.object(verify, "cli_version", return_value=(0, 99, 0)):
                self.assertGreater(verify._cli_rank(built), verify._cli_rank(installed))

    def test_matching_checkout_version_outranks_a_newer_mismatched_build(self):
        from unittest import mock
        tmp, built = self.checkout()
        with tempfile.TemporaryDirectory() as other:
            installed = os.path.join(other, "solidcraft-cli.exe")
            open(installed, "w").close()
            versions = {built: (0, 66, 0), installed: (0, 63, 0)}
            with mock.patch.object(verify, "cli_version", side_effect=versions.get), \
                 mock.patch.object(verify, "checkout_dir", return_value=tmp), \
                 mock.patch.object(verify, "checkout_version", return_value=(0, 63, 0)):
                self.assertGreater(verify._cli_rank(installed), verify._cli_rank(built))

    def test_a_build_from_another_checkout_is_stale_even_at_the_same_version(self):
        from unittest import mock
        _tmp, cli = self.checkout()
        with tempfile.TemporaryDirectory() as other:
            with mock.patch.object(verify, "checkout_dir", return_value=other), \
                 mock.patch.object(verify, "checkout_version", return_value=(0, 99, 0)), \
                 mock.patch.object(verify, "cli_version", return_value=(0, 99, 0)), \
                 mock.patch.object(verify, "checkout_commit", return_value=(None, None)):
                status = verify._kernel_status(cli)
            self.assertTrue(status["stale"])
            self.assertIn("different checkout", status["why"])

    def test_an_installed_copy_is_stale_even_at_the_checkout_version(self):
        from unittest import mock
        tmp, _built = self.checkout()
        with tempfile.TemporaryDirectory() as other:
            installed = os.path.join(other, "solidcraft-cli.exe")
            open(installed, "w").close()
            with mock.patch.object(verify, "checkout_dir", return_value=tmp):
                status = verify.kernel_status(installed)
                self.assertTrue(status["stale"])
                self.assertIn("installed copy", status["why"])

    def test_official_release_must_match_binary_tag_and_clean_checkout(self):
        import hashlib
        import json
        from types import SimpleNamespace
        from unittest import mock

        commit = "a" * 40
        with tempfile.TemporaryDirectory() as tmp:
            cli = os.path.join(tmp, "solidcraft-cli.exe")
            with open(cli, "wb") as fh:
                fh.write(b"release binary")
            manifest = os.path.join(tmp, "solidcraft-cli.release.json")
            with open(manifest, "w", encoding="utf-8") as fh:
                json.dump({"version": "0.99.0", "tag": "v0.99.0", "commit": commit,
                           "release_url": "https://github.com/tangency-labs/solidcraft/releases/tag/v0.99.0",
                           "cli_sha256": hashlib.sha256(b"release binary").hexdigest()}, fh)
            tag = SimpleNamespace(returncode=0, stdout=(commit + "\n").encode())
            clean = SimpleNamespace(returncode=0, stdout=b"")
            dirty = SimpleNamespace(returncode=0, stdout=b" M src/lib.rs\n")
            with mock.patch.object(verify, "checkout_dir", return_value=tmp), \
                 mock.patch.object(verify, "checkout_version", return_value=(0, 99, 0)), \
                 mock.patch.object(verify, "checkout_commit", return_value=(commit, None)), \
                 mock.patch.object(verify, "cli_version", return_value=(0, 99, 0)):
                with mock.patch.object(verify.subprocess, "run", side_effect=[tag, clean]):
                    status = verify._kernel_status(cli)
                self.assertFalse(status["stale"])
                self.assertEqual(status["release"], "v0.99.0")
                self.assertIn("verified release", verify.kernel_line(status))
                with mock.patch.object(verify.subprocess, "run", side_effect=[tag, dirty]):
                    self.assertTrue(verify._kernel_status(cli)["stale"])
                wrong_tag = SimpleNamespace(returncode=0, stdout=("b" * 40).encode())
                with mock.patch.object(verify.subprocess, "run", return_value=wrong_tag):
                    self.assertTrue(verify._kernel_status(cli)["stale"])
                with open(cli, "ab") as fh:
                    fh.write(b" modified")
                self.assertTrue(verify._kernel_status(cli)["stale"])

    def test_no_checkout_leaves_a_reason_but_no_warning(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            cli = os.path.join(tmp, "solidcraft-cli.exe")
            open(cli, "w").close()
            with mock.patch.object(verify, "checkout_dir", return_value=None):
                status = verify.kernel_status(cli)
                self.assertFalse(status["stale"])
                self.assertIn("no SolidCraft checkout", status["why"])


if __name__ == "__main__":
    unittest.main()
