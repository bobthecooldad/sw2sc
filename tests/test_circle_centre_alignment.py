import math

from sw2sc.features import Sketch
from sw2sc.sketchread import _equal_circles, _exchanged_centres


def test_recorded_equal_circles_use_one_unique_alternative_centre():
    sk = Sketch("Sketch", 0)
    sk.points = {1: (0.0, 0.0), 2: (3.0, 4.0), 3: (20.0, 0.0),
                 4: (10.0, 0.0), 5: (10.0, 5.0)}
    sk.circles = [(1, 5.0), (3, 10.0)]
    sk.curve_of = {("arc", 0): "c1", ("arc", 1): "c2"}
    sk.relations = [(14, [[("arc", 0), ("arc", 1)]])]
    _equal_circles(sk)
    assert sk.circles == [(1, 5.0), (5, 5.0)]


def test_equal_circle_ambiguity_preserves_original_centres():
    sk = Sketch("Sketch", 0)
    sk.points = {1: (0.0, 0.0), 2: (3.0, 4.0), 3: (20.0, 0.0),
                 4: (10.0, 0.0), 5: (10.0, 5.0), 6: (10.0, -5.0)}
    sk.circles = [(1, 5.0), (3, 10.0)]
    sk.curve_of = {("arc", 0): "c1", ("arc", 1): "c2"}
    sk.relations = [(14, [[("arc", 0), ("arc", 1)]])]
    _equal_circles(sk)
    assert sk.circles == [(1, 5.0), (3, 10.0)]


def test_exchanged_centres_require_a_complete_unique_permutation():
    sk = Sketch("Sketch", 0)
    sk.points = {1: (0.0, 0.0), 2: (40.0, 0.0), 3: (0.0, 90.0),
                 11: (3.0, 4.0), 12: (43.0, 4.0), 13: (3.0, 94.0)}
    sk.circles = [(1, math.dist(sk.points[1], sk.points[12])),
                  (2, math.dist(sk.points[2], sk.points[13])),
                  (3, math.dist(sk.points[3], sk.points[11]))]
    original = list(sk.circles)
    _exchanged_centres(sk, [7.0], sorted(sk.points))
    assert sk.circles == original
    _exchanged_centres(sk, [5.0], sorted(sk.points))
    assert sk.circles == [(2, 5.0), (3, 5.0), (1, 5.0)]
