import math
import unittest
from types import SimpleNamespace

from sw2sc import design
from sw2sc.features import Sketch
from sw2sc.round_profiles import apply_cut, apply_revolve, cut_plan, revolve_plan


def fillet(name, edges, radius=1):
    return SimpleNamespace(kind="fillet", name=name, edges=edges, radius_mm=radius,
                           full_round=False, variable_radii_mm=[])


def axial(center_y=3):
    sk = Sketch("Profile", 0)
    end_y = center_y - math.sqrt(3)
    sk.points = {i: (x/1000, y/1000) for i, (x, y) in {
        1: (-2, 0), 2: (-1, 0), 3: (-1, end_y),
        4: (0, center_y), 5: (0, center_y+2)}.items()}
    sk.lines = [(1, 2), (2, 3)]
    sk.arcs = [(3, 5, 4)]
    sk.numbered = {1: "l1", 2: "l2", 3: "a1"}
    sk.dims = [("D5", "sgSkOffsetDim", .001, [])]
    op = SimpleNamespace(fid=10)
    a = fillet("First", [(("side", 10, 1), ("side", 10, 2))])
    b = fillet("Second", [(("side", 10, 2), ("side", 10, 3))])
    return sk, op, a, b


def sketch_json():
    return {"points": [{"id": f"p{i}", "pos": list(p), "fixed": False} for i, p in enumerate(
                [(0, 0), (-2, 0), (-1, 0), (-1, 3-math.sqrt(3)), (0, 3), (0, 5)]) if i],
            "curves": [{"id": "l1", "type": "line", "a": 0, "b": 1, "construction": False},
                       {"id": "l2", "type": "line", "a": 1, "b": 2, "construction": False},
                       {"id": "a1", "type": "arc", "a": 2, "b": 4, "c": 3, "construction": False}],
            "constraints": [], "counters": {"a": 1, "l": 2, "k": 0}}


class RoundProfiles(unittest.TestCase):
    def test_overlapping_axial_rounds_are_tangent_and_parameterized(self):
        sk, op, a, b = axial()
        axis = {"type": "sketch_axis", "axis": "y"}
        p = revolve_plan(op, sk, a, b, axis)
        self.assertIsNotNone(p)
        self.assertAlmostEqual(math.dist(p["p"], p["c2"]), 1)
        self.assertAlmostEqual(math.dist(p["t"], p["c2"]), 1)
        self.assertAlmostEqual(math.dist(p["t"], (0, 3)), 2)
        data = sketch_json()
        loops = apply_revolve(data, [["l1", "l2", "a1"]], p, design.param_name, sk)
        self.assertEqual(loops, [["a2", "a3", "a1"]])
        self.assertTrue(all(c["construction"] for c in data["curves"][:2]))
        self.assertEqual({c["param"] for c in data["constraints"] if c["type"] == "radius"},
                         {"First_D1", "Second_D1"})
        self.assertIn("Profile_D5", [p["name"] for p in sk.params])

    def test_nonoverlapping_or_unrelated_axial_rounds_are_rejected(self):
        axis = {"type": "sketch_axis", "axis": "y"}
        sk, op, a, b = axial(5)
        self.assertIsNone(revolve_plan(op, sk, a, b, axis))
        sk, op, a, b = axial()
        self.assertIsNone(revolve_plan(op, sk, a, b, {"type": "sketch_axis", "axis": "x"}))
        b.edges = [(("side", 11, 2), ("side", 11, 3))]
        self.assertIsNone(revolve_plan(op, sk, a, b, axis))
        b.edges = [(("side", 10, 2), ("side", 10, 3))]
        a.radius_mm = .5
        self.assertIsNone(revolve_plan(op, sk, a, b, axis))

    def test_cut_corner_preserves_source_lines_and_radius(self):
        sk = Sketch("Rectangle", 0)
        sk.points = {1: (0, 0), 2: (.002, 0), 3: (0, .003)}
        sk.lines = [(1, 2), (1, 3)]
        sk.numbered = {1: "l1", 2: "l2"}
        op = SimpleNamespace(kind="cut", fid=20, regions=None, selected_loops=None)
        f = fillet("Round", [(("side", 20, 1), ("side", 20, 2))], .5)
        p = cut_plan(op, sk, f)
        self.assertIsNotNone(p)
        data = {"points": [{"id": str(i), "pos": list(x), "fixed": False} for i, x in enumerate([(0, 0), (2, 0), (0, 3)])],
                "curves": [{"id": "l1", "type": "line", "a": 0, "b": 1},
                           {"id": "l2", "type": "line", "a": 0, "b": 2}],
                "constraints": [{"id": "k1", "type": "horizontal", "l": 0}],
                "counters": {"a": 0, "k": 1, "l": 2}}
        loops = apply_cut(data, [["l1", "l2"]], p, design.param_name)
        self.assertEqual(loops, [["l1", "l2", "a1"]])
        self.assertEqual(data["constraints"][0]["l"], 2)
        self.assertTrue(all(c["construction"] for c in data["curves"][2:4]))
        self.assertEqual(next(c for c in data["constraints"] if c["type"] == "radius")["param"], "Round_D1")
        sk.points[3] = (.001, .003)
        self.assertIsNone(cut_plan(op, sk, f))
        sk.points[3] = (0, .0004)
        self.assertIsNone(cut_plan(op, sk, f))


if __name__ == "__main__":
    unittest.main()
