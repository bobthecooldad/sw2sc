"""A chamfer's edge sets, checked against its own cones in the part's solid."""
import math
from types import SimpleNamespace
from unittest import mock

from sw2sc import verify

HALF = math.sqrt(0.5)


def ring(radius, height):
    """A whole circle about Z as SolidCraft lists an edge: start, middle and end."""
    return [radius, 0.0, height], [-radius, 0.0, height], [radius, 0.0, height]


# a tube of radii 3 and 6, 10 high, its outer rims and its top bore rim chamfered by 1
OUTER_TOP = ([0.0, 0.0, 10.0], [0.0, 0.0, -1.0], 5.0, HALF)
OUTER_BOTTOM = ([0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 6.0, HALF)
BORE_TOP = ([0.0, 0.0, 9.0], [0.0, 0.0, 1.0], 3.0, HALF)
EDGES = {"ot": ring(6, 10), "ob": ring(6, 0), "bt": ring(3, 10), "bb": ring(3, 0)}


def test_a_cone_is_made_on_the_round_edge_beside_it_only():
    for cone, name in ((OUTER_TOP, "ot"), (OUTER_BOTTOM, "ob"), (BORE_TOP, "bt")):
        assert [n for n, e in EDGES.items() if verify._cone_made_by(cone, e, (1.0, 1.0))] == [name]


def test_a_cone_needs_the_chamfers_own_setback_and_a_round_edge():
    assert not verify._cone_made_by(OUTER_TOP, EDGES["ot"], (2.0, 2.0))
    line = ([6.0, -1.0, 10.0], [6.0, 0.0, 10.0], [6.0, 1.0, 10.0])
    assert not verify._cone_made_by(OUTER_TOP, line, (1.0, 1.0))


def chamfer(cones, edges=4):
    return SimpleNamespace(name="c", kind="chamfer", own_faces=[], own_cones=cones, radius_mm=1.0,
                           chamfer_mm2=None, chamfer_deg=45.0, edges=[None] * edges)


def sets(f, found):
    def body_edges(_design, _cli, _tmp, records):
        records.extend({"name": n, "start": s, "mid": m, "end": e} for n, (s, m, e) in EDGES.items())
    with mock.patch("sw2sc.fillets.body_edges", body_edges):
        got = verify._by_own_faces(None, None, None, f, [f], found)
    return [{n for _mid, n in s[0]} for s in got]


def picked(*names):
    return [(EDGES[n][1], n) for n in names], []


def test_the_set_that_makes_every_cone_is_offered():
    got = sets(chamfer([OUTER_TOP, OUTER_BOTTOM, BORE_TOP]), [picked("bt", "ob", "bb")])
    assert {"ot", "ob", "bt"} in got and got[-1] == {"bt", "ob", "bb"}


def test_cones_that_fit_no_edge_change_nothing():
    far = ([0.0, 0.0, 50.0], [0.0, 0.0, 1.0], 6.0, HALF)
    found = [picked("bb"), picked("ot", "ob")]
    assert sets(chamfer([far]), found) == [{"bb"}, {"ot", "ob"}]
