"""Sketch planes, arc sweeps and up-to-next ends ordered by the edges of the part's own solid."""
import math
from types import SimpleNamespace

import pytest

from sw2sc import features, verify

FRONT = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.0), "")


def half_round():
    """A 20 x 20 mm window with a half-round of 5 mm radius in the middle of its right side."""
    sk = features.Sketch("synthetic", 0)
    sk.points = {1: (0.0, -0.005), 7: (0.02, -0.005), 2: (0.02, 0.0), 3: (0.02, 0.01), 8: (0.02, 0.015),
                 4: (0.0, 0.015), 5: (0.02, 0.005), 6: (0.5, 0.5)}
    sk.lines = [(1, 7), (7, 2), (3, 8), (8, 4), (4, 1)]
    sk.arcs = [(2, 3, 5)]
    return sk


def rim(side, height):
    return ((20.0, 0.0, height), (20.0, 10.0, height), (20.0 + side * 5.0, 5.0, height), 5 * math.pi)


def test_drawn_points_leave_out_arc_centres_and_relation_points():
    sk = half_round()
    assert verify._drawn_points(sk) == [sk.points[p] for p in (1, 7, 2, 3, 8, 4)]
    sk.construction = {1, 2}
    sk.arcs = []
    sk.circles = [(5, 0.001)]
    assert verify._drawn_points(sk) == [sk.points[p] for p in (1, 7, 8, 4, 5)]


def test_drawn_points_of_a_sketch_without_curves_are_all_its_points():
    sk = features.Sketch("holes", 0)
    sk.points = {1: (0.0, 0.0), 2: (0.01, 0.0)}
    assert verify._drawn_points(sk) == [(0.0, 0.0), (0.01, 0.0)]


@pytest.mark.parametrize("side", [1, -1])
def test_a_half_round_goes_the_way_the_parts_edge_does(side):
    sk = half_round()
    a, _b = features._arc_ends(sk, *sk.arcs[0], 0)
    drawn = 1 if a == 2 else -1          # anticlockwise from the lower end bulges to +x
    turned = verify._turned_arcs(sk, FRONT, [0], [rim(side, -3.0)])
    assert turned == ([] if side == drawn else [0])


def test_a_half_round_with_edges_both_ways_or_none_keeps_its_way():
    sk = half_round()
    assert verify._turned_arcs(sk, FRONT, [0], []) == []
    assert verify._turned_arcs(sk, FRONT, [0], [rim(1, 0.0), rim(-1, 0.0)]) == []
    slanted = ((20.0, 0.0, 0.0), (20.0, 10.0, 0.0), (15.0, 5.0, 1.0), 16.0)
    assert verify._turned_arcs(sk, FRONT, [0], [slanted]) == []


def test_shown_sweeps_are_tried_first():
    f = SimpleNamespace(name="profile", sketch=half_round())
    shown = {"sweeps:profile": frozenset([0])}
    assert verify._sweep_options([f], shown) == [shown, {}]


def test_outline_is_found_at_the_height_the_part_has_it():
    sk = half_round()
    line = ((0.0, -5.0, -3.4), (20.0, -5.0, -3.4), (10.0, -5.0, -3.4), 20.0)
    edges = [line, rim(1, -3.4)]
    assert verify._outline_on_edges(sk, FRONT, -3.4, edges) == pytest.approx(20 + 2 * math.hypot(5, 5))
    assert verify._outline_on_edges(sk, FRONT, -1.2, edges) == 0
    assert verify._outline_on_edges(sk, FRONT, 3.4, edges) == 0
