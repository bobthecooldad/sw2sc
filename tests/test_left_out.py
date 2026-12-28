"""Fillets SolidCraft refuses, on generated parts (Rust: tests/left_out.rs): one exactly as wide as
a round beside its edge is made a hair smaller, one it can't build is left suppressed where the rest
agrees with the part."""
import math
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from sw2sc import features, left_out, verify
from sw2sc.features import Feature, Sketch

CLI = verify.find_cli()
FRONT = features.FRONT if hasattr(features, "FRONT") else None


def line(a, b):
    return {"start": a, "end": b, "mid": [(x + y) / 2 for x, y in zip(a, b)], "length": math.dist(a, b)}


class Explained(unittest.TestCase):
    def test_boxes_round_edges(self):
        def near(a, b):
            self.assertTrue(all(abs(x - y) < 1e-6 for x, y in zip(a, b)), a)
        near(left_out.edge_box(line([0, 5, 2], [10, 0, 2])), [0, 0, 2, 10, 5, 2])
        near(left_out.edge_box({"start": [5, 0, 3], "mid": [0, 5, 3], "end": [-5, 0, 3], "length": 5 * math.pi}), [-5, -5, 3, 5, 5, 3])
        near(left_out.edge_box({"start": [5, 0, 3], "mid": [-5, 0, 3], "end": [5, 0, 3], "length": 10 * math.pi}), [-5, -5, -2, 5, 5, 8])

    def test_only_the_round_itself_explains_a_difference(self):
        edge = [line([0, 0, 10], [40, 0, 10])]
        one = (34.3, [0, 0, 8, 40, 2, 10])
        on = [left_out.whole(edge, 2.0)]
        self.assertTrue(left_out.explains([one], on, 12000.0))
        self.assertFalse(left_out.explains([one, (60.0, [18, 18, 0, 22, 22, 10])], on, 12000.0))
        self.assertFalse(left_out.explains([one, (0.2, [19, 19, 9, 20, 20, 10])], on, 12000.0))
        self.assertFalse(left_out.explains([(120.0, one[1])], on, 12000.0))
        c = [[0, 0, 10], [40, 0, 10], [40, 30, 10], [0, 30, 10]]
        rim = [left_out.whole([line(c[k], c[(k + 1) % 4]) for k in range(4)], 2.0)]
        self.assertTrue(left_out.explains([(110.0, [0, 0, 8, 40, 30, 10])], rim, 12000.0))
        self.assertFalse(left_out.explains([(110.0, [0, 0, 8, 40, 30, 10]), (4.0, [10, 10, 9, 14, 11, 10])], rim, 12000.0))
        less = [left_out.smaller(edge, 2.0, left_out.compare_less(2.0))]
        self.assertTrue(left_out.explains([(0.34, one[1])], less, 12000.0))
        self.assertFalse(left_out.explains([(3.4, one[1])], less, 12000.0))
        self.assertFalse(left_out.explains([one], [], 12000.0))

    def test_the_most_a_round_can_change_a_volume_by(self):
        edges = [line([0, 0, 10], [40, 0, 10]), line([0, 30, 10], [40, 30, 10])]
        self.assertAlmostEqual(left_out.most([left_out.whole(edges, 2.0)]), 0.55 * 4 * 80)
        self.assertAlmostEqual(left_out.most([left_out.smaller(edges[:1], 2.0, 0.01)]), 0.55 * (4 - 1.99 ** 2) * 40)
        self.assertEqual(left_out.most([]), 0)

    def test_a_refusal_for_width_is_told_from_others(self):
        wide = "not supported yet: the fillet is larger than the faces beside its edges allow: the ball is as wide as a face it rolls on"
        large = "not supported yet: the fillet is larger than the faces beside its edges allow"
        self.assertTrue(left_out.as_wide_as_a_face([wide]))
        self.assertFalse(left_out.as_wide_as_a_face([large]))
        self.assertFalse(left_out.as_wide_as_a_face([wide, large]))
        self.assertFalse(left_out.as_wide_as_a_face([]))
        # that it can't build one is no word on another edge set that is no edge to round
        self.assertTrue(left_out.refusal("invalid input: not supported yet: the fillet meets a corner of this kind at (1, 2, 3)"))
        self.assertTrue(left_out.refusal("SMLib fillet: operation: the blend failed (status 1001)"))
        self.assertFalse(left_out.refusal("invalid input: the edge at (1, 2, 3) is smooth: its faces meet tangentially"))


def drawn(name, points, **curves):
    s = Sketch(name, 0)
    s.points.update({k + 1: (x / 1000, y / 1000) for k, (x, y) in enumerate(points)})
    for k, v in curves.items():
        setattr(s, k, v)
    s.add_plane((FRONT, (0.0, 0.0, 0.0)), "test")
    return Feature("sketch", name, 0, "moProfileFeature_c", sketch=s)


def made(kind, name, fid, **more):
    f = Feature(kind, name, fid, "")
    f.fid = fid
    for k, v in more.items():
        setattr(f, k, v)
    return f


def fillet(fid, on, side, radius):
    return made("fillet", "Fillet1", fid, radius_mm=radius, edges=[(("side", on, side), ("end", on, 0))])


def design(feats):
    return {"format": "solidcraft/28", "name": "reference", "units": "mm", "params": [], "next_id": 90, "features": feats}


def solid(i, kind, **more):
    return dict({"id": i, "name": f"{kind}{i}", "type": kind, "suppressed": False}, **more)


def half_rod():
    feats = [drawn("Sketch1", [(-5, 0), (5, 0), (0, 0)], lines=[(1, 2)], arcs=[(2, 1, 3)]),
             made("boss", "Boss-Extrude1", 2, profile="Sketch1", depth_mm=20.0), fillet(3, 2, 2, 5.0)]
    return feats, design([
        solid(1, "cylinder", base=[0, 0, 0], axis=[0, 0, 1], radius="5", height="15", operation="new_body", body_names=["Body1"]),
        solid(2, "sphere", center=[0, 0, 15], radius="5", operation="join"),
        solid(3, "box", corner=[-10, -10, -1], length="20", width="10", height="30", operation="cut")])


def plate(hole, pocket=None):
    feats = [drawn("Sketch1", [(0, 0), (40, 0), (40, 30), (0, 30)], lines=[(1, 2), (2, 3), (3, 4), (4, 1)]),
             made("boss", "Boss-Extrude1", 2, profile="Sketch1", depth_mm=10.0), fillet(5, 2, 1, 2.0),
             drawn("Sketch2", [(25, 15)], circles=[(1, 0.003)]),
             made("cut", "Cut-Extrude1", 4, profile="Sketch2", depth_mm=10.0, through_all=True)]
    ref = [solid(1, "box", corner=[0, 0, 0], length="40", width="30", height="10", operation="new_body", body_names=["Body1"]),
           solid(2, "fillet", edges=[[20, 0, 10]], radius="2"),
           solid(3, "cylinder", base=[*hole, -1], axis=[0, 0, 1], radius="3", height="20", operation="cut")]
    if pocket:
        ref.append(solid(4, "box", corner=pocket, length="4", width="2", height="3", operation="cut"))
    return feats, design(ref)


def refusing(real):
    """SolidCraft, but for the fillets of the rebuild, which it is made to refuse."""
    import json

    def evaluate(cli, path):
        r = real(cli, path)
        with open(path, encoding="utf-8") as fh:
            d = json.load(fh)
        if r and any(f["type"] == "fillet" and not f["suppressed"] and f["name"] == "Fillet1" for f in d["features"]):
            r = dict(r, errors=["not supported yet: the fillet is larger than the faces beside its edges allow"])
        return r
    return evaluate


@unittest.skipUnless(CLI and FRONT, "needs solidcraft-cli")
class Rebuilt(unittest.TestCase):
    def test_a_fillet_as_wide_as_the_round_beside_it_is_made_a_hair_smaller(self):
        feats, ref = half_rod()
        with mock.patch.object(verify, "TIME_BUDGET", 60):
            built = verify.rebuild(feats, ref, "t", CLI)
        self.assertTrue(built)
        g = next(f for f in built["features"] if f["type"] == "fillet")
        # (released versions refuse the full width; later ones build it)
        self.assertIn(g["radius"], ["Fillet1_D1 - 0.0001", "Fillet1_D1"])
        self.assertEqual(g["suppressed"], False)
        self.assertEqual(verify.left_out(), [])
        # its dimension shows the original radius and still drives the fillet
        tools = Path(__file__).parents[1] / "plugin" / "tools"
        with mock.patch.object(sys, "path", [str(tools), *sys.path]):
            import check_dimensions
        with tempfile.TemporaryDirectory() as folder:
            result = check_dimensions.check(CLI, Path(folder), [{"kind": "fillet", "name": "Fillet1", "radius_mm": 5.0}], built)
        self.assertEqual(result["dimensions"].get("Fillet1_D1"), "responds", result)

    def test_a_fillet_solidcraft_refuses_is_left_suppressed_and_named(self):
        feats, ref = plate((25, 15))
        with mock.patch.object(verify, "TIME_BUDGET", 60), mock.patch.object(verify, "evaluate", refusing(verify.evaluate)):
            built = verify.rebuild(feats, ref, "t", CLI)
        self.assertTrue(built)
        g = next(f for f in built["features"] if f["type"] == "fillet")
        self.assertEqual((g["radius"], g["suppressed"], len(g["edges"])), ("Fillet1_D1", True, 1))
        self.assertEqual([n for n, _why in verify.left_out()], ["Fillet1"])
        self.assertTrue(any(f.get("operation") == "cut" for f in built["features"]))

    def test_a_left_out_fillet_hides_no_other_difference(self):
        for hole, pocket in (((25.2, 15), None), ((25, 15), [5, 1, 5])):
            feats, ref = plate(hole, pocket)
            with mock.patch.object(verify, "TIME_BUDGET", 30), mock.patch.object(verify, "evaluate", refusing(verify.evaluate)):
                self.assertIsNone(verify.rebuild(feats, ref, "t", CLI))
            self.assertEqual(verify.left_out(), [])

    def test_solids_too_far_apart_are_not_cut_from_each_other(self):
        feats, ref = plate((25, 15), [5, 15, 8])   # a pocket of 360 mm3; the fillet makes 88 at most
        ref["features"][-1].update(length="15", width="12")
        with mock.patch.object(verify, "TIME_BUDGET", 30), mock.patch.object(verify, "evaluate", refusing(verify.evaluate)), \
                mock.patch.object(verify, "_difference_pieces") as cut:
            self.assertIsNone(verify.rebuild(feats, ref, "t", CLI))
        cut.assert_not_called()


if __name__ == "__main__":
    unittest.main()
