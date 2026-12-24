import math
import struct
from unittest.mock import patch

import pytest

from sw2sc import design, features, splines
from sw2sc.sketchread import _loops


def test_cubic_interpolation_and_invalid_points():
    # Equal chord lengths make the cubic Bezier control polygon analytic.
    q = [(0., 0.), (1., 1.), (2., 0.), (3., 1.)]
    controls, knots = splines.cubic(q)
    assert knots == [0.] * 4 + [1.] * 4
    assert controls[0] == q[0] and controls[-1] == q[-1]
    assert controls[1] == pytest.approx((1., 10./3))
    assert controls[2] == pytest.approx((2., -7./3))
    assert all(a == pytest.approx(b) for a, b in zip(splines.cubic(q[::-1])[0], controls[::-1]))
    assert splines.cubic([(0., 0.)] * 4) is None
    assert splines.cubic(q[:3]) is None
    assert splines.cubic(q[:3] + [(math.nan, 1.)]) is None
    assert splines.cubic(q[:1] + q) is None


def test_checked_inline_and_referenced_spline_records():
    coords = [(i * .001, (i % 2) * .001) for i in range(7)]
    sk = features.Sketch("Sketch", 0)
    sk.points = dict(enumerate(coords, 20))
    pts = [("P", i+20, *p, True) for i, p in enumerate(coords)]
    segs = [("S", 30, 0, 3, 1, (4, 0xffff, 1, 17, 0, 0)),
            ("S", 31, 3, 6, 1, (4, 0x8002, 4, 0x8001, 3, 0xffff))]
    def refs(first):
        return b"".join(struct.pack("<HHII", 0x8001, i, 0xffffffff, 0) for i in range(first, first+4))
    raw = (b"\x04\x00\xff\xff\x01\x00\x11\x00modifSplineList_c" + struct.pack("<H", 4) + refs(0)
           + struct.pack("<3H", 4, 0x8002, 4) + refs(3))
    with patch("sw2sc.sketchread._entities", return_value=pts + segs):
        splines.read(raw, {}, sk, 0, len(raw))
    assert sk.splines == [[20, 21, 22, 23], [23, 24, 25, 26]]
    broken = raw[:-1] + b"\x01"
    with patch("sw2sc.sketchread._entities", return_value=pts + segs):
        splines.read(broken, {}, sk, 0, len(broken))
    assert sk.splines == [[20, 21, 22, 23]]


def test_spline_endpoints_are_shared_with_adjacent_curves():
    sk = features.Sketch("Sketch", 0)
    sk.points = {1: (0., 0.), 2: (.001, .001), 3: (.002, 0.), 4: (.003, .001), 5: (.003, -.001)}
    sk.splines = [[1, 2, 3, 4]]
    sk.lines = [(4, 5), (5, 1)]
    sk.add_plane((((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.)), "test")
    curves = design.sketch_feature(sk, 1, constraints=False)["sketch"]["curves"]
    a, b, s = curves
    assert s["pts"][0] == b["b"] and s["pts"][-1] == a["a"]
    assert s["control"] and len(s["nurbs"]["knots"]) == len(s["pts"]) + 4
    assert {frozenset(ids) for ids, _ in _loops(sk)} == {frozenset(("l1", "l2", "s1"))}

def test_pruning_preserves_spline_and_other_references():
    points = [{} for _ in range(7)]
    curves = [{"type": "spline", "pts": [2, 4, 6]}, {"type": "line", "a": 3, "b": 6}]
    constraints = [{"type": "coincident", "p": 5, "q": 2}]
    design._prune_circle_markers(points, curves, constraints, {1, 3, 5})
    assert len(points) == 6
    assert curves == [{"type": "spline", "pts": [1, 3, 5]}, {"type": "line", "a": 2, "b": 5}]
    assert constraints == [{"type": "coincident", "p": 4, "q": 1}]
    invalid = [{"type": "spline", "pts": [1, 99]}]
    before = list(points)
    design._prune_circle_markers(points, invalid, [], {1})
    assert points == before and invalid[0]["pts"] == [1, 99]


def _list(order, refs, knots, poles):
    """A spline's list as the file has it, its class by number, and the curve after it."""
    return (struct.pack("<3H", order, 0x8002, len(refs)) + b"".join(struct.pack("<HHII", 0x8001, r, 0xFFFFFFFF, 0) for r in refs)
            + bytes(86) + struct.pack(f"<I{len(knots)}d", len(knots), *knots)
            + struct.pack("<I", len(poles)) + b"".join(struct.pack("<3d", x, y, 0.) for x, y in poles))


def _read(sk, coords, segs, raw):
    sk.points = dict(enumerate(coords, 20))
    pts = [("P", i + 20, *p, True) for i, p in enumerate(coords)]
    with patch("sw2sc.sketchread._entities", return_value=pts + segs):
        splines.read(raw, {}, sk, 0, len(raw))


def test_stored_curve_of_any_degree_and_points_out_of_order():
    # a parabola through three points that do not follow one another in the file
    coords = [(0., 0.), (.009, .009), (.002, 0.), (.001, .001)]
    raw = _list(3, [0, 3, 2], [2.] * 3 + [6.] * 3, [(0., 0.), (.001, .002), (.002, 0.)])
    sk = features.Sketch("Sketch", 0)
    sk.lines = [(20, 22), (20, 21)]         # (the first misread from the spline's own points)
    sk.circles = [(23, math.hypot(.001, .001))]     # (and a circle through its end)
    sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
    _read(sk, coords, [("S", 1, 0, 2, 1, (3, 0x8002, 3, 0x8001, 0, 0xFFFF)), ("S", 2, 0, 1, 1, (0, 0, 0, 0, 0, 0))], raw)
    assert sk.splines == [[20, 23, 22]]
    degree, knots, poles = sk.spline_curves[0]
    assert degree == 2 and knots == [0.] * 3 + [1.] * 3 and poles[1] == pytest.approx((.001, .002))
    assert splines.outline(sk, 0)[16] == pytest.approx((.001, .001))
    assert sk.lines == [(20, 21)] and sk.circles == [] and sk.curve_of == {("line", 2): "l1"}
    # one whose curve does not run between its points is not taken
    other = features.Sketch("Sketch", 0)
    _read(other, coords, [("S", 1, 0, 2, 1, (3, 0x8002, 3, 0x8001, 0, 0xFFFF))],
          _list(3, [0, 3, 2], [2.] * 3 + [6.] * 3, [(0., 0.), (.001, .002), (.003, 0.)]))
    assert other.splines == []


def test_construction_spline_bounds_no_loop():
    coords = [(0., 0.), (.001, .001), (.002, 0.)]
    raw = _list(3, [0, 1, 2], [0.] * 3 + [1.] * 3, [(0., 0.), (.001, .002), (.002, 0.)])
    for flag, loops in ((1, [{"l1", "s1"}]), (0, [])):
        sk = features.Sketch("Sketch", 0)
        sk.lines = [(20, 22)]
        _read(sk, coords, [("S", 1, 0, 2, flag, (3, 0x8002, 3, 0x8001, 0, 0xFFFF)), ("S", 2, 0, 2, 1, (0, 0, 0, 0, 0, 0))], raw)
        assert sk.lines == [(20, 22)] and len(sk.splines) == 1
        assert [set(ids) for ids, _ in _loops(sk)] == loops


def test_closed_curve_gets_its_end_knots():
    # a closed quadratic with even knots that run past both ends
    ring = [(1., -1.), (1., 1.), (-1., 1.), (-1., -1.)]
    poles, knots = ring + ring[:2], [float(k) for k in range(9)]
    degree, at, out = splines.clamped(2, knots, poles)
    assert at[:3] == [0.] * 3 and at[-3:] == [1.] * 3 and len(at) == len(out) + 3
    assert out[0] == pytest.approx((1., 0.)) and out[-1] == pytest.approx((1., 0.))
    sk = features.Sketch("Sketch", 0)
    sk.points, sk.splines, sk.spline_curves = {1: out[0]}, [[1, 1]], [(degree, at, out)]
    assert splines.outline(sk, 0)[4] == pytest.approx((.75, .75))      # (the middle of its first piece)
    assert [ids for ids, _ in _loops(sk)] == [["s1"]]
