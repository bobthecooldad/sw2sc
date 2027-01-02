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

    def test_an_arc_is_taken_where_it_reaches_and_its_circle_where_not(self):
        # two arcs of one circle left on the body: over the strip's top, and off to its side
        h = math.sqrt(3)
        top, side = edge((h, 1), (-h, 1), (0, 2), 4 * math.pi / 3), edge((h, -1), (h, 1), (2, 0), 2 * math.pi / 3)
        region = [[("l1", "right"), ("?7", None), ("l2", "left"), ("?8", None)]]
        sk = strip()
        sk.lines.append((1, 3))
        way, = edge_regions.ways(sk, region, [top, side], FRAME)
        self.assertEqual(sorted(k for v in way.values() for k in v), ["arc", "own"])
        way, = edge_regions.ways(sk, region, [side], FRAME)
        self.assertEqual(sorted(k for v in way.values() for k in v), ["circle", "own"])

    def test_one_number_meets_its_neighbours_in_every_region(self):
        # two strips that end at one circle; an arc over the first alone is not that number
        sk = strip()
        sk.points.update({5: (0.010, -0.008), 6: (0.010, 0.008), 7: (0.012, -0.008), 8: (0.012, 0.008),
                          9: (0.001, 0.004), 10: (-0.001, 0.004), 11: (0.0, 0.0), 12: (0.0, 0.0)})
        sk.lines += [(5, 6), (7, 8)]
        sk.arcs, sk.circles = [(9, 10, 11)], [(12, 0.0122)]
        regions = [[("l1", "right"), ("?4", None), ("l2", "left"), ("?4", None)],
                   [("l3", "right"), ("?4", None), ("l4", "left"), ("?4", None)]]
        self.assertEqual(edge_regions.ways(sk, regions, [], FRAME), [])     # (the circle passes over the first strip)
        sk.points[1] = (-0.001, -0.013)
        sk.points[3] = (0.001, -0.013)
        self.assertEqual(edge_regions.ways(sk, regions, [], FRAME), [{"?4": {"own": "c1"}}])

    def test_a_region_closes_without_curves_drawn_over(self):
        # a triangle whose record names two old curves between sides that meet
        sk = Sketch("Sketch1", 0)
        sk.points = {1: (0.0, 0.0), 2: (0.004, 0.0), 3: (0.0, 0.003)}
        sk.lines = [(1, 2), (2, 3), (3, 1)]
        region = [[("?8", None), ("l1", "left"), ("l2", "left"), ("l3", "left"), ("?7", None)]]
        way, = edge_regions.ways(sk, region, [], FRAME)
        self.assertEqual(way, {"?7": {"own": "l3"}, "?8": {"own": "l3"}})
        self.assertEqual(edge_regions.apply(sk, region, way)[1], [[("l1", "left"), ("l2", "left"), ("l3", "left")]])
        # not where they do not
        sk.points[4] = (0.0, 0.001)
        sk.lines[2] = (3, 4)
        self.assertEqual(edge_regions.ways(sk, region, [], FRAME), [])

    def test_regions_of_the_same_circles_are_told_apart_by_the_side_of_the_record(self):
        sk = Sketch("Sketch1", 0)
        sk.points.update({1: (0.0, 0.0), 2: (0.006, 0.0)})
        sk.circles = [(1, 0.015), (2, 0.015)]
        way = {"?3": {"own": "c2"}}
        for one, other in (("left", "right"), ("right", "left")):       # (whichever way the record runs)
            regions = [[("c1", "outside"), ("?3", one)], [("c1", "inside"), ("?3", one)], [("?3", other), ("c1", "inside")]]
            self.assertEqual(edge_regions.apply(sk, regions, way)[1], [
                [("c1", "outside"), ("c2", "inside")], [("c1", "inside"), ("c2", "inside")], [("c2", "outside"), ("c1", "inside")]])
        # left alone where no two regions are alike, where a side is not known, or where either way would do
        for regions in ([[("c1", "outside"), ("?3", "left")]],
                        [[("c1", "outside"), ("?3", "left")], [("c1", "inside"), ("?3", None)]],
                        [[("c1", "inside"), ("?3", "left")], [("c1", "inside"), ("?3", "right")]]):
            self.assertTrue(all(side is None for r in edge_regions.apply(sk, regions, way)[1] for c, side in r if c == "c2"))

    def test_no_edge_no_way(self):
        self.assertEqual(edge_regions.ways(strip(), REGION, [], FRAME), [])
        self.assertIsNone(edge_regions.apply(strip(), REGION, {}))


if __name__ == "__main__":
    unittest.main()
