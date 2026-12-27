import math

from sw2sc.features import Sketch
from sw2sc.sketchread import _recover_pattern_circles


def _pattern():
    sk = Sketch('Sketch', 0)
    centres = [(0.05, 0.02), (0.08, 0.04), (0.02, 0.08)]
    offset = (0.002, 0.001)
    radius = math.hypot(*offset)
    move = lambda p: (0.2 - p[1], 0.3 + p[0])  # noqa: E731
    circles = centres + [move(p) for p in centres]
    markers = [(p[0] + offset[0], p[1] + offset[1]) for p in centres]
    markers += [move(p) for p in markers]
    curves = {}
    for i, (centre, marker) in enumerate(zip(circles, markers)):
        c, m = 2*i + 1, 2*i + 2
        sk.points[c], sk.points[m] = centre, marker
        sk.circles.append((c, radius))
        sk.curve_of['arc', i] = f'c{i + 1}'
        curves['sgArcHandle', i] = [m]
    # The misplaced centre is an existing sketch origin, which must remain untouched.
    sk.points[9] = (0.0, 0.0)
    sk.circles[4] = (9, math.dist(sk.points[9], markers[4]))
    sk.relations = [(57, [[('arc', a), ('arc', a + 3)]]) for a in range(3)]
    return sk, curves, circles[4], radius


def test_recover_circle_from_two_independent_pattern_witnesses():
    sk, curves, centre, radius = _pattern()
    _recover_pattern_circles(sk, curves)
    pid, actual_radius = sk.circles[4]
    assert math.dist(sk.points[pid], centre) < 1e-9
    assert abs(actual_radius - radius) < 1e-9
    assert sk.points[9] == (0.0, 0.0)
    assert sk.circles[0][0] == 1


def test_incomplete_or_inconsistent_pattern_is_preserved():
    sk, curves, _, _ = _pattern()
    original = list(sk.circles)
    sk.relations.pop()
    _recover_pattern_circles(sk, curves)
    assert sk.circles == original

    sk, curves, _, _ = _pattern()
    original = list(sk.circles)
    # A circumference point which disagrees with the rigid motion invalidates it.
    sk.points[12] = (sk.points[12][0] + 0.0005, sk.points[12][1])
    c, _ = sk.circles[5]
    sk.circles[5] = (c, math.dist(sk.points[c], sk.points[12]))
    _recover_pattern_circles(sk, curves)
    assert sk.circles == original[:5] + [sk.circles[5]]
