"""Picked regions that end at edges of the body the sketch lies on (`sw2sc.edge_regions`)."""
import math
import unittest

from sw2sc import edge_regions
from sw2sc.features import Sketch

FRAME = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.01))     # 10 mm up


def edge(start, end, mid, length, z=10.0):
    return {"start": [*start, z], "end": [*end, z], "mid": [*mid, z], "length": length}


def ring(x, y, r, z=10.0):
    return edge((x + r, y), (x + r, y), (x - r, y), math.tau * r, z)


def strip():
    """Two upright lines 2 mm apart, 10 mm long."""
    sk = Sketch("Sketch1", 0)
    sk.points = {1: (-0.001, -0.005), 2: (-0.001, 0.005), 3: (0.001, -0.005), 4: (0.001, 0.005)}
    sk.lines = [(1, 2), (3, 4)]
    return sk


REGION = [[("l1", "right"), ("?4", None), ("l2", "left"), ("?4", None)]]


class EdgeRegionTests(unittest.TestCase):
    def test_the_edge_in_the_plane_that_meets_the_curves_beside_it(self):
        edges = [ring(0, 0, 2), ring(0, 0, 2), ring(0, 0, 3, z=0.0), ring(20, 0, 2), ring(0, 0, 0.5)]
        got = edge_regions.ways(strip(), REGION, edges, FRAME)
        self.assertEqual(len(got), 1)       # (once; not the one lower down, nor those that reach neither line)
        for a, b in zip(got[0]["?4"]["circle"], (0.0, 0.0, 0.002)):
            self.assertAlmostEqual(a, b, places=12)
        sk, regions = edge_regions.apply(strip(), REGION, got[0])
        self.assertEqual(regions, [[("l1", "right"), ("c1", None), ("l2", "left"), ("c1", None)]])
        self.assertEqual((len(sk.circles), len(strip().circles)), (1, 0))

    def test_lines_and_arcs_and_no_splines(self):
        h = math.sqrt(0.5) * 2
        arc = edge((2, 0), (0, 2), (h, h), math.pi)
        curves = edge_regions.in_plane([edge((-5, 1), (5, 1), (0, 1), 10), arc, edge((0, 0), (4, 0), (2, 1), 9)], FRAME)
        self.assertEqual([c[0] for c in curves], ["line", "arc"])
        for a, b in zip(curves[1][1], (0.002, 0.0, 0.0, 0.002, 0.0, 0.0)):
            self.assertAlmostEqual(a, b, places=12)
        got = edge_regions.ways(strip(), REGION, [edge((-5, 1), (5, 1), (0, 1), 10)], FRAME)
        sk, regions = edge_regions.apply(strip(), REGION, got[0])
        self.assertEqual((regions[0][1], len(sk.lines)), (("l3", None), 3))

    def test_a_curve_drawn_again_has_another_number(self):
        # the strip closed by a line at the top and one at the bottom, named by the numbers of old ones
        region = [[("l1", "right"), ("?7", None), ("l2", "left"), ("?8", None)]]
        sk = strip()
        sk.lines += [(2, 4), (1, 3), (1, 4)]
        sk.construction = {4}
        got = edge_regions.ways(sk, region, [], FRAME)
        self.assertEqual(got, [{"?7": {"own": "l3"}, "?8": {"own": "l4"}}])     # (the other way round is the same region)
        drawn, regions = edge_regions.apply(sk, region, got[0])
        self.assertEqual(regions, [[("l1", "right"), ("l3", None), ("l2", "left"), ("l4", None)]])
        self.assertEqual(drawn.lines, sk.lines)
        # an edge of the body under one of them is no other way
        self.assertEqual(edge_regions.ways(sk, region, [edge((-1, 5), (1, 5), (0, 5), 2)], FRAME), got)
        # with one line gone, the body's edge there closes it
        sk.lines, sk.construction = sk.lines[:3], set()
        way, = edge_regions.ways(sk, region, [edge((-1, -5), (1, -5), (0, -5), 2)], FRAME)
        self.assertEqual((way["?7"], list(way["?8"])), ({"own": "l3"}, ["line"]))

    def test_a_curve_alone_is_a_circle(self):
        sk = strip()
        sk.points[5], sk.circles = (0.02, 0.0), [(5, 0.003)]
        self.assertEqual(edge_regions.ways(sk, [[("?9", None)]], [], FRAME), [{"?9": {"own": "c1"}}])

    def test_no_edge_no_way(self):
        self.assertEqual(edge_regions.ways(strip(), REGION, [], FRAME), [])
        self.assertIsNone(edge_regions.apply(strip(), REGION, {}))


if __name__ == "__main__":
    unittest.main()
