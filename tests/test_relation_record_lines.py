import copy
import unittest

from sw2sc.features import Sketch
from sw2sc import sketchread


def recorded_sketch():
    sk = Sketch('Sketch', 0)
    sk.points = {1: (.004, -.01), 2: (.004, .01), 3: (.002, 0.), 4: (.008, 0.),
                 5: (0., .005), 6: (.01, .005), 7: (0., 0.), 8: (0., .01),
                 9: (.003, .001), 10: (.004, 0.)}
    sk.lines = [(1, 2), (5, 6), (7, 8)]
    sk.construction = {0, 1, 2}
    sk.curve_of = {('line', 0): 'l1', ('line', 5): 'l2', ('line', 7): 'l3'}
    sk.srec_geom = {('line', 1): (1, 2), ('line', 3): (3, 4),
                    ('line', 6): (5, 6), ('line', 8): (7, 8)}
    sk.relations = [(9, [[('line', 2), ('point', 9)]]),
                    (9, [[('line', 0), ('point', 9)]]),
                    (7, [[('line', 2), ('line', 5)]])]
    flags = {1: 0, 3: 0, 6: 0, 8: 0}
    return sk, flags


class RelationRecordLines(unittest.TestCase):
    def test_corroborated_construction_record(self):
        sk, flags = recorded_sketch()
        sketchread._recover_relation_record_lines(sk, flags)
        self.assertEqual(sk.lines, [(1, 2), (5, 6), (7, 8), (3, 4)])
        self.assertIn(3, sk.construction)
        self.assertEqual(sk.curve_of['line', 2], 'l4')

    def test_rejects_missing_or_contradictory_evidence(self):
        for change in ('no_record', 'normal', 'wrong_parallel', 'point_off', 'ambiguous_point',
                       'inconsistent_shift', 'no_joint_incidence', 'dimension', 'other_relation'):
            with self.subTest(change=change):
                sk, flags = recorded_sketch()
                if change == 'no_record': del sk.srec_geom['line', 3]
                if change == 'normal': flags[3] = 1
                if change == 'wrong_parallel': sk.points[4] = (.008, .002)
                if change == 'point_off': sk.points[10] = (.004, .002)
                if change == 'ambiguous_point': sk.raw_point_ids = [None] * 9 + [1]
                if change == 'inconsistent_shift': sk.srec_geom['line', 8] = (5, 6)
                if change == 'no_joint_incidence': sk.relations.pop(1)
                if change == 'dimension': sk.dims = [('D', 'sgLLDist', .01, [('sgLineHandle', 2)])]
                if change == 'other_relation': sk.relations.append((32, [[('line', 2), ('line', 0)]]))
                before = copy.deepcopy(sk)
                sketchread._recover_relation_record_lines(sk, flags)
                self.assertEqual(sk.lines, before.lines)
                self.assertEqual(sk.curve_of, before.curve_of)
                self.assertEqual(sk.construction, before.construction)


if __name__ == '__main__':
    unittest.main()
