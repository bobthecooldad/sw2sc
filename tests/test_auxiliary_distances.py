"""Source-backed proof of distances that only move auxiliary sketch points."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "plugin/tools"))
import source_freedom  # noqa: E402


def sketch():
    return {
        "points": [[1, 0.0, 0.0], [2, .02, 0.0], [3, .02, .01], [4, .03, .01], [5, .03, 0.0]],
        "raw_points": [2, 3], "record_lines": [[2, 3, False, True]],
        "record_rounds": [[4, 5, True]], "lines": [[2, 3]], "construction": [0],
        "arcs": [], "arc_construction": [], "circles": [[4, .01]], "construction_circles": [],
        "relations": [(9, [[("point", 1), ("arc", 0)]])],
        "dims": [("D1", "sgPntPntDist", .01, [("sgPointHandle", 0), ("sgPointHandle", 1)])],
    }


def test_a_construction_distance_can_change_with_the_profile_fixed():
    assert source_freedom.auxiliary_distance(sketch(), "D1") == (2, 3)


def test_relation_line_handles_use_the_sketch_curve_mapping():
    s = dict(sketch(), lines=[[2, 3], [3, 4]], construction=[0, 1],
             record_lines=[[3, 4, False, True], [2, 3, False, True]],
             curve_of=[["line", 1, "l1"], ["line", 2, "l2"]])
    eq = source_freedom.Equations(s)
    assert eq.names("line", 1) == (source_freedom.LINES, (2, 3, False, True))
    assert eq.names("line", 2) == (source_freedom.LINES, (3, 4, False, True))
    assert eq.names("sgLineHandle", 1) == (source_freedom.LINES, (2, 3, False, True))


def test_profile_points_fixed_points_and_locked_distances_are_rejected():
    for changes in (
        {"record_lines": [[2, 3, True, True]]},
        {"construction": []},
        {"arcs": [[2, 3, 4]]},
        {"fixed_points": [3]},
        {"relations": [(17, [[("point", 1)]])]},
        {"dims": sketch()["dims"] + [("D2", "sgPntPntDist", .01,
                                     [("sgPointHandle", 0), ("sgPointHandle", 1)])]},
    ):
        assert source_freedom.auxiliary_distance(dict(sketch(), **changes), "D1") is None


def test_an_inner_circle_is_internal_only_when_both_adjacent_regions_are_selected():
    s = dict(sketch(), points=[[1, 0., 0.], [2, .01, .01], [3, .03, .01], [4, .03, 0.]],
             lines=[], construction=[], arcs=[], circles=[[2, .005], [2, .02]], construction_circles=[],
             curve_of=[["arc", 0, "c1"], ["arc", 1, "c2"]],
             dims=[("D1", "sgCircleDim", .01, [("sgArcHandle", 0)])])
    selected = {"regions": [[ ["c2", "inside"] ], [ ["c1", "inside"] ]]}
    assert source_freedom.internal_circle(s, "D1", selected) == ("c1", "c2")
    assert source_freedom.internal_circle(s, "D1", {"regions": selected["regions"][:1]}) is None
    assert source_freedom.internal_circle(dict(s, lines=[[2, 3]]), "D1", selected) is None
    assert source_freedom.internal_circle(dict(s, circles=[[2, .005], [3, .02]]), "D1", selected) is None

def test_relation_numbering_uses_records_only_when_all_relations_support_it():
    s = {
        "points": [[1, 0., 0.], [2, .01, 0.], [3, 0., .01], [4, 0., .02]],
        "raw_points": [1, 2, 3, 4],
        "record_lines": [[1, 2, False, True], [3, 4, False, True]],
        "record_rounds": [],
        "lines": [[1, 2], [3, 4]], "construction": [0, 1],
        "arcs": [], "curve_of": [["line", 0, "l2"], ["line", 1, "l1"]],
        "relations": [[4, [[["line", 0]]]]],
    }
    assert isinstance(source_freedom.relation_equations(s), source_freedom.RecordRelations)
    # An unsupported relation cannot establish the numbering.
    assert type(source_freedom.relation_equations(dict(s, relations=s["relations"] + [[99, [[["line", 0]]]]]))) is source_freedom.Equations
    # Where both readings agree, the existing mapping remains in use.
    assert type(source_freedom.relation_equations(dict(s, curve_of=[]))) is source_freedom.Equations
