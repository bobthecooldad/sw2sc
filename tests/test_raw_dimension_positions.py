import unittest
from sw2sc import design
from sw2sc.features import Sketch


def example():
    sk = Sketch("S", 0)
    sk.points.update({11: (0., 0.), 15: (-.01, 0.), 18: (.02, 0.),
                      22: (-.01, -.03), 23: (.02, -.03), 12: (0., 0.)})
    sk.raw_point_ids = [11, 15, None, 12, 18, 22, 23]
    sk.dims = [("A", "sgPntPntDist", .01, [("sgPointHandle", 0), ("sgPointHandle", 1)]),
               ("B", "sgPntPntDist", .02, [("sgPointHandle", 0), ("sgPointHandle", 4)]),
               ("C", "sgPntPntDist", .03, [("sgPointHandle", 1), ("sgPointHandle", 5)]),
               ("D", "sgPntPntDist", .03, [("sgPointHandle", 4), ("sgPointHandle", 6)])]
    sk.add_plane((((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.)), "test", False)
    return sk


class RawDimensionPositions(unittest.TestCase):
    def test_two_independent_circle_centre_distances_require_corroboration(self):
        sk = Sketch("S", 0)
        sk.points.update({1: (0., 0.), 2: (.02, 0.), 3: (.02, .01), 4: (.02, .01)})
        sk.raw_point_ids = [2, 1, None, 3]
        sk.circles = [(1, .001), (2, .001), (3, .001)]
        sk.dims = [("A", "sgPntPntDist", .02, [("sgPointHandle", 0), ("sgPointHandle", 1)]),
                   ("B", "sgPntPntDist", .01, [("sgPointHandle", 0), ("sgPointHandle", 3)])]
        self.assertTrue(design._prefer_raw_dimension_points(sk, sk.points, [0]))
        sk.circles.pop()
        self.assertFalse(design._prefer_raw_dimension_points(sk, sk.points, [0]))
        sk.circles.append((3, .001))
        sk.points[3] = (.01, .01)
        sk.dims[1] = ("B", "sgPntPntDist", (.0002 ** .5), sk.dims[1][3])
        self.assertFalse(design._prefer_raw_dimension_points(sk, sk.points, [0]))
        sk.points[3] = (.02, .01)
        sk.dims[1] = ("B", "sgPntPntDist", .012, sk.dims[1][3])
        self.assertFalse(design._prefer_raw_dimension_points(sk, sk.points, [0]))

    def test_existing_equal_distance_keeps_its_endpoints(self):
        sk = example()
        sk.points.update({1: (.1, 0.), 2: (.11, 0.)})
        doc = design.sketch_feature(sk, 1)["sketch"]
        c = next(c for c in doc["constraints"] if c.get("param") == "S_A")
        self.assertEqual({doc["points"][c[k]]["id"] for k in ("p", "q")}, {"p1", "p2"})

    def test_consistent_record_positions_select_the_record_endpoints(self):
        doc = design.sketch_feature(example(), 1)["sketch"]
        points = doc["points"]
        by_name = {c["param"]: {points[c["p"]]["id"], points[c["q"]]["id"]}
                   for c in doc["constraints"] if c.get("param")}
        self.assertEqual(by_name["S_A"], {"p11", "p15"})
        self.assertEqual(by_name["S_B"], {"origin", "p18"})
        self.assertEqual(by_name["S_C"], {"p15", "p22"})
        self.assertEqual(by_name["S_D"], {"p18", "p23"})

    def test_conflicting_record_position_leaves_existing_resolution_unchanged(self):
        sk = example()
        name, cls, _, handles = sk.dims[-1]
        sk.dims[-1] = (name, cls, .04, handles)
        actual = design.sketch_feature(sk, 1)["sketch"]
        sk = example()
        sk.dims[-1] = (name, cls, .04, handles)
        sk.raw_point_ids = []
        baseline = design.sketch_feature(sk, 1)["sketch"]
        self.assertEqual(actual["constraints"], baseline["constraints"])

    def test_raw_position_does_not_drive_arc_endpoints(self):
        sk = example()
        sk.points.update({30: (-.01, -.015), 31: (-.01, 0.)})
        sk.arcs.extend([(15, 22, 30), (18, 15, 23)])
        self.assertTrue(design._are_arc_endpoints(sk, 31, 22))
        self.assertTrue(design._are_arc_endpoints(sk, 22, 18))
        self.assertFalse(design._are_arc_endpoints(sk, 15, 23))
        doc = design.sketch_feature(sk, 1)["sketch"]
        self.assertNotIn("S_C", {c.get("param") for c in doc["constraints"]})


if __name__ == "__main__":
    unittest.main()
