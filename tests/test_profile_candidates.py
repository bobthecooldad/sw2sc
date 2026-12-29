import json
import os

import pytest

from sw2sc.features import Feature, Sketch
from sw2sc.profile_candidates import (nested_loop_drops, overlapping_circle_drops,
                                     recoverable_profile_lines, revolve_closures, supported_circle_drop)


def rectangles():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0, 0), 2: (4, 0), 3: (4, 4), 4: (0, 4),
                 5: (6, 0), 6: (8, 0), 7: (8, 2), 8: (6, 2)}
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7), (7, 8), (8, 5)]
    return sk


def test_recovers_only_an_isolated_partly_drawn_cycle():
    sk = rectangles()
    sk.construction.update((5, 7))
    assert recoverable_profile_lines(sk) == [5, 7]
    assert sk.construction == {5, 7}
    sk.construction.add(6)
    assert recoverable_profile_lines(sk) == []


def test_branches_and_construction_diagonals_do_not_become_profiles():
    sk = rectangles()
    sk.lines.append((1, 3))
    sk.construction.add(8)
    assert recoverable_profile_lines(sk) == []
    sk.lines.append((5, 7))
    sk.construction.update((5, 7, 9))
    assert recoverable_profile_lines(sk) == []


def test_nested_rectangles_offer_each_boundary_and_disjoint_ones_do_not():
    sk = rectangles()
    assert nested_loop_drops(sk) == []
    sk.points.update({5: (1, 1), 6: (3, 1), 7: (3, 3), 8: (1, 3)})
    assert nested_loop_drops(sk) == [["l5", "l6", "l7", "l8"], ["l1", "l2", "l3", "l4"]]


def test_revolve_closes_only_a_unique_path_on_one_side_of_the_axis():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0, 0), 2: (0, 3), 3: (2, 0), 4: (2, 3), 5: (1, 1)}
    sk.lines = [(1, 2), (1, 3), (3, 4), (4, 2)]
    sk.construction = {0}
    assert revolve_closures(sk) == [(0, "y", ["l2", "l3", "l4", "l1"])]
    sk.lines.extend([(1, 5), (5, 2)])
    assert revolve_closures(sk) == []


def crossing_disk():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0, 0), 2: (.015, -.008), 3: (.024, -.008),
                 4: (.024, .008), 5: (.015, .008)}
    sk.lines = [(2, 3), (3, 4), (4, 5), (5, 2)]
    sk.circles = [(1, .020)]
    return sk


def test_crossing_disk_needs_unique_curved_reference_support():
    sk = crossing_disk()
    frame = (((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0))
    # Points on a radius-20 circular arc, on another plane of the same cylinder.
    arc = ([20, 0, 7], [0, 20, 7], [2**.5 * 10, 2**.5 * 10, 7])
    assert overlapping_circle_drops(sk) == [(0, ["l1", "l2", "l3", "l4"])]
    assert supported_circle_drop(sk, frame, [arc]) == ["l1", "l2", "l3", "l4"]
    assert supported_circle_drop(sk, frame, []) is None
    assert supported_circle_drop(sk, frame, [([20, 0, 7], [0, 20, 7], [10, 10, 7])]) is None
    assert supported_circle_drop(sk, frame, [([20, 0, 7], [0, 20, 8], [2**.5 * 10, 2**.5 * 10, 7])]) is None
    assert supported_circle_drop(sk, (frame[0], (.001, 0, 0)), [arc]) is None


def test_containment_tangency_and_construction_do_not_create_crossing_candidates():
    sk = crossing_disk()
    sk.points.update({2: (-.005, -.005), 3: (.005, -.005), 4: (.005, .005), 5: (-.005, .005)})
    assert overlapping_circle_drops(sk) == []
    sk.points.update({2: (.020, -.005), 3: (.025, -.005), 4: (.025, .005), 5: (.020, .005)})
    assert overlapping_circle_drops(sk) == []
    sk = crossing_disk()
    sk.construction_circles.add(0)
    assert overlapping_circle_drops(sk) == []


def test_single_plane_crossing_loads_reference_edges_for_search(monkeypatch, tmp_path):
    from sw2sc import verify

    sk = crossing_disk()
    sk.planes = [(((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0), "test")]
    profile = Feature("sketch", "Profile", 0, "test", sketch=sk)
    edges = [([20, 0, 7], [0, 20, 7], [2**.5 * 10, 2**.5 * 10, 7])]
    loaded = []
    def reference_edges(*args):
        loaded.append(args)
        return edges
    def sequential(name, feats, choices, planes, constraints, cli, tmp, ref, reach, ref_edges=None):
        assert ref_edges == edges
        yield {"features": []}
    monkeypatch.setattr(verify, "_reference_edges", reference_edges)
    monkeypatch.setattr(verify, "_sequential", sequential)
    monkeypatch.setattr(verify, "_judge", lambda *args: True)
    monkeypatch.setattr(verify, "same_shape", lambda *args: True)
    result = verify._search("Probe", [profile], [], [], [profile], ["positive"], [],
                            str(tmp_path / "design.json"), "cli", {}, False, "reference")
    assert result == {"features": []}
    assert len(loaded) == 1


@pytest.mark.skipif(not os.environ.get("SOLIDCRAFT_CLI"), reason="SolidCraft CLI is not configured")
def test_crossing_disk_preference_rebuilds_the_reference_shape(tmp_path):
    from sw2sc import design, verify

    sk = crossing_disk()
    sk.planes = [(((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0), "test")]
    profile = Feature("sketch", "Profile", 0, "test", sketch=sk)
    boss = Feature("boss", "Body", 1, "test", depth_mm=10, profile="Profile")
    reference = design.design("Reference", [profile, boss], {}, {}, False, {"drop:Body": ["l1", "l2", "l3", "l4"]})
    reference_path = tmp_path / "reference.solidcraft"
    reference_path.write_text(json.dumps(reference), encoding="utf8")
    cli = os.environ["SOLIDCRAFT_CLI"]
    edges = verify._reference_edges(cli, str(reference_path))
    drop = supported_circle_drop(sk, sk.planes[0][:2], edges)
    assert drop == ["l1", "l2", "l3", "l4"]
    chosen = design.design("Chosen", [profile, boss], {}, {}, False, {"drop:Body": drop})
    default = design.design("Default", [profile, boss], {}, {}, False)
    paths = [tmp_path / (name + ".solidcraft") for name in ("chosen", "default")]
    for path, doc in zip(paths, (chosen, default)):
        path.write_text(json.dumps(doc), encoding="utf8")
    assert verify.same_shape(cli, str(reference_path), str(paths[0]))
    assert not verify.same_shape(cli, str(reference_path), str(paths[1]))


def test_closed_circle_requires_length_and_antipodal_reference_points():
    import math
    sk = crossing_disk()
    frame = (((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0))
    a, mid = [20, 0, 7], [-20, 0, 7]
    length = 40 * math.pi
    assert supported_circle_drop(sk, frame, [(a, a, mid, length)]) == ["l1", "l2", "l3", "l4"]
    assert supported_circle_drop(sk, frame, [(a, a, mid)]) is None
    assert supported_circle_drop(sk, frame, [(a, a, mid, length + 0.1)]) is None
    assert supported_circle_drop(sk, frame, [(a, a, [0, 20, 7], length)]) is None
    assert supported_circle_drop(sk, frame, [(a, a, [-20, 0, 8], length)]) is None
    assert supported_circle_drop(sk, frame, [(a, a, a, length)]) is None
    assert supported_circle_drop(sk, frame, [(a, a, [float("nan"), 0, 7], length)]) is None

def test_multiple_crossing_circles_remain_ambiguous():
    import math
    sk = crossing_disk()
    sk.points[6] = (0.001, 0)
    sk.circles.append((6, 0.020))
    frame = (((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0))
    rims = [([20, 0, 7], [20, 0, 7], [-20, 0, 7], 40 * math.pi),
            ([21, 0, 7], [21, 0, 7], [-19, 0, 7], 40 * math.pi)]
    assert supported_circle_drop(sk, frame, rims) is None


def test_a_construction_line_running_on_from_an_open_chain_may_be_its_last_side():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0, 0), 2: (4, 0), 3: (16, 13), 4: (53, 16), 5: (48, 13)}
    sk.lines = [(1, 2), (2, 3), (3, 4)]
    sk.construction.add(2)
    assert recoverable_profile_lines(sk) == [2]
    # two construction lines at that end: which one is the side isn't known
    sk.lines.append((3, 5))
    sk.construction.add(3)
    assert recoverable_profile_lines(sk) == []


def test_a_cut_recorded_before_its_sketch_takes_the_sketch_keywords_names():
    from sw2sc.features import _own_later_sketches
    old, own = Sketch("Old", 0), Sketch("Own", 0)
    own.points = {1: (0, 0)}
    feats = [Feature("sketch", "Old", 0, "", fid=1, sketch=old), Feature("cut", "Cut", 1, "", profile="Old", fid=2),
             Feature("sketch", "Own", 2, "", fid=3, sketch=own)]
    _own_later_sketches(feats, '<Cut id="2" Name="Cut" DissectableChildren="3">')
    assert [f.name for f in feats] == ["Old", "Own", "Cut"] and feats[2].profile == "Own"


def test_an_extrude_uses_its_named_earlier_sketch_across_a_picture_sketch():
    from sw2sc.features import _own_later_sketches
    own, intervening = Sketch("Profile", 0), Sketch("Intervening", 0)
    own.points = {1: (0, 0)}
    intervening.points = {1: (1, 1)}
    feats = [Feature("sketch", "Profile", 0, "", fid=1, sketch=own),
             Feature("sketch", "Intervening", 1, "", fid=2, sketch=intervening),
             Feature("boss", "Boss", 2, "", profile="Intervening", fid=3)]
    _own_later_sketches(feats, '<Extrusion id="3" Name="Boss" DissectableChildren="1">')
    assert [f.name for f in feats] == ["Profile", "Intervening", "Boss"]
    assert feats[-1].profile == "Profile"


def test_ambiguous_children_do_not_override_the_existing_profile():
    from sw2sc.features import _own_later_sketches
    own = Sketch("Profile", 0)
    own.points = {1: (0, 0)}
    feats = [Feature("sketch", "Profile", 0, "", fid=1, sketch=own),
             Feature("boss", "Boss", 1, "", profile="Original", fid=2)]
    _own_later_sketches(feats, '<Extrusion id="2" Name="Boss" DissectableChildren="1,3">')
    assert feats[-1].profile == "Original"
