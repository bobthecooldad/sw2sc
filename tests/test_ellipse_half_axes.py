"""A centre's half-axes are found by looking up the opposite point, and only once per centre."""
import math

from sw2sc import features  # noqa: F401 - sketchread is loaded through it
from sw2sc import sketchread


def points(extra=0):
    turn, out = .3, {1: (.01, .02)}
    for k, (u, v) in enumerate(((.03, 0), (0, .01), (-.03, 0), (0, -.01), (.03 * math.cos(1), .01 * math.sin(1)))):
        out[k + 2] = (.01 + u * math.cos(turn) - v * math.sin(turn), .02 + u * math.sin(turn) + v * math.cos(turn))
    out.update({100 + n: (.1 + .001 * n, .2 + 1e-5 * n * n) for n in range(extra)})
    return out


def test_an_ellipse_is_found_among_other_points():
    for extra in (0, 30):
        centre, major, radius, direction = sketchread._fit_ellipse(points(extra), [6])
        assert (centre, major) == (1, 2) and abs(radius - .01) < 1e-12 and abs(direction[0] - math.cos(.3)) < 1e-12
    assert sketchread._fit_ellipse({**points(), 7: (.05, .05)}, [6, 7]) is None


def test_opposite_points_may_be_a_tolerance_off_and_odd_values_are_passed_over():
    p = {**points(), 8: (math.nan, 0.), 9: (math.inf, 0.)}
    p[4] = (p[4][0] + .9 * features.TOL, p[4][1])
    assert sketchread._half_axes(p)(1)[0][0] == 2
    p[4] = (p[4][0] + .9 * features.TOL, p[4][1])
    assert [end for end, _r, _u in sketchread._half_axes(p)(1)] == [3, 5]


def test_each_centre_is_worked_out_once():
    half_axes = sketchread._half_axes(points())
    assert half_axes(1) is half_axes(1)
