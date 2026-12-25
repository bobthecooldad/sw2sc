"""A build that already holds less material than the part is given up once only cuts are left."""
import math
import unittest
from unittest import mock

from sw2sc import features, verify


def feature(kind, name="X", **extra):
    f = features.Feature(kind, name, 0, features.BOSS)
    for k, v in extra.items():
        setattr(f, k, v)
    return f


class MaterialBoundTests(unittest.TestCase):
    def test_kinds_that_only_take_away(self):
        self.assertTrue(verify._only_takes_away([]))
        self.assertTrue(verify._only_takes_away([feature(k) for k in ("sketch", "cut", "hole", "revcut", "shell")]))
        for kind in ("boss", "fillet", "chamfer", "pattern", "mirror", "scale", "draft"):
            self.assertFalse(verify._only_takes_away([feature("cut"), feature(kind)]), kind)
        self.assertFalse(verify._only_takes_away([feature("cut", alt_kind="boss")]))

    def test_a_round_can_fill_corners_but_no_more_than_its_size_allows(self):
        f = feature("fillet", radius_mm=2.0, edges=[(1, 2), (2, 3)])
        self.assertAlmostEqual(verify._rounds_fill(f, 10.0), 2 * math.pi * 10 * 2)
        f.chamfer_deg = 60.0
        self.assertAlmostEqual(verify._rounds_fill(f, 10.0), 2 * math.pi * 10 * 6)
        # as is likely: on the part's longest edges
        self.assertAlmostEqual(verify._round_changes(f, [5.0, 3.0, 1.0]), 8 * 12 * .25)
        self.assertAlmostEqual(verify._round_changes(f, [5.0]), 10 * 12 * .25)
        self.assertIsNone(verify._round_changes(f, []))
        f.edges = []
        self.assertIsNone(verify._rounds_fill(f, 10.0))
        for kind, sources, wanted in (("cut", ["C"], True), ("boss", ["C"], False), ("fillet", ["C"], False), ("cut", [], False)):
            order = [feature(kind, "C"), feature("pattern", "P", sources=sources)]
            self.assertEqual(verify._copies_nothing_added(order, 1), wanted, (kind, sources))

    def test_a_base_too_small_for_its_rounds_is_given_up(self):
        """The box is 1 mm each way: a fillet of 0.1 mm fills at most 0.03 mm³ an edge."""
        round_ = {"radius_mm": 0.1, "edges": [(1, 2)]}
        for volume, how, given_up in ((70.0, round_, True), (79.99, round_, False), (70.0, {}, False)):   # ({}: edges not known)
            with mock.patch("sw2sc.verify.prune") as pruned:
                self.reached(volume, "fillet", **how)
            self.assertEqual([c.args[0] for c in pruned.call_args_list], ["Base"] * given_up, (volume, how))

    def reached(self, base_volume, last="revcut", **how):
        """The features built when the base has this volume and the part has 80."""
        sk = features.Sketch("Sketch1", 0)
        sk.points = {1: (.01, 0.), 2: (.02, 0.), 3: (.02, .01), 4: (.01, .01)}
        sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
                 features.Feature("revolve", "Base", 1, features.REVOLVE, profile="Sketch1", angle_deg=90.0),
                 features.Feature(last, "Last", 2, features.REVCUT, profile="Sketch1", angle_deg=270.0)]
        for k, v in how.items():
            setattr(feats[-1], k, v)
        seen = set()

        def evaluated(*args):
            seen.add(args[6])
            volume = base_volume if args[6] == "Base" else 80.0
            return {}, {"volume": volume, "area": volume, "errors": [], "lo": [0, 0, 0], "hi": [1, 1, 1]}

        part = {"volume": 80.0, "area": 80.0, "lo": [0, 0, 0], "hi": [1, 1, 1]}
        with mock.patch("sw2sc.verify._prefix", side_effect=evaluated):
            list(verify._sequential("Part", feats, {"Base": (0, 1), "Last": (1, -1)}, {"Sketch1": 0},
                                    True, "unused", "tmp", part))
        return seen

    def test_a_base_with_too_little_material_is_given_up(self):
        self.assertEqual(self.reached(70.0), {"Base"})

    def test_a_base_with_enough_material_goes_on(self):
        self.assertEqual(self.reached(100.0), {"Base", "Last"})

    def test_a_later_boss_may_still_add(self):
        self.assertEqual(self.reached(70.0, "revolve"), {"Base", "Last"})


    def test_a_build_with_too_much_material_is_given_up_before_holes_only(self):
        """Each point's widest circle, as long as the box is along the hole."""
        from tests.test_features import sketch
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (20, 0), 4: (30, 0), 5: (40, 0)}, lines=[(4, 5)])
        points = feature("sketch", "Points", sketch=sk)
        hole = feature("hole", profile="Points", hole={"diameter": 2.0, "cb_diameter": 4.0})
        feats = [points, hole]
        frame = ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
        sk.planes = [(frame, (0.0, 0.0, 0.0), "test")]
        (area, along), = verify._holes_only(feats, feats)
        self.assertAlmostEqual(area, 4 * math.pi * 4)
        self.assertEqual(along, [frame[2]])
        sk.planes = [(frame, (0.0, 0.0, 0.0), "a 3D sketch's plane")]   # there it may run another way
        self.assertEqual(verify._holes_only(feats, feats)[0][1], [])
        self.assertEqual(verify._holes_only([], feats), [])
        for kind in ("cut", "fillet", "pattern", "mirror", "shell", "boss", "deletebody"):
            self.assertIsNone(verify._holes_only([feature(kind)], feats), kind)
        for sizes in ({"diameter": 2.0, "slot_length": 9.0}, {"cb_diameter": "?"}, {}):
            self.assertIsNone(verify._holes_only([feature("hole", profile="Points", hole=sizes)], feats), sizes)

        def built(volume, bodies):
            return {"volume": volume, "lo": [0, 0, 0], "hi": [3, 4, 0], "bodies": ["B"] * bodies}
        any_way = [(10.0, [])]
        self.assertTrue(verify._too_much_for_holes(any_way, 1000.0, built(1052.0, 1)))
        self.assertFalse(verify._too_much_for_holes(any_way, 1000.0, built(1050.0, 1)))
        self.assertFalse(verify._too_much_for_holes(any_way, 1000.0, built(1052.0, 2)))
        # on either of two planes: the longer way counts (3 or 4 mm here, not 5)
        two_ways = [(10.0, [(1, 0, 0), (0, -1, 0)])]
        self.assertTrue(verify._too_much_for_holes(two_ways, 1000.0, built(1042.0, 1)))
        self.assertFalse(verify._too_much_for_holes(two_ways, 1000.0, built(1040.0, 1)))
        self.assertFalse(verify._too_much_for_holes(None, 1000.0, built(9000.0, 1)))


if __name__ == "__main__":
    unittest.main()
