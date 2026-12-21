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
