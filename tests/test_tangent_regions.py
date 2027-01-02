import math
import unittest

from sw2sc.features import Sketch
from sw2sc.tangent_regions import tangent_regions, apply_tangent_region


def tangent_sketch():
    sk = Sketch("Profile", 0)
    x, y = math.sin(0.2), math.cos(0.2)
    h = (1 - 3 * x) / y
    sk.points = {0: (0, 0), 1: (-x, y), 2: (-x, -y), 3: (x, y), 4: (x, -y),
                 5: (-3, h), 6: (-3, -h), 7: (3, h), 8: (3, -h)}
    sk.lines = [(1, 5), (5, 6), (6, 2), (3, 7), (7, 8), (8, 4)]
    sk.circles = [(0, 1), (0, 0.5)]
    return sk


class TangentRegions(unittest.TestCase):
    def test_short_arcs_join_the_two_tangent_chains(self):
        sk = tangent_sketch()
        outer, center, arcs, lines = tangent_regions(sk)
        self.assertEqual((outer, center, arcs, lines), (0, 0, [(2, 4), (3, 1)], list(range(6))))
        feature = {"sketch": {"points": [{"id": "origin"}] + [{"id": f"p{i}"} for i in range(1, 9)],
                               "curves": [{"id": "c1", "type": "circle"}, {"id": "c2", "type": "circle"}],
                               "counters": {"a": 0}}}
        profile = apply_tangent_region(feature, sk, "outer")
        self.assertEqual(profile["loops"][0][-2:], ["a1", "a2"])
        self.assertTrue(feature["sketch"]["curves"][0]["construction"])
        self.assertEqual([(c["a"], c["b"], c["c"]) for c in feature["sketch"]["curves"][-2:]],
                         [(2, 4, 0), (3, 1, 0)])

    def test_non_tangent_and_ordinary_closed_profiles_are_unchanged(self):
        sk = tangent_sketch()
        sk.points[5] = (-3, 2)
        self.assertIsNone(tangent_regions(sk))
        sk = Sketch("Rectangle", 0)
        sk.points = {1: (0, 0), 2: (1, 0), 3: (1, 1), 4: (0, 1)}
        sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
        self.assertIsNone(tangent_regions(sk))

    def test_nonconcentric_circles_are_rejected(self):
        sk = tangent_sketch()
        sk.points[9] = (0.1, 0)
        sk.circles[1] = (9, 0.5)
        self.assertIsNone(tangent_regions(sk))
