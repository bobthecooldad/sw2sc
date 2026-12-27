import json
import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from sw2sc import features, verify


XY = ((1., 0., 0.), (0., 1., 0.), (0., 0., 1.))


def tree():
    def sketch(name, origins, radius):
        sk = features.Sketch(name, 0)
        for origin in origins:
            sk.add_plane((XY, origin), "record")
        sk.points = {1: (0., 0.)}
        sk.circles = [(1, radius)]
        return features.Feature("sketch", name, 0, features.SKETCH, sketch=sk)

    return [sketch("BaseProfile", [(0., 0., 0.)], .005),
            features.Feature("boss", "Base", 1, features.BOSS, profile="BaseProfile", depth_mm=10),
            sketch("CutProfile", [(0., 0., .02), (0., 0., .01)], .002),
            features.Feature("cut", "Cut", 3, features.BOSS, profile="CutProfile", depth_mm=3)]


class ProfilePlaneRetryTests(unittest.TestCase):
    def test_only_unused_profiles_can_change(self):
        fs = tree()
        self.assertEqual(verify._profile_plane_alternatives(fs, fs[3], {}), [1])
        fs[1].profile = "CutProfile"
        self.assertEqual(verify._profile_plane_alternatives(fs, fs[3], {}), [])
        fs[1].profile = "BaseProfile"
        fs[1].path = "CutProfile"
        self.assertEqual(verify._profile_plane_alternatives(fs, fs[3], {}), [])

    @unittest.skipUnless(os.environ.get("SOLIDCRAFT_CLI"), "requires the SolidCraft CLI")
    def test_retry_changes_a_cut_on_an_unused_parallel_frame(self):
        fs = tree()
        cli = os.environ["SOLIDCRAFT_CLI"]
        with tempfile.TemporaryDirectory() as tmp:
            ref = Path(tmp) / "reference.json"
            ref.write_text(json.dumps(features.design("Test", fs, {"Cut": ("negative", None)},
                                                      {"CutProfile": 1}, False)), encoding="utf8")
            target = verify.evaluate(cli, str(ref))
            self.assertGreater(target["volume"], 0)
            deadline = verify._deadline[0]
            verify._deadline[0] = time.time() + 60
            try:
                with patch.object(verify, "_profile_plane_alternatives", return_value=[]):
                    self.assertIsNone(next(verify._sequential("Test", fs, {}, {}, False, cli, tmp, target), None))
                verify._DEAD_ENDS.clear()   # (as `rebuild` does: this search may go another way)
                found = next(verify._sequential("Test", fs, {}, {}, False, cli, tmp, target), None)
                self.assertIsNotNone(found)
                candidate = Path(tmp) / "candidate.json"
                candidate.write_text(json.dumps(found), encoding="utf8")
                self.assertTrue(verify.same_shape(cli, str(ref), str(candidate)))
            finally:
                verify._deadline[0] = deadline
