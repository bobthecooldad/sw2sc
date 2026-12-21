"""Synthetic geometry and records shared by the design writer and edge solver."""
from unittest.mock import patch

from sw2sc import features, fillets
from sw2sc.design import sketch_feature


def sketch():
    sk = features.Sketch("Sketch", 0)
    sk.add_plane((features.FRONT, (0.0, 0.0, 0.0)), "synthetic")
    return sk


def test_ellipse_and_conic_are_written_in_model_units():
    sk = sketch()
    sk.points.update({2: (0.0, 0.0), 3: (0.004, 0.0), 4: (0.001, 0.002), 5: (0.003, 0.002)})
    sk.ellipses = [(2, 3, 0.002)]
    sk.conics = [(3, 5, 4, 0.4)]
    written = sketch_feature(sk, 1, False)["sketch"]
    curves = {c["id"]: c for c in written["curves"]}
    assert curves["e1"]["type"] == "ellipse"
    assert curves["e1"]["r"] == 2
    assert curves["n1"]["type"] == "conic"
    assert curves["n1"]["rho"] == 0.4
    assert written["counters"]["e"] == written["counters"]["n"] == 1
    assert written["points"][curves["e1"]["m"]]["pos"] == [4, 0]


def test_shifted_origin_does_not_fix_a_different_coincident_point():
    sk = sketch()
    sk.handle_shift = 1
    sk.points.update({1: (0.0, 0.0), 2: (0.0, 0.0), 3: (0.002, 0.0)})
    sk.lines = [(1, 3), (2, 3)]
    written = sketch_feature(sk, 1, False)["sketch"]
    first, second = written["curves"]
    assert written["points"][first["a"]]["id"] == "p1"
    assert second["a"] == 0
    assert written["points"][0]["fixed"] is True


def test_chamfer_faces_identify_the_edge_the_chamfer_cut():
    edge = "F2:side:l1|F2:top"
    design = {"features": [{"id": 2, "type": "extrude"},
                           {"id": 4, "type": "chamfer", "edge_names": [edge]}]}
    assert fillets._faces("F2:side:l1#[F2:top]|F2:top", design) == (
        ("blend", 4, edge), ("end", 2, "top"))
    assert fillets._faces("F2:top#[F2:side:l1]|F2:side:l1", design) == (
        ("blend", 4, edge), ("side", 2, "l1"))
    assert fillets._faces("F2:side:l2#[F2:top]|F2:top", design)[0] == ("side", 2, "l2")


def test_sheet_faces_follow_the_feature_type_and_cut_reference():
    design = {"features": [{"id": 2, "type": "sheet_flange"}, {"id": 3, "type": "cut"}]}
    assert fillets._faces("F2:top:F1:side:l1|F2:far:F1:side:l1", design) == (
        ("end", 2, "top"), ("side", 2, "far"))
    assert fillets._faces("F2:end0:l1#[F3:side:a1]|F3:top", design) == (
        ("side", 3, "a1"), ("end", 3, "top"))
    assert fillets._faces("F2:face:1|F2:face:2", design) == (
        ("side", 2, "face:1"), ("side", 2, "face:2"))


def test_empty_blend_is_suppressed_and_repeated_edges_are_written_once():
    f = features.Feature("fillet", "Round", 0, features.FILLET, radius_mm=1)
    d = features.design("Part", [f], {}, None, True, {"Round": []})
    assert d["features"][-1]["suppressed"] is True
    d = features.design("Part", [f], {}, None, True,
                        {"Round": [([0, 0, 0], "edge"), ([1, 0, 0], "edge")]})
    assert d["features"][-1]["suppressed"] is False
    assert d["features"][-1]["edge_names"] == ["edge"]


def test_candidates_exclude_seams_and_include_prior_chamfers():
    f = features.Feature("fillet", "Round", 0, features.FILLET)
    prefix = {"features": [{"id": 2, "name": "Boss", "type": "extrude"},
                           {"id": 3, "name": "Bevel", "type": "chamfer", "edge_names": ["edge"]}]}
    edges = [
        ((("side", 2, "l1"), ("side", 2, "l1")), [0, 0, 0], "seam"),
        ((("side", 2, "face:1"), ("side", 2, "face:2")), [0, 0, 0], "periodic"),
        ((("side", 2, "l1"), ("end", 2, "top")), [0, 0, 0], "sharp"),
    ]
    with patch.object(fillets, "body_edges", return_value=edges), patch.object(fillets, "solve", return_value=[]) as solve:
        fillets.candidates(prefix, f, [], "unused", "unused")
    assert [edge[2] for edge in solve.call_args.args[1]] == ["sharp"]
    assert solve.call_args.args[5] == {3: ["edge"]}
    assert solve.call_args.args[7] == edges


def test_sheet_contour_keeps_main_chain_and_extent_direction():
    sk = sketch()
    sk.points.update({1: (0, 0), 2: (0.01, 0), 3: (0.01, 0.01),
                      4: (0.1, 0), 5: (0.11, 0)})
    sk.lines = [(1, 2), (2, 3), (4, 5)]
    feats = [features.Feature("sketch", "Sketch", 0, "", sketch=sk),
             features.Feature("sheetbase", "Plate", 1, "", profile="Sketch", depth_mm=8)]
    result = features.design("Part", feats, {}, None, False, {"sheet:Plate": ["symmetric", "side2"]})
    plate = result["features"][-1]
    assert plate["type"] == "sheet_contour"
    assert plate["curves"] == ["l1", "l2"]
    assert float(plate["distance"]) == 4
    assert plate["symmetric"] and not plate["reverse"]
    assert plate["orientation"] == "side2" and plate["body_names"] == ["Plate"]


def test_sheet_fold_uses_the_written_sketch_plane():
    sk = sketch()
    sk.points.update({1: (0, 0), 2: (0.01, 0)})
    sk.lines = [(1, 2)]
    feats = [features.Feature("sketch", "Sketch", 0, "", sketch=sk),
             features.Feature("sheetfold", "Fold", 1, "", profile="Sketch", angle_deg=90)]
    result = features.design("Part", feats, {}, None, False, {"fold:Fold": ["centerline", "left", True]})
    fold = result["features"][-1]
    assert fold["a"] == [0, 0, 0] and fold["b"] == [10, 0, 0]
    assert fold["curve"] == "l1" and fold["stays"] == "left" and fold["flip"]


def test_flange_setbacks_can_differ_by_edge():
    f = features.Feature("sheetedge", "Flange", 0, "", depth_mm=10, angle_deg=90)
    picked = [([0, 0, 0], "first"), ([1, 0, 0], "second")]
    result = features.design("Part", [f], {}, None, False,
                             {"Flange": picked, "edgeopt:Flange": ["inside", True, [[1, 0], [0, 2]], "tear"]})
    a, b = result["features"]
    assert a["edge_names"] == ["first"] and a["start_setback"] == "1"
    assert b["edge_names"] == ["second"] and b["end_setback"] == "2"
    assert a["flip"] and b["bend_relief_shape"] == "tear"
    assert result["next_id"] == 3


def test_surface_thickening_writes_stitch_then_combine():
    f = features.Feature("thicken", "Thicken", 0, "")
    result = features.design("Part", [f], {}, None, False,
                             {"thicken:Thicken": {"target": "Base", "tool": "Surface", "op": "cut"}})
    stitch, combine = result["features"]
    assert stitch["type"] == "stitch" and stitch["bodies"] == ["Surface"]
    assert combine["type"] == "combine" and combine["target"] == "Base"
    assert combine["tools"] == ["Surface"] and not combine["keep_tools"]
    assert result["next_id"] == 3


def test_draft_on_a_selected_face_preserves_its_measured_angle():
    f = features.Feature("draft", "Draft", 0, "", draft_deg=6)
    pick = {"origin": [0, 0, 3], "normal": [0, 0, 1], "face": [2, 3, 4], "pull": [0, 0, 1]}
    result = features.design("Part", [f], {}, None, False, {"draft:Draft": pick})
    draft = result["features"][0]
    assert draft["faces"] == [[2, 3, 4]]
    assert draft["neutral"]["plane"]["origin"] == [0, 0, 3]
    assert draft["pull"] == [0, 0, 1] and draft["angle"] == "6 deg"
    assert not any(p["name"] == "Draft_D1" for p in result["params"])


def test_sheet_rule_uses_record_values_and_flange_gap():
    rule = features.Feature("sheetrule", "Rule", 0, "", rule={"thickness": 2, "bend_radius": 0, "k_factor": 0.4})
    flange = features.Feature("sheetedge", "Flange", 1, "", hole={"gap_mm": 0.2})
    result = features.design("Part", [rule, flange], {}, None, False, {"Flange": []})
    sheet = result["sheet"]
    assert sheet["active"] == "Rule"
    entry = sheet["rules"][0]
    assert float(entry["thickness"]) == 2 and float(entry["bend_radius"]) == 0.001
    assert float(entry["k_factor"]) == 0.4
    assert float(entry["gap"]) == 0.2 and entry["corner_relief_shape"] == "tear"
