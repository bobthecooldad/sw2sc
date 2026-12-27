import unittest

from sw2sc import features  # Load the sketch reader through its normal entry point.
from sw2sc.sketchread import _arc_centre


class ArcCentreRanking(unittest.TestCase):
    def setUp(self):
        self.points = {1: (-1., 0.), 2: (1., 0.), 3: (0., -1.),
                       4: (0., 1.), 5: (1., 2.)}

    def test_adjacent_arc_supplies_radius_direction(self):
        # Both centres fit the first chord. The adjacent arc supplies a
        # radius direction at their shared endpoint.
        curves = {("sgArcHandle", 7): [1, 5]}
        self.assertEqual(_arc_centre([1, 2], self.points, [3, 4], set(), [], curves), 4)
        self.assertEqual(_arc_centre([1, 2], self.points, [3, 4], set(), [], {}), 3)

    def test_radius_line_and_duplicate_chord(self):
        self.assertEqual(_arc_centre([1, 2], self.points, [3, 4], set(), [(1, 4)], {}), 4)
        curves = {("sgArcHandle", 7): [2, 1]}
        self.assertEqual(_arc_centre([1, 2], self.points, [3, 4], set(), [], curves), 3)

    def test_no_equidistant_point(self):
        self.assertIsNone(_arc_centre([1, 2], {1: (-1., 0.), 2: (1., 0.)}, [], set(), [], {}))


if __name__ == "__main__":
    unittest.main()
