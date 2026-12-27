from math import atan2, pi

from sw2sc import features  # initialise the reader's shared types
from sw2sc.sketchread import (_arc_ends, _recorded_arc_centres, select_sketch_loops,
                              with_sweeps)
from sw2sc.verify import _sweep_options


def sketch():
    sk = features.Sketch("synthetic", 0)
    sk.points = {1: (3.0, -4.0), 2: (3.0, 4.0), 3: (3.0, 0.0),
                 4: (0.0, 0.0), 5: (9.0, -4.0), 6: (9.0, 4.0),
                 7: (6.0, 0.0)}
    sk.arcs = [(1, 2, 3)]
    sk.lines = [(1, 5), (2, 6)]
    sk.centre_of = {3: 0, 4: 1, 7: 1}
    sk.srec_geom = {("arc", 42): (2, 1, 4)}
    return sk


def sweep(sk):
    a, b, c = sk.arcs[0]
    x, y = _arc_ends(sk, a, b, c)
    p = sk.points
    return (atan2(p[y][1] - p[c][1], p[y][0] - p[c][0]) -
            atan2(p[x][1] - p[c][1], p[x][0] - p[c][0])) % (2 * pi)


def test_unique_segment_centre_and_parallel_sides():
    sk = sketch()
    _recorded_arc_centres(sk)
    assert sk.arcs == [(1, 2, 4)]
    assert sweep(sk) > pi


def test_ambiguous_or_unlinked_centres_are_preserved():
    sk = sketch()
    sk.srec_geom[("arc", 43)] = (1, 2, 7)
    _recorded_arc_centres(sk)
    assert sk.arcs == [(1, 2, 3)]
    sk.srec_geom = {("arc", 42): (1, 5, 4)}
    _recorded_arc_centres(sk)
    assert sk.arcs == [(1, 2, 3)]


def test_overclaimed_centre_uses_unique_segment_with_spare_capacity():
    sk = sketch()
    sk.centre_of[3] = 1
    sk.circles = [(3, 0.001)]
    sk.alt_centres[0] = (9.0, 0.0)
    _recorded_arc_centres(sk)
    assert sk.arcs == [(1, 2, 4)]
    assert sk.circles == [(3, 0.001)]
    assert not sk.alt_centres


def test_overclaimed_centre_requires_unique_records_and_available_capacity():
    for ambiguity in ("record", "arc", "capacity", "endpoint", "centre", "ellipse", "conic"):
        sk = sketch()
        sk.centre_of[3] = 1
        sk.circles = [(3, 0.001)]
        if ambiguity == "record":
            sk.srec_geom[("arc", 43)] = (1, 2, 7)
        elif ambiguity == "arc":
            sk.arcs.append((1, 2, 3))
        elif ambiguity == "capacity":
            sk.circles.append((4, 0.001))
        elif ambiguity == "endpoint":
            sk.srec_geom[("arc", 42)] = (1, 5, 4)
        elif ambiguity == "centre":
            sk.points[4] = (0.0, 1.0)
        elif ambiguity == "ellipse":
            sk.ellipses.append((7, 5, 0.001))
        else:
            sk.conics.append((1, 2, 5, 0.5))
        before = list(sk.arcs)
        _recorded_arc_centres(sk)
        assert sk.arcs == before


def test_reciprocal_centres_require_two_unique_segment_records():
    def make():
        sk = features.Sketch("synthetic", 0)
        sk.points = {1: (0.0, -1.0), 2: (0.0, 1.0), 3: (0.0, -2.0),
                     4: (0.0, 2.0), 5: (-1.0, 0.0), 6: (1.0, 0.0)}
        sk.arcs = [(1, 2, 5), (3, 4, 6)]
        sk.centre_of = {5: 1, 6: 1}
        sk.srec_geom = {("arc", 10): (1, 2, 6), ("arc", 11): (3, 4, 5)}
        return sk

    sk = make()
    _recorded_arc_centres(sk)
    assert sk.arcs == [(1, 2, 6), (3, 4, 5)]
    for ambiguity in range(3):
        sk = make()
        if ambiguity == 0:
            del sk.srec_geom[("arc", 11)]
        elif ambiguity == 1:
            sk.srec_geom[("arc", 12)] = (2, 1, 6)
        else:
            sk.points[6] = (1.0, 0.5)
        before = list(sk.arcs)
        _recorded_arc_centres(sk)
        assert sk.arcs == before


def test_unrecorded_or_ambiguous_sides_keep_short_sweep():
    sk = sketch()
    _recorded_arc_centres(sk)
    sk.srec_geom.clear()
    assert sweep(sk) < pi
    sk.srec_geom = {("arc", 42): (1, 2, 4)}
    sk.construction.add(0)
    assert sweep(sk) < pi
    sk.construction.clear()
    sk.lines.append((1, 6))
    assert sweep(sk) < pi


def test_sides_towards_centre_keep_short_sweep():
    sk = sketch()
    _recorded_arc_centres(sk)
    sk.points[5], sk.points[6] = (-9.0, -4.0), (-9.0, 4.0)
    assert sweep(sk) < pi


def test_unresolved_sweep_keeps_both_candidates():
    sk = sketch()
    _recorded_arc_centres(sk)
    assert sweep(sk) > pi
    assert sweep(with_sweeps(sk, {0})) < pi
    assert sweep(sk) > pi
    feature = features.Feature("sketch", "profile", 0, "synthetic", sketch=sk)
    assert _sweep_options([feature]) == [{}, {"sweeps:profile": frozenset([0])}]


def test_sweep_selection_uses_arc_indices_and_survives_profile_selection():
    sk = sketch()
    _recorded_arc_centres(sk)
    sk.arcs.append((1, 2, 7))
    changed = with_sweeps(sk, {0})
    for n, (a, b, c) in enumerate(sk.arcs):
        before = _arc_ends(sk, a, b, c, n)
        after = _arc_ends(changed, a, b, c, n)
        assert after == (before[::-1] if n == 0 else before)
    dropped = select_sketch_loops(changed, [["a2"]])
    assert dropped._sweep_flips == set()
    kept = select_sketch_loops(with_sweeps(sk, {1}), [["a2"]])
    assert kept._sweep_flips == {0}
    a, b, c = kept.arcs[0]
    assert _arc_ends(kept, a, b, c, 0) == _arc_ends(select_sketch_loops(sk, [["a2"]]), a, b, c, 0)[::-1]
