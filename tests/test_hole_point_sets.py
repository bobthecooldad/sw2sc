import unittest

from sw2sc.features import Sketch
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


if __name__ == '__main__':
    unittest.main()
