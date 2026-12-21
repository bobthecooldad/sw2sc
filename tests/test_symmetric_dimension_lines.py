import math
import unittest

from sw2sc import design, features, sketchread


def sketch(angle=0.):
    sk = features.Sketch('S', 0)
    co, si = math.cos(angle), math.sin(angle)
    def transform(x, y):
        return (co*x-si*y, si*x+co*y)
    # Two independently dimensioned pairs straddle the same reference line.
    for i, x in enumerate((-0.25, 0.25, -0.175, 0.175)):
        a, b = 2*i+1, 2*i+2
        sk.points[a], sk.points[b] = transform(x, 0.), transform(x, 0.4)
        sk.lines.append((a, b) if i % 2 == 0 else (b, a))
        sk.curve_of['line', i+1] = 'l%d' % (i+1)
    def dim(name, value, a, b):
        return (name, 'sgLLDist', value, [('sgLineHandle', a), ('sgLineHandle', b)])
    sk.dims = [dim('D1', .25, 0, 1), dim('D2', .5, 1, 2),
               dim('D4', .175, 0, 3), dim('D5', .35, 3, 4)]
    sk.add_plane((features.FRONT, (0., 0., 0.)), 'test')
    return sk


class SymmetricDimensionLines(unittest.TestCase):
    def test_recovers_only_construction_reference_from_two_witnesses(self):
        for angle in (0., .37):
            sk = sketch(angle)
            sketchread._recover_symmetric_dimension_lines(sk)
            self.assertEqual(sk.curve_of['line', 0], 'l5')
            self.assertEqual(sk.construction, {4})
            a, b = (sk.points[p] for p in sk.lines[4])
            self.assertAlmostEqual(math.hypot(*a), 0., places=9)
            self.assertGreater(math.dist(a, b), .1)
            design.sketch_feature(sk, 1)
            self.assertEqual({p['name'] for p in sk.params}, {'S_D1', 'S_D2', 'S_D4', 'S_D5'})

    def test_requires_two_independent_explicit_witnesses(self):
        for change in ('no_witness', 'duplicate', 'wrong_value', 'nonfinite', 'unresolved_relation',
                       'conflicting', 'nonparallel', 'record_exists', 'other_dimension'):
            with self.subTest(change=change):
                sk = sketch()
                if change == 'no_witness': sk.dims.pop()
                if change == 'duplicate': sk.dims[2] = ('D4', 'sgLLDist', .25, [('sgLineHandle', 0), ('sgLineHandle', 1)])
                if change == 'wrong_value': sk.dims[3] = ('D5', 'sgLLDist', .34, [('sgLineHandle', 3), ('sgLineHandle', 4)])
                if change == 'nonfinite': sk.dims[3] = ('D5', 'sgLLDist', math.nan, [('sgLineHandle', 3), ('sgLineHandle', 4)])
                if change == 'unresolved_relation': sk.relations.append((4, [[('line', 0)]]))
                if change == 'conflicting': sk.points[7], sk.points[8] = (.2, 0.), (.2, .4)
                if change == 'nonparallel': sk.points[8] = (.176, .4)
                if change == 'record_exists': sk.srec_geom['line', 0] = (1, 2, None)
                if change == 'other_dimension': sk.dims.append(('D6', 'sgAnglDim', 1., [('sgLineHandle', 0)]))
                before = (list(sk.lines), dict(sk.points), dict(sk.curve_of))
                sketchread._recover_symmetric_dimension_lines(sk)
                self.assertEqual((sk.lines, sk.points, sk.curve_of), before)


if __name__ == '__main__':
    unittest.main()
