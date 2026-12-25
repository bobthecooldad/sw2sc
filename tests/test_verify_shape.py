import json
import os
import tempfile
import unittest
from unittest import mock

from sw2sc import features, verify


def box(move=0.0):
    from tests.test_features import sketch
    sk = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (0, 10)},
                lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
    sk.name = "Sketch1"
    feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
             features.Feature("boss", "Boss-Extrude1", 1, features.BOSS, profile="Sketch1", depth_mm=10.0)]
    if move:
        feats.append(features.Feature("move", "Move", 2, "moMoveCopyBody_c", translate=(move, 0.0, 0.0)))
    return features.design("Box", feats, {})


def write(path, design):
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(design, fh)


class ShapeDifferenceTests(unittest.TestCase):
    def test_identical_solids_pass_and_a_shifted_solid_fails(self):
        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")
        with tempfile.TemporaryDirectory() as tmp:
            reference = os.path.join(tmp, "reference.solidcraft")
            same = os.path.join(tmp, "same.solidcraft")
            shifted = os.path.join(tmp, "shifted.solidcraft")
            write(reference, box())
            write(same, box())
            write(shifted, box(20.0))
            self.assertTrue(verify.same_shape(cli, reference, same))
            self.assertFalse(verify.same_shape(cli, reference, shifted))

    def test_rebuild_cannot_accept_when_the_shape_check_fails(self):
        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")
        from tests.test_features import sketch
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (0, 10)},
                    lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
        sk.name = "Sketch1"
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
                 features.Feature("boss", "Boss-Extrude1", 1, features.BOSS, profile="Sketch1", depth_mm=10.0)]
        with mock.patch.object(verify, "same_shape", return_value=False):
            self.assertIsNone(verify.rebuild(feats, box(), "Box", cli))

    def test_the_delivered_form_is_compared_once_and_a_changed_one_again(self):
        ref = {"volume": 1.0, "area": 1.0}
        compared = []

        def same_shape(_cli, _reference, candidate):
            with open(candidate, encoding="utf-8") as fh:
                compared.append(json.load(fh))
            return not compared[-1].get("spoilt")
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(verify, "_judge", return_value=True), \
                mock.patch.object(verify, "evaluate", return_value=ref), \
                mock.patch.object(verify, "same", return_value=True), \
                mock.patch.object(verify, "same_volume", return_value=True), \
                mock.patch.object(verify, "same_shape", side_effect=same_shape), \
                mock.patch.dict(verify._PLACED, clear=True):
            path = os.path.join(tmp, "feat.solidcraft")
            write(path, {"id": 1})
            self.assertTrue(verify._whole_match("cli", {"id": 1}, path, ref, "ref"))
            self.assertFalse(verify.checked({"id": 1}))   # as the search made it: not the delivered form
            verify._PLACED["placing"] = lambda d: dict(d, spoilt=True)
            self.assertFalse(verify._whole_match("cli", {"id": 1}, path, ref, "ref"))
            self.assertFalse(verify.checked({"id": 1, "spoilt": True}))
            verify._PLACED["placing"] = lambda d: dict(d, id=7)
            self.assertTrue(verify._whole_match("cli", {"id": 1}, path, ref, "ref"))
            self.assertEqual(compared, [{"id": 1}, {"id": 1, "spoilt": True}, {"id": 7}])
            self.assertTrue(verify.checked({"id": 7}))
            self.assertFalse(verify.checked({"id": 7, "name": "offset"}))

    def test_unavailable_boolean_needs_face_evidence_and_cannot_override_a_mismatch(self):
        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")
        with tempfile.TemporaryDirectory() as tmp:
            reference = os.path.join(tmp, "reference.solidcraft")
            same = os.path.join(tmp, "same.solidcraft")
            shifted = os.path.join(tmp, "shifted.solidcraft")
            write(reference, box())
            write(same, box())
            write(shifted, box(20.0))
            with mock.patch.object(verify, "_difference_volume", return_value=None):
                self.assertTrue(verify.same_shape(cli, reference, same))
                self.assertFalse(verify.same_shape(cli, reference, shifted))
            with mock.patch.object(verify, "same_boundary", return_value=False), \
                    mock.patch.object(verify, "_difference_volume", side_effect=[2000.0, 0.0]):
                self.assertFalse(verify.same_shape(cli, reference, same))

    def test_shape_rejects_inconsistent_volumes_when_booleans_report_zero(self):
        reference = {"total": {"volume_mm3": 1000.0}, "bodies": []}
        candidate = {"total": {"volume_mm3": 999.0}, "bodies": []}
        with mock.patch.object(verify, "_raw_eval", side_effect=[reference, candidate]), \
             mock.patch.object(verify, "_difference_volume", return_value=0.0):
            self.assertFalse(verify.same_shape("cli", "reference", "candidate"))
        self.assertTrue(verify.same_volume({"volume": None}, {"volume": None}))
        self.assertFalse(verify.same_volume(None, {"volume": 1000.0}))
        self.assertFalse(verify.same_volume({"volume": 0.000001}, {"volume": None}))

    def test_face_comparison_rejects_displaced_faces(self):
        face = {"area": 100.0, "centroid": [5.0, 5.0, 0.0], "plane_normal": [0.0, 0.0, 1.0]}
        shifted = {**face, "centroid": [5.1, 5.0, 0.0]}
        self.assertTrue(verify._geometry_close(face, face, "", 10.0))
        self.assertFalse(verify._geometry_close(face, shifted, "", 10.0))

    def test_a_failed_difference_is_not_a_match(self):
        self.assertFalse(verify.shape_differences_within(None, None, 1.0))
        self.assertTrue(verify.shape_differences_within(0.005, 0.005, 1000.0))
        self.assertFalse(verify.shape_differences_within(0.5, 0.5, 1000.0))
        self.assertFalse(verify.shape_differences_within(2.0, 0.0, 1000.0))


if __name__ == "__main__":
    unittest.main()
