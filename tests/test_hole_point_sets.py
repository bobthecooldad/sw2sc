import struct
import types
import unittest

from sw2sc import design, features
from sw2sc.features import Feature, Sketch
from sw2sc.planes import _plane_inside
from sw2sc.sketchread import _read_sketch_once
from sw2sc.verify import _hole_point_sets


class HolePointSets(unittest.TestCase):
    def test_recorded_points_can_exclude_an_unflagged_origin(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (-1., -1.), 2: (-1., 1.), 3: (1., 1.), 4: (1., -1.), 5: (0., 0.)})
        sk.point_flags.update({1: 4, 2: 3, 3: 2, 4: 3})
        sets = _hole_point_sets(sk)
        self.assertIn(frozenset({1, 2, 3, 4, 5}), sets)
        self.assertIn(frozenset({1, 2, 3, 4}), sets)
        self.assertEqual(sets[0], frozenset({1, 2, 3, 4}))
        self.assertIn(frozenset({3}), sets)

    def test_a_single_origin_remains_a_candidate(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (0., 0.)})
        sk.point_flags.update({1: 3})
        self.assertEqual(_hole_point_sets(sk), [frozenset({1})])

    def test_duplicate_positions_and_empty_sets_are_removed(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (0., 0.), 2: (0., 0.), 3: (1., 0.)})
        sk.point_flags.update({1: 2, 2: 2, 3: 2})
        self.assertEqual(_hole_point_sets(sk), [frozenset({1, 3})])

    def test_points_the_record_marks_as_placed_come_first(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (0., 0.), 2: (1., 0.), 3: (1., 0.), 4: (2., 0.)})
        sk.point_flags.update({1: 0, 2: 0, 3: 0, 4: 2})
        sk.placed_points = [1, 3]
        sets = _hole_point_sets(sk)
        self.assertEqual(sets[0], frozenset({1, 3}))
        self.assertIn(frozenset({4}), sets)


def point_record(pid, x, y, kind, state):
    head = bytearray(b"\xff\xff\x1f\x00\x01" + b"\xff" * 8 + bytes(41))
    head[37] = state
    return struct.pack("<I", pid) + bytes(head) + b"\xf0\x3f" + bytes(8) + b"\x1e\x00" + \
        struct.pack("<2d2H", x, y, kind, 0) + bytes(48)


class PlacedPoints(unittest.TestCase):
    def test_only_free_points_of_the_sketch_itself_are_placed(self):
        b = b"".join(point_record(*r) for r in ((1, .01, .02, 1, 4), (2, .03, .02, 1, 5), (3, .05, .02, 8, 4), (4, .07, .02, 1, 4)))
        sk = Sketch("placement", 0)
        _read_sketch_once(b, {}, sk, 0, len(b))
        self.assertEqual(sorted(sk.points), [1, 2, 3, 4])
        self.assertEqual(sk.placed_points, [1, 4])


class PlacementPlane(unittest.TestCase):
    def test_the_sketchs_own_reference_is_the_last(self):
        def reference(fid):
            return b"\x01\x80\x02\x80\x02\x00" + bytes(41) + struct.pack("<I", fid) + bytes(300)
        b = reference(73) + reference(74)
        axes = ((1., 0., 0.), (0., 1., 0.), (0., 0., 1.))
        ids = {73: (axes, (0., 0., 0.)), 74: (axes, (0., 0., .1))}
        recs = [types.SimpleNamespace(offset=k, cls="moCompRefPlane_c", new_class=False) for k in (0, len(b) // 2)]
        self.assertEqual(_plane_inside(b, recs, 0, len(b), ids, {})[0], ids[73])
        self.assertEqual(_plane_inside(b, recs, 0, len(b), ids, {}, last=True)[0], ids[74])


class HoleWriting(unittest.TestCase):
    def hole(self, sizes, points, placed, through=False):
        sk = Sketch("placement", 0)
        sk.points.update(points)
        sk.placed_points = placed
        sk.add_plane((features.FRONT, (0., 0., 0.)), "synthetic")
        feats = [Feature("sketch", "placement", 0, "sketch", sketch=sk),
                 Feature("hole", "drill", 1, "hole", profile="placement", hole=sizes)]
        d = design.design("part", feats, {}, fillets={"hole:drill": (through, False), "holepts:drill": frozenset(placed)})
        return next(g for g in d["features"] if g["type"] == "hole")

    def test_blind_counterbores_and_countersinks_keep_their_drill_point(self):
        bore = {"diameter": 5., "depth": 20., "cb_diameter": 9., "cb_depth": 4., "tip_angle": 118.}
        sink = {"diameter": 5., "depth": 20., "cs_diameter": 9., "cs_angle": 90., "tip_angle": 118.}
        for sizes, kind in ((bore, "counterbore"), (sink, "countersink"), ({"diameter": 5., "depth": 20., "tip_angle": 118.}, "drilled")):
            g = self.hole(sizes, {2: (.01, 0.)}, [2])
            self.assertEqual((g["hole"]["type"], g["hole"]["tip_angle"]), (kind, "118.0 deg"))
        self.assertNotIn("tip_angle", self.hole(bore, {2: (.01, 0.)}, [2], through=True)["hole"])

    def test_a_hole_placed_at_the_origin_is_drilled_with_the_others(self):
        g = self.hole({"diameter": 5., "depth": 20.}, {1: (0., 0.), 2: (.01, 0.), 3: (.02, 0.)}, [1, 2])
        self.assertEqual(g["points"]["ids"], ["p2", "origin"])


if __name__ == '__main__':
    unittest.main()
