import copy
import json
import math
import os
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from sw2sc import features, verify


def helix_record(height=0.0024, pitch=0.0012, turns=2.0):
    def text(value):
        raw = value.encode("utf-16le")
        return b"\xff\xfe\xff" + bytes([len(raw) // 2]) + raw

    def parameter(name, value):
        return text(name) + bytes(8) + b"\xff" * 4 + bytes(4) + bytes(2) + struct.pack("<d", value)

    return (b"moHelix_c" + b"\x01\x80" + text("Spiral") + parameter("D3", height)
            + parameter("D4", pitch) + parameter("D5", turns))


KEYWORDS = '<Feature id="1" Name="Spiral" Type="Helix/Spiral"></Feature>'


def coil_tree(frame, origin, radius, side, pitch, turns):
    def sketch(name, axes, point):
        s = features.Sketch(name, 0)
        s.add_plane((axes, point), "synthetic")
        return s

    base = sketch("BaseProfile", frame, origin)
    base.points = {1: (0., 0.)}
    base.circles = [(1, radius / 1000)]
    path = sketch("Path", frame, origin)
    path.points = {1: (0., 0.)}
    path.circles = [(1, radius / 1000)]
    x, _y, normal = frame
    cross = (x[1] * normal[2] - x[2] * normal[1],
             x[2] * normal[0] - x[0] * normal[2],
             x[0] * normal[1] - x[1] * normal[0])
    section_frame = (x, normal, cross)
    section = sketch("Section", section_frame, origin)
    depth = side * math.sqrt(3) / 2
    section.points = {1: ((radius - depth) / 1000, 0.),
                      2: (radius / 1000, -side / 2000),
                      3: (radius / 1000, side / 2000)}
    section.lines = [(1, 2), (2, 3), (3, 1)]
    return [features.Feature("sketch", "BaseProfile", 0, features.SKETCH, sketch=base),
            features.Feature("boss", "Base", 1, features.BOSS, profile="BaseProfile", depth_mm=5),
            features.Feature("sketch", "Path", 2, features.SKETCH, sketch=path),
            features.Feature("sketch", "Section", 3, features.SKETCH, sketch=section),
            features.Feature("sweepcut", "Cut", 4, "moSweepCut_c", profile="Section",
                             path="Path", helix=(pitch, turns))]


class HelicalSweepTests(unittest.TestCase):
    def test_open_reference_does_not_start_helical_search(self):
        fs = coil_tree(((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), 3., .8, 1.2, 2.)
        fs[-1].helix = (1.2, 2.0)
        with patch.object(verify, "fully_decoded", return_value=True), \
             patch.object(verify, "evaluate", return_value={"volume": 0.0, "area": 100.0}), \
             patch.object(verify, "_search") as search:
            self.assertIsNone(verify.rebuild(fs, {}, "Test", "cli"))
            search.assert_not_called()
        unrelated = [features.Feature("sketch", "Section", 0, "", helix=(1.2, 2.0))]
        with patch.object(verify, "fully_decoded", return_value=True), \
             patch.object(verify, "evaluate", return_value={"volume": 0.0, "area": 100.0}), \
             patch.object(verify, "_search", return_value={"verified": True}) as search:
            self.assertEqual(verify.rebuild(unrelated, {}, "Test", "cli"), {"verified": True})
            search.assert_called_once()
        with patch.object(verify, "fully_decoded", return_value=True), \
             patch.object(verify, "evaluate", return_value={"volume": 100.0, "area": 100.0}), \
             patch.object(verify, "_search", return_value={"verified": True}) as search:
            self.assertEqual(verify.rebuild(fs, {}, "Test", "cli"), {"verified": True})
            search.assert_called_once()

    def test_only_consistent_named_parameters_are_accepted(self):
        b = helix_record()
        self.assertEqual(features._helix_dimensions(b, 0, len(b), KEYWORDS), (True, (1.2, 2.0)))
        self.assertEqual(features._helix_dimensions(b, 0, len(b), ""), (False, None))
        # The value may exist in the stream after the current feature ends.
        for end in (len(b) - 1, b.index(b"\xff\xfe\xff\x02D\x005\x00") + 8):
            self.assertEqual(features._helix_dimensions(b, 0, end, KEYWORDS), (True, None))
        d5 = b.index(b"\xff\xfe\xff\x02D\x005\x00")
        truncated_text = b[:d5 + 8 + 8 + 8] + b"\xff\xfe\xff"
        self.assertEqual(features._helix_dimensions(truncated_text, 0, len(truncated_text), KEYWORDS),
                         (True, None))
        for bad in (helix_record(height=.003), helix_record(pitch=0),
                    helix_record(turns=float("nan")), b + b"\xff\xfe\xff\x02D\x004\x00"):
            self.assertEqual(features._helix_dimensions(bad, 0, len(bad), KEYWORDS), (True, None))

    def test_path_must_be_one_nonconstruction_circle(self):
        s = features.Sketch("Path", 0)
        s.points = {1: (0., 0.)}
        s.circles = [(1, .01)]
        self.assertTrue(features._helix_circle(s))
        s.construction_circles.add(0)
        self.assertFalse(features._helix_circle(s))
        s.construction_circles.clear()
        s.lines = [(1, 2)]
        self.assertFalse(features._helix_circle(s))

    def test_uses_selected_path_frame(self):
        fs = coil_tree(((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), 3., .8, 1.2, 2.)
        path = fs[2].sketch
        path.add_plane((((1., 0., 0.), (0., 0., 1.), (0., -1., 0.)), (.01, .02, .03)), "second")
        path.points[1] = (.001, .002)
        d = features.design("Test", fs, {}, {"Path": 1}, False, {"helix:Cut": (1, False)})
        coil = d["features"][-1]
        self.assertEqual(coil["base"], [11., 20., 32.])
        self.assertEqual(coil["axis"], [0., -1., 0.])

    @unittest.skipUnless(os.environ.get("SOLIDCRAFT_CLI"), "requires the SolidCraft CLI")
    def test_sketch_coil_matches_independent_primitive_shape(self):
        frames = [(((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), 3., .8, 1.2, 2.),
                  (((1., 0., 0.), (0., 0., -1.), (0., 1., 0.)), (.004, -.003, .002), 4., .6, .9, 2.5)]
        for frame, origin, radius, side, pitch, turns in frames:
            with self.subTest(frame=frame), tempfile.TemporaryDirectory() as tmp:
                fs = coil_tree(frame, origin, radius, side, pitch, turns)
                actual = features.design("Test", fs, {}, {}, False, {"helix:Cut": (1, False)})
                expected = copy.deepcopy(actual)
                coil = next(f for f in expected["features"] if f["type"] == "coil")
                coil.pop("sketch")
                coil.pop("profiles")
                coil.update({"section": "triangle", "section_size": str(side),
                             "diameter": str(2 * radius - side * math.sqrt(3) / 2)})
                a, b = Path(tmp) / "actual.json", Path(tmp) / "expected.json"
                a.write_text(json.dumps(actual), encoding="utf8")
                b.write_text(json.dumps(expected), encoding="utf8")
                cli = os.environ["SOLIDCRAFT_CLI"]
                av, bv = verify.evaluate(cli, str(a)), verify.evaluate(cli, str(b))
                self.assertFalse(av["errors"])
                self.assertFalse(bv["errors"])
                self.assertLess(av["volume"], math.pi * radius ** 2 * 5)
                self.assertTrue(verify.same_shape(cli, str(a), str(b)))
