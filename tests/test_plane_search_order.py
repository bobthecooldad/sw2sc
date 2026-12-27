from itertools import product

import pytest

from sw2sc import verify
from sw2sc.features import Feature
from sw2sc.verify import _along_edges, _dead_end, _PlaneChoices, _plane_sets, _plane_source_rank, _Product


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
    assert list(_PlaneChoices(orders, False)) == list(product(*orders))
    assert list(_PlaneChoices(orders, True)) == list(_plane_sets(orders))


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


@pytest.mark.parametrize("guided", [False, True])
def test_frames_that_change_nothing_are_passed_over_together(guided):
    # Every set with the first sketch's first frame stops short, then every one with the second
    # sketch's first: far more sets than could be skipped one by one.
    sets = _PlaneChoices([(1, 0)] * 60, guided)
    tried = []
    for pc in sets:
        if pc[0] == 1:
            sets.skip_past(0)
        elif pc[1] == 1:
            sets.skip_past(1)
        else:
            tried.append(pc)
            if len(tried) == 2:
                break
    assert (0, 0) + (1,) * 58 in tried
    sets.skip_past(-1)
    assert next(sets, None) is None


def test_passing_over_keeps_the_order_of_the_rest():
    options = [range(2), range(3), range(2), range(2)]
    assert list(_Product(options)) == list(product(*options))
    dead = lambda pc: pc[1] == 1 or pc[:2] == (0, 0)
    sets = _Product(options)
    got = []
    for pc in sets:
        if dead(pc):
            sets.skip_past(1)
        else:
            got.append(pc)
    assert got == [pc for pc in product(*options) if not dead(pc)]


def test_a_dead_end_holds_whatever_is_chosen_after_it():
    stuck = [{"frames": [(0, 2), (1, 0)], "revolves": [(0, "a")], "arcs": [("arcs:A", None)]}]
    assert _dead_end(stuck, (2, 0, 5), {"arcs:Later": 1}, ("a", "z")) is stuck[0]
    assert _dead_end(stuck, (2, 0, 5), {"arcs:A": 1}, ("a", "z")) is None
    assert _dead_end(stuck, (2, 1, 5), {}, ("a", "z")) is None
    assert _dead_end(stuck, (2, 0, 5), {}, ("b", "z")) is None


def test_a_body_still_to_be_moved_is_not_held_to_the_parts_box():
    feats = [Feature("boss", "B1", 1, ""), Feature("move", "M", 2, ""), Feature("boss", "B2", 3, "")]
    assert [verify._moved_after(feats, f) for f in feats] == [True, False, False]


def test_whether_a_profile_closes_depends_on_how_it_is_drawn_alone():
    f = Feature("cut", "Cut1", 1, "")
    f.profile = "Sketch2"
    key = verify._profile_key(f, {"Cut1": ("positive", None)}, {})
    elsewhere = {"start:Cut1": 5.0, "flipside:Cut1": True, "drop:Cut0": ["c1"]}
    assert key == verify._profile_key(f, {"Cut1": ("negative", None)}, elsewhere)
    for way in ("drop:Cut1", "thin:Cut1", "outer:Cut1", "long:Sketch2", "profile_lines:Sketch2"):
        assert key != verify._profile_key(f, {}, {way: ["c1"]}), way
    assert verify._never_closes(f, {"errors": ["Sketch2 has no closed profiles: 2 ends of its curves touch no other curve"]})
    assert not verify._never_closes(f, {"errors": ["Sketch1 has no closed profiles: 2 ends of its curves touch no other curve"]})
    assert not verify._never_closes(f, {"errors": []}) and not verify._never_closes(f, None)


def test_a_region_solidcraft_knows_only_by_its_curves():
    from types import SimpleNamespace
    f = SimpleNamespace(regions=[[("a1", "inside")]])
    for message, want in (("unknown profile inside `a1`, right of `l1` in Sketch2", True), ("unknown profile left of `l1` in Sketch2", True),
                          ("unknown profile `l1` in Sketch2", False), ("through all needs a body to cut", False)):
        assert verify._sides_unknown(f, {"errors": [message]}) is want
        assert not verify._sides_unknown(SimpleNamespace(regions=None), {"errors": [message]})
    assert not verify._sides_unknown(f, None)


def test_a_reference_without_volume_stops_a_tree_that_makes_a_solid():
    f = lambda *kinds: [Feature(k, k, 0, "") for k in kinds]  # noqa: E731
    solid = {"features": [{"type": "import", "step": "#1=MANIFOLD_SOLID_BREP('',#2);"}]}
    sheet = {"features": [{"type": "import", "step": "#1=SHELL_BASED_SURFACE_MODEL('',(#2));"}]}
    why = verify._reference_has_no_volume
    for volume in (None, -0.0):
        assert "closed solid" in why(f("boss"), solid, {"volume": volume})
        assert why(f("boss", "deletebody"), solid, {"volume": volume})
        assert "surfaces without a volume" in why(f("revolve"), sheet, {"volume": volume})
        assert why(f("boss", "deletebody"), sheet, {"volume": volume}) is None
        assert why(f("import", "sketch"), solid, {"volume": volume}) is None
    assert why(f("boss"), solid, {"volume": 5.0}) is None


@pytest.mark.parametrize("later", ["cut", "chamfer", "fillet", "sheetfold"])
def test_the_second_pass_admits_a_build_a_later_round_or_chamfer_can_trim(later):
    feats = [Feature("cut", "First", 0, ""), Feature(later, "Later", 1, "")]
    assert verify._can_trim_after(feats, feats[0])
    assert not verify._can_trim_after(feats, feats[1])
