import unittest

from sw2sc import features, design


class RelationShiftCacheTests(unittest.TestCase):
    def test_record_recovery_refreshes_the_numbering_votes(self):
        sk = features.Sketch("Sketch", 0)
        sk.points = {1: (0.0, 0.0), 2: (0.0, 0.01), 3: (0.01, 0.0)}
        sk.lines = [(1, 2), (1, 3)]
        sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
        sk.relations = [(5, [[("line", 5)]])]
        sk.srec_geom = {("line", 5): (1, 2)}
        curves = [{"id": "l1"}, {"id": "l2"}]
        index = {1: 1, 2: 2, 3: 3}

        old_shifts = design._curve_shifts(sk)
        self.assertGreater(len(old_shifts), 3)
        constraints = design.relation_constraints(sk, index, curves)

        self.assertEqual(constraints, [{"type": "vertical", "l": 2}])
        self.assertEqual(design._curve_shifts(sk), (0, 1, -1))


if __name__ == "__main__":
    unittest.main()
