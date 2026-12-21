"""Synthetic sheet geometry and record selections for the rebuild search."""
from unittest.mock import patch

from sw2sc import features, sheetsearch, verify


def feature(kind, name, **kwargs):
    return features.Feature(kind, name, 0, "", **kwargs)


def sketch(name, closed=True):
    sk = features.Sketch(name, 0)
    sk.add_plane((features.FRONT, (0, 0, 0)), "synthetic")
    sk.points.update({1: (0, 0), 2: (.01, 0), 3: (.01, .01), 4: (0, .01)})
    sk.lines = [(1, 2), (2, 3), (3, 4)] + ([(4, 1)] if closed else [])
    return sk


def edge(name, a, b):
    import math
    return {"name": name, "start": a, "end": b, "mid": [(x+y)/2 for x, y in zip(a, b)],
            "length": math.dist(a, b)}


def test_base_candidates_and_rule_override_are_persisted():
    sk = feature("sketch", "Profile", sketch=sketch("Profile"))
    rule = feature("sheetrule", "Rule", thin_mm=2, alt_thin_mm=3, radius_mm=1)
    base = feature("sheetbase", "Plate", profile="Profile", depth_mm=10)
    feats = [sk, base, rule]
    opts = list(sheetsearch.candidates(base, feats, {}, {}, "", "", lambda _: None))
    assert len(opts) == 8
    assert any(p.get("thickness:Rule") == 3 for p, _ in opts)
    design = features.design("Part", feats, {}, {}, False, {"sheet:Plate": [True, "all"], "thickness:Rule": 3})
    assert design["sheet"]["rules"][0]["thickness"] == "3"
    assert next(g for g in design["features"] if g["name"] == "Plate")["flip"]


def test_open_contour_and_fold_have_bounded_plane_choices():
    sk = sketch("Open", False)
    sk.add_plane((features.FRONT, (0, 0, .01)), "synthetic offset")
    sf = feature("sketch", "Open", sketch=sk)
    base = feature("sheetbase", "Contour", profile="Open", depth_mm=10)
    fold = feature("sheetfold", "Fold", profile="Open", angle_deg=90)
    opts = list(sheetsearch.candidates(base, [sf, base], {}, {}, "", "", lambda _: None))
    assert len(opts) == 12 and {p["sheet:Contour"][0] for p, _ in opts} == {
        "symmetric", "positive", "negative", "symmetric_each"}
    opts = list(sheetsearch.candidates(fold, [sf, fold], {}, {"Open": 1}, "", "", lambda _: None))
    assert len(opts) == 32 and opts[0][1] == {"Open": 1} and opts[-1][1] == {"Open": 0}


def test_named_flange_edges_use_recorded_side_and_width():
    base = feature("sheetbase", "Plate", fid=12)
    flange = feature("sheetedge", "Flange", edges=[(("side", 12, 0), ("end", 12, 0))],
                     hole={"edge_at": "closing", "edge_lengths": [10]})
    edges = [edge("F2:bottom|F2:far", [0, 0, 0], [10, 0, 0]),
             edge("F2:bottom|F2:near", [0, 0, 0], [20, 0, 0]),
             edge("F2:top|F2:far", [0, 0, 2], [10, 0, 2]),
             edge("F3:bottom|F3:far", [0, 0, 0], [10, 0, 0])]
    prefix = {"features": [{"id": 2, "name": "Plate", "type": "sheet_base"}]}
    sets = sheetsearch.edge_sets(flange, [base, flange], prefix, edges, [])
    assert [[e[1] for e in s] for s in sets] == [["F2:bottom|F2:far"], ["F2:top|F2:far"]]
    flange.hole["profile_widths"] = [6]
    opts = list(sheetsearch._flange_options(flange, sets[:1], edges))
    assert any(p["edgeopt:Flange"][2] == [[2.0, 2.0]] for p in opts)


def test_corner_and_close_use_only_geometrically_eligible_edges():
    prefix = {"features": [{"id": 2, "type": "sheet_base"}, {"id": 3, "type": "sheet_flange"}]}
    edges = [edge("F2:far|F2:side:l1", [0, 0, 0], [0, 0, 2]),
             edge("F3:far|F3:side:l1", [0, 0, 0], [0, 0, 2]),
             edge("F2:far|F2:side:l2", [0, 0, 0], [0, 0, 5])]
    sets = sheetsearch.corner_sets(edges, prefix, 2)
    assert len(sets[0]) == 2
    assert all(e[1] != edges[2]["name"] for s in sets for e in s)
    bends = [edge("F2:bend.inner:l1|F2:top:l1", [0, 0, 0], [5, 0, 0]),
             edge("F3:bend.inner:l1|F3:bottom:l1", [0, 0, 0], [0, 5, 0]),
             edge("F4:bend.inner:l1|F4:top:l1", [0, 0, 0], [5, 0, 0]),
             edge("F5:bend.inner:l1|F5:top:l1", [100, 0, 0], [100, 5, 0])]
    pairs = sheetsearch.close_pairs(bends, 2, 1)
    assert len(pairs) == 2
    assert all(bends[3]["name"] not in p for p in pairs)


def test_convert_uses_flat_sharp_edges_and_thicken_uses_distinct_bodies():
    faces = [{"name": "A", "point": [0, 0, 0], "plane_normal": [0, 0, 1], "area": 100},
             {"name": "B", "point": [0, 0, 0], "plane_normal": [1, 0, 0], "area": 10},
             {"name": "C", "point": [0, 0, 0], "plane_normal": [0, 0, 1], "area": 5}]
    edges = [edge("A|B", [0, 0, 0], [0, 5, 0]), edge("A|C", [0, 0, 0], [5, 0, 0])]
    opts = list(sheetsearch.convert_options(edges, faces))
    assert opts[0] == {"recognize": True}
    assert opts[1]["bends"] == [[0, 2.5, 0]]
    f = feature("thicken", "Thicken")
    opts = list(sheetsearch.candidates(f, [f], {}, {}, "", "", lambda _: {"bodies": ["A", "B"]}))
    assert len(opts) == 4
    assert all(p["thicken:Thicken"]["target"] != p["thicken:Thicken"]["tool"] for p, _ in opts)


def test_search_evaluates_sheet_prefix_and_keeps_only_successful_choices():
    sk = feature("sketch", "Profile", sketch=sketch("Profile"))
    base = feature("sheetbase", "Plate", profile="Profile", depth_mm=10)
    rule = feature("sheetrule", "Rule", thin_mm=2, alt_thin_mm=3, radius_mm=1)
    calls = []
    def evaluate(_cli, d, _tmp):
        calls.append(d)
        plate = next(g for g in d["features"] if g["name"] == "Plate")
        good = plate["flip"] and d["sheet"]["rules"][0]["thickness"] == "3"
        return {"errors": [] if good else ["invalid"], "volume": 30 if good else 0,
                "area": 20, "lo": [0, 0, 0], "hi": [10, 10, 3]}
    with patch.object(verify, "_evaluate_design", side_effect=evaluate):
        designs = list(verify._sequential("Part", [sk, base, rule], {}, {}, False, "", ""))
    assert len(designs) == 1 and len(calls) == 8
    assert designs[0]["sheet"]["rules"][0]["thickness"] == "3"
    assert next(g for g in designs[0]["features"] if g["name"] == "Plate")["flip"]


def test_fold_plane_selection_survives_later_prefixes():
    plate = feature("sketch", "Profile", sketch=sketch("Profile"))
    fold_sk = sketch("BendLine", False)
    fold_sk.lines = [(1, 2)]
    fold_sk.add_plane((features.FRONT, (0, 0, .01)), "synthetic offset")
    line = feature("sketch", "BendLine", sketch=fold_sk)
    base = feature("sheetbase", "Plate", profile="Profile", depth_mm=10)
    fold = feature("sheetfold", "Fold", profile="BendLine", angle_deg=90)
    rule = feature("sheetrule", "Rule", thin_mm=2, radius_mm=1)
    def evaluate(_cli, d, _tmp):
        bend = next((g for g in d["features"] if g["name"] == "Fold"), None)
        good = not bend or (bend["a"][2] == 10 and bend["position"] == "start")
        return {"errors": [] if good else ["invalid"], "volume": 100 if good else 0,
                "area": 50, "lo": [0, 0, 0], "hi": [10, 10, 10]}
    with patch.object(verify, "_evaluate_design", side_effect=evaluate):
        designs = list(verify._sequential("Part", [plate, base, line, fold, rule], {}, {}, False, "", ""))
    assert len(designs) == 1
    bend = next(g for g in designs[0]["features"] if g["name"] == "Fold")
    assert bend["a"][2] == 10 and bend["position"] == "start"


def test_height_is_measured_from_two_successful_prefixes():
    flange = feature("sheetedge", "Flange")
    def evaluate(p):
        height = p["edgeh:Flange"]
        return {"errors": [], "lo": [0, 0, -height], "hi": [10, 10, 2]}
    ref = {"lo": [0, 0, -7], "hi": [10, 10, 2]}
    opts = list(sheetsearch._height_options(flange, {"Flange": []}, evaluate, ref))
    assert opts == [{"Flange": [], "edgeh:Flange": 7.0}]


def test_rip_lines_project_only_to_a_face_with_both_ends_on_its_rim():
    prefix = {"features": [{"type": "sketch", "name": "Rip", "plane": {"type": "custom", "plane": {
        "origin": [0, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}, "sketch": {
        "points": [{"pos": [0, 0]}, {"pos": [10, 0]}],
        "curves": [{"type": "line", "a": 0, "b": 1}]}}]}
    faces = [{"name": "Face", "plane_normal": [0, 0, 1], "point": [0, 0, 3]},
             {"name": "Other", "plane_normal": [0, 0, 1], "point": [0, 0, 5]}]
    edges = [edge("Face|Side", [0, 0, 3], [10, 0, 3]),
             edge("Other|Side", [0, 0, 5], [5, 0, 5])]
    assert sheetsearch.rip_faces(prefix, edges, faces, ["Rip"]) == [["Rip", [[5, 0, 3]]]]


def test_converted_edges_require_a_thickness_strip_and_a_flat_sheet_face():
    faces = [{"name": "Strip", "plane_normal": [1, 0, 0], "area": 20},
             {"name": "Panel", "plane_normal": [0, 0, 1], "area": 100},
             {"name": "Slant", "plane_normal": [.5, 0, .5], "area": 20}]
    edges = [edge("Strip|Panel", [0, 0, 0], [0, 10, 0]),
             edge("Strip|Slant", [0, 0, 0], [0, 10, 0])]
    sets = sheetsearch._converted_edges(edges, faces, 2, [10], 1)
    assert [[p[1] for p in s] for s in sets] == [["Strip|Panel"]]
