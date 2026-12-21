from itertools import product

from sw2sc.verify import _along_edges, _plane_choices, _plane_sets, _plane_source_rank


def test_single_and_paired_frame_changes_precede_cartesian_search():
    orders = [[2, 0], [1, 0], [3, 2, 0]]
    candidates = list(_plane_sets(orders))
    assert candidates[:6] == [(2, 1, 3), (2, 1, 2), (2, 1, 0),
                              (2, 0, 3), (0, 1, 3), (2, 0, 2)]
    assert len(candidates) == len(set(candidates))
    assert set(candidates) == set(product(*orders))


def test_empty_frame_orders():
    assert list(_plane_sets([])) == [()]
    assert list(_plane_sets([[0], []])) == []


def test_sketch_owned_reference_wins_a_tie():
    assert _plane_source_rank("plane reference after it: face") < _plane_source_rank("plane reference before it: face")
    assert _plane_source_rank("rotation in the plane reference") == 0


def test_ordinary_parts_keep_cartesian_plane_order():
    orders = [[2, 0], [1, 0], [3, 2]]
    assert list(_plane_choices(orders, False)) == list(product(*orders))
    assert list(_plane_choices(orders, True)) == list(_plane_sets(orders))


def test_reference_edges_rank_matching_sketch_frame_first():
    from sw2sc.features import Sketch
    sk = Sketch("test", 0)
    sk.points.update({1: (0., 0.), 2: (0.01, 0.)})
    sk.lines.append((1, 2))
    axes = ((1., 0., 0.), (0., 1., 0.), (0., 0., 1.))
    matching = (axes, (0., 0., 0.), "test")
    shifted = (axes, (0., 0.01, 0.), "test")
    edges = [([0., 0., 0.], [10., 0., 0.], [5., 0., 0.])]
    assert _along_edges(sk, matching, edges) == 10.
    assert _along_edges(sk, shifted, edges) == 0.
    sk.construction.add(0)
    assert _along_edges(sk, matching, edges) == 0.
