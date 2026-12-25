"""Sketches drawn on a face follow it (Rust: tests/on_face.rs)."""
import copy
import json
import os
import tempfile
import unittest
from types import SimpleNamespace as Some

from sw2sc import on_face, verify

X, Y, Z = [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]


def drawn(how, z=5.0):
    return Some(planes=[((X, Y, Z), (0.0, 0.0, z / 1000), how)])


def square(fid, name, z, lo, hi):
    return {"id": fid, "name": name, "type": "sketch", "suppressed": False,
            "plane": {"type": "custom", "plane": {"origin": [0.0, 0.0, z], "x_dir": X, "y_dir": Y}},
            "sketch": {"points": [{"id": f"p{i}", "pos": p, "fixed": True}
                                  for i, p in enumerate([[lo, lo], [hi, lo], [hi, hi], [lo, hi]])],
                       "curves": [{"id": f"l{i}", "type": "line", "a": i, "b": (i + 1) % 4, "construction": False} for i in range(4)],
                       "constraints": []}}


def extrude(fid, sketch, name, operation, direction, depth):
    return {"id": fid, "name": name, "type": "extrude", "suppressed": False, "sketch": sketch, "operation": operation,
            "profiles": {"type": "all"}, "extent": {"convention": "total_distance", "direction": direction, "distance": depth}}


def plate():
    """A plate T thick with a pocket 1 mm deep from its top."""
    return {"format": "solidcraft/69", "name": "Plate", "units": "mm", "next_id": 5,
            "params": [{"name": "T", "expr": "5", "unit": "mm"}],
            "features": [square(1, "Plate sketch", 0.0, 0.0, 20.0), extrude(2, 1, "Plate", "new_body", "positive", "T"),
                         square(3, "Pocket sketch", 5.0, 5.0, 10.0), extrude(4, 3, "Pocket", "cut", "negative", "1")]}


def face(name, z, n):
    return {"name": name, "point": [1.0, 1.0, z], "plane_normal": n}


class OnFace(unittest.TestCase):
    def test_only_a_sketch_the_file_puts_on_a_face_counts(self):
        at = [3.0, 4.0, 5.0]
        self.assertTrue(on_face.drawn_on_a_face(drawn("face it is on (after its points)"), at, Z))
        self.assertTrue(on_face.drawn_on_a_face(drawn("plane reference before it: face the sketch is on"), at, Z))
        self.assertFalse(on_face.drawn_on_a_face(drawn("plane feature 12"), at, Z))
        self.assertFalse(on_face.drawn_on_a_face(drawn("face it is on", 5.01), at, Z))
        self.assertFalse(on_face.drawn_on_a_face(drawn("face it is on"), at, X))

    def test_a_face_is_taken_only_where_it_is_the_only_one(self):
        plane = {"origin": [0.0, 0.0, 5.0], "x_dir": X, "y_dir": Y}
        top, side, below = face("F2:top", 5.0, Z), face("F2:side:l1", 5.0, X), face("F2:start", 0.0, Z)
        self.assertEqual(on_face.only_face([below, side, top], plane)["name"], "F2:top")
        self.assertIsNone(on_face.only_face([top, face("F4:top", 5.0, Z)], plane))
        self.assertIsNone(on_face.only_face([below, side], plane))
        self.assertIsNone(on_face.only_face([face("", 5.0, Z)], plane))

    @unittest.skipUnless(verify.find_cli(), "needs solidcraft-cli")
    def test_a_pocket_stays_under_the_top_of_a_thicker_plate(self):
        cli, tree = verify.find_cli(), plate()
        feats = [Some(name="Pocket sketch", sketch=drawn("face it is on"))]
        on = on_face.attach(tree, tree, feats, cli)
        self.assertEqual(on["features"][2]["plane"]["type"], "face")
        self.assertIsNone(on_face.attach(tree, tree, [Some(name="Pocket sketch", sketch=drawn("plane feature 12"))], cli))
        thicker = copy.deepcopy(on)
        thicker["params"][0]["expr"] = "8"
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "a.solidcraft")
            for design, height in ((on, 5), (thicker, 8)):
                with open(path, "w", encoding="utf-8") as fh:
                    json.dump(design, fh)
                self.assertAlmostEqual(verify.evaluate(cli, path)["volume"], 400 * height - 25, 6)


if __name__ == "__main__":
    unittest.main()
