import json
import math
from pathlib import Path
import sys

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "plugin/tools"
sys.path.insert(0, str(TOOLS))
import check_dimensions  # noqa: E402
import source_freedom  # noqa: E402
import tester_cases  # noqa: E402
from sw2sc import verify  # noqa: E402

CASES = tester_cases.cases()
CLI = verify.find_cli()


def test_there_are_right_models_and_every_kind_of_wrong_one():
    assert {c["fault"] for c in CASES.values()} == {None, "shape", "dimension", "structure"}


def test_a_model_that_was_not_checked_is_not_a_rejection():
    said = {"code": 1, "status": "unverified"}
    assert tester_cases.judge("shape", said) == ("not judged", False)
    assert tester_cases.judge(None, said) == ("refused", False)
    assert tester_cases.judge("shape", {"code": 1, "status": "geometry_mismatch"}) == ("rejected", True)
    assert tester_cases.judge("shape", {"code": 0, "status": "editable_verified"}) == ("accepted", False)
    assert tester_cases.judge(None, {"code": 0, "status": "editable_verified"}) == ("accepted", True)
    # a tester that crashes before a verdict passes neither kind
    assert not tester_cases.judge("shape", {"code": 1, "status": None})[1]
    assert not tester_cases.judge(None, {"code": 0, "status": None})[1]


def test_a_right_model_is_delivered_as_the_original():
    for name in ("good_plate", "good_two_bodies", "good_large_plate", "good_fillet", "good_pitch_circle", "good_small_hole",
                 "good_angle", "good_angle_kept_as_distance"):
        assert CASES[name]["original"] == CASES[name]["delivered"]


def test_every_source_dimension_is_expected_in_the_delivery():
    names = [d[0] for d in check_dimensions.source_dimensions(CASES["good_plate"]["source"])]
    params = [p["name"] for p in CASES["good_plate"]["delivered"]["params"]]
    assert sorted(names) == sorted(params)


def test_dimension_check_tries_a_small_edit_before_edge_sensitive_changes(monkeypatch):
    before = check_dimensions.fingerprint({"bodies": [{"volume_mm3": 10.0, "area_mm2": 12.0,
                                                         "center_of_mass": [0.0, 0.0, 0.0],
                                                         "bbox": {"min": [0, 0, 0], "max": [1, 1, 1]}}]})

    def evaluate(_cli, _path, changes):
        if abs(float(changes["Angle"].split()[0]) - 30.001) < 1e-9:
            return {"bodies": [{"volume_mm3": 10.1, "area_mm2": 12.1,
                                "center_of_mass": [0.0, 0.0, 0.0],
                                "bbox": {"min": [0, 0, 0], "max": [1, 1, 1]}}]}
        raise check_dimensions.common.CheckError("a downstream edge reference was lost")

    monkeypatch.setattr(check_dimensions.common, "evaluate", evaluate)
    outcome, _note = check_dimensions.try_change("cli", "design", "Angle", 30.0, "deg", before)
    assert outcome == "responds"


def test_an_angle_under_a_distance_class_is_told_by_its_lines():
    sketch = CASES["good_angle_kept_as_distance"]["source"][0]["sketch"]
    d3 = next(d for d in sketch["dims"] if d[0] == "D3")
    assert check_dimensions.angle_kept_as_distance(sketch, d3)
    # another value, or two parallel lines, is no angle
    assert not check_dimensions.angle_kept_as_distance(sketch, [*d3[:2], d3[2] + 1e-6, d3[3]])
    assert not check_dimensions.angle_kept_as_distance(sketch, [*d3[:3], [["sgLineHandle", 1], ["sgLineHandle", 3]]])


def test_a_dimension_the_profile_does_without_is_told_apart():
    def spare(name, **changes):
        return source_freedom.shapes_nothing({**sketch, **changes}, name)
    sketch = next(f for f in CASES["good_reference_circle"]["source"] if f["name"] == "Sketch2")["sketch"]
    assert [d[0] for d in sketch["dims"] if spare(d[0])] == ["D2"]
    # without the distance that places the hole, its place may hang on a relation that was not read
    assert not spare("D2", dims=[d for d in sketch["dims"] if d[0] != "D5"])
    # tied to the hole as well, the circle can't change
    tie = [9, [[["point", 1], ["arc", 1]]]]
    assert not spare("D2", relations=sketch["relations"] + [tie])
    # what can't be followed, or isn't so in the sketch, leaves the dimension suspect
    for bad in ([9, [[["point", 1], ["arc", 7]]]], [99, [[["point", 1]]]], [9, [[["point", 0], ["point", 1]]]]):
        assert not spare("D2", relations=sketch["relations"] + [bad])
    assert not spare("D2", raw_points=None)
    assert not spare("D2", problems=["unread"])
    # a circle that is no construction is a profile, and its size is held too
    assert not spare("D2", construction_circles=[])


def test_a_line_that_runs_into_its_arc_is_settled():
    # a line from the origin, 10 long and level, an arc of radius 5 that goes on from its end, whose own
    # end is level with its centre, and a loose construction line with a length
    sketch = {"points": [[1, 0, 0], [2, 0.01, 0], [3, 0.015, 0.005], [4, 0.01, 0.005], [5, 0.02, 0.02], [6, 0.03, 0.02]],
              "raw_points": [1, 2, 3, 4, 5, 6], "record_lines": [[1, 2, False, True], [5, 6, False, False]], "record_rounds": [[4, 2, False]],
              "lines": [[1, 2], [5, 6]], "construction": [1], "arcs": [[2, 3, 4]], "arc_construction": [], "circles": [], "construction_circles": [],
              "relations": [[4, [[["line", 0]]]], [6, [[["line", 0], ["arc", 0]]]], [4, [[["point", 2], ["point", 3]]]]],
              "dims": [["D1", "sgPntPntDist", 0.01, [["sgPointHandle", 0], ["sgPointHandle", 1]]],
                       ["D2", "sgCircleDim", 0.005, [["sgArcHandle", 0]]],
                       ["D3", "sgPntPntDist", 0.01, [["sgPointHandle", 4], ["sgPointHandle", 5]]]]}
    assert [d[0] for d in sketch["dims"] if source_freedom.shapes_nothing(sketch, d[0])] == ["D3"]
    assert not source_freedom.shapes_nothing(dict(sketch, relations=sketch["relations"][:1] + sketch["relations"][2:]), "D3")


def test_a_parameter_counts_as_used_through_another():
    design = {"params": [{"name": "D", "expr": "4"}, {"name": "R", "expr": "D / 2"}, {"name": "E", "expr": "4"}],
              "features": [{"type": "sketch", "sketch": {"constraints": [{"param": "R"}]}}]}
    assert check_dimensions.users(design) == {"D", "R"}


KEYWORDS = """<KW><Extrusion id="9" Name="Boss"><Dimension Name="D1">9</Dimension></Extrusion>
<Sketch id="1" Name="Origin &amp; edge" Dissectable="true"><Dimension Name="D1">1.83</Dimension><Dimension Name="D2">&lt;MOD-DIAM&gt;0.5</Dimension>
<Dimension Name="D3">45°</Dimension><Dimension Name="D4">4X R0.2</Dimension></Sketch>
<Sketch id="2" Name="Empty" Dissectable="true"/><Sketch id="3" Name="S" Dissectable="true"><Dimension Name="D1">2</Dimension></Sketch></KW>"""


def test_the_files_own_list_shows_what_the_reader_missed():
    listed = check_dimensions.listed_dimensions(KEYWORDS)
    assert listed == {"Origin___edge_D1": "1.83", "Origin___edge_D2": "<MOD-DIAM>0.5", "Origin___edge_D3": "45°",
                      "Origin___edge_D4": "4X R0.2", "S_D1": "2"}
    assert check_dimensions.listed_dimensions(None) is None
    # shown in inches, rounded; read in mm
    read = {"Origin___edge_D1": (46.355, "mm"), "Origin___edge_D2": (12.7, "mm"), "Origin___edge_D3": (45., "deg"),
            "Origin___edge_D4": (5.08, "mm"), "S_D1": (50.8, "mm")}

    def found(**other):
        rows = [(n, *v, "sketch", None) for n, v in {**read, **other}.items() if v]
        return {n: outcome for n, (outcome, _note) in check_dimensions.misread(rows, listed).items()}
    assert found() == {}
    assert found(Origin___edge_D1=(53.086, "mm")) == {"Origin___edge_D1": "outdated"}   # an earlier state
    assert found(S_D1=None) == {"S_D1": "unread"}
    assert found(Origin___edge_D4=(4 * 25.4, "mm")) == {"Origin___edge_D4": "outdated"}  # a count is no size


@pytest.mark.skipif(not CLI, reason="needs solidcraft-cli")
def test_a_dimension_the_reader_missed_fails_the_check(tmp_path):
    case = CASES["good_plate"]
    tester_cases.prepare(case, tmp_path, CLI)
    design = json.loads((tmp_path / "delivered.solidcraft").read_text(encoding="utf-8"))
    own = {n: f"{value:g}" for n, value, _unit, sketch, _dim in check_dimensions.source_dimensions(case["source"]) if sketch}
    assert own and check_dimensions.check(CLI, tmp_path, case["source"], design, listed=own)["status"] == "verified"
    result = check_dimensions.check(CLI, tmp_path, case["source"], design, listed=dict(own, Sketch9_D9="7"))
    assert result["status"] == "failed" and result["dimensions"]["Sketch9_D9"] == "unread"
    assert result["expected"] == len(result["dimensions"])


@pytest.mark.skipif(not CLI, reason="needs solidcraft-cli")
@pytest.mark.parametrize("name", [n for n, c in CASES.items() if c["fault"] != "shape"])
def test_dimension_check_judges_the_case(name, tmp_path):
    tester_cases.prepare(CASES[name], tmp_path, CLI)
    design = json.loads((tmp_path / "delivered.solidcraft").read_text(encoding="utf-8"))
    result = check_dimensions.check(CLI, tmp_path, CASES[name]["source"], design)
    assert result["status"] == ("verified" if CASES[name]["fault"] is None else "failed"), result


@pytest.mark.skipif(not CLI, reason="needs solidcraft-cli")
@pytest.mark.parametrize("name,dim,outcome", [("good_spaced_holes", "Sketch2_D2", "responds"), ("spare_spacing", "Sketch2_D2", "no_effect"),
                                              ("good_cut_away", "Sketch2_D1", "hidden"), ("cut_away_unlinked", "Cut_Extrude1_D1", "unlinked"),
                                              ("cut_away_wrong_value", "Sketch2_D1", "wrong_value"), ("spare_circle", "Sketch2_D2", "no_effect"),
                                              ("spare_circle_tie_unread", "Sketch2_D2", "no_effect"),
                                              ("good_reference_circle", "Sketch2_D2", "reference_only")])
def test_a_change_the_volume_does_not_show(name, dim, outcome, tmp_path):
    tester_cases.prepare(CASES[name], tmp_path, CLI)
    design = json.loads((tmp_path / "delivered.solidcraft").read_text(encoding="utf-8"))
    assert check_dimensions.check(CLI, tmp_path, CASES[name]["source"], design)["dimensions"][dim] == outcome


def test_where_a_circle_starts_is_no_corner():
    def step(start, x=5.0):
        points = [(x + 2 * math.cos(start), 2 * math.sin(start), 0.0), (0.0, 0.0, 0.0), (9.0, 0.0, 0.0), (x, 0.0, 0.0)]
        rows = [f"#{n}=CARTESIAN_POINT('',({p[0]!r},{p[1]!r},{p[2]!r}));" for n, p in enumerate(points, 1)]
        rows += [f"#1{n}=VERTEX_POINT('',#{n});" for n in (1, 2, 3)]
        rows += ["#20=AXIS2_PLACEMENT_3D('',#4,#8,#9);", "#21=CIRCLE('',#20,2.);", "#22=EDGE_CURVE('',#11,#11,#21,.T.);",
                 "#23=LINE('',#2,#7);", "#24=SURFACE_CURVE('',#23,(#30),.CURVE_3D.);", "#25=EDGE_CURVE('',#12,#13,#24,.T.);"]
        return check_dimensions.corners("\n".join(rows))
    assert sorted(step(0.0)) == [(0.0, 0.0, 0.0, 0.0), (5.0, 0.0, 0.0, 2.0), (9.0, 0.0, 0.0, 0.0)]
    assert not check_dimensions.outline_moved(step(0.0), step(1.0))
    assert check_dimensions.outline_moved(step(0.0), step(0.0, x=5.01))


def test_bodies_are_matched_by_place_not_by_order():
    import check_shape
    def body(name, x):
        return {"name": name, "bbox": {"min": [x, 0, 0], "max": [x + 1, 1, 1]}, "center_of_mass": [x + 0.5, 0.5, 0.5]}
    pairs = check_shape.pair_bodies([body("a", 0), body("b", 9)], [body("c", 9.1), body("d", 0)])
    assert sorted(pairs) == [("a", "d"), ("b", "c")]


def test_pictures_differ_by_moved_lines_but_not_by_smoothing():
    pytest.importorskip("PIL")
    from PIL import Image
    import check_shape

    def picture(column, shade=0):
        image = Image.new("RGB", (40, 40), "white")
        image.paste((shade,) * 3, (column, 5, column + 1, 35))
        return image

    def pixels(a, b):
        return check_shape.differing(a, b).histogram()[255]
    assert pixels(picture(10), picture(10)) == 0
    assert pixels(picture(10), picture(11)) == 0
    assert pixels(picture(10), picture(14)) > check_shape.SPECKS


@pytest.mark.skipif(not CLI, reason="needs solidcraft-cli")
@pytest.mark.parametrize("name", [n for n, c in CASES.items() if c["fault"] in (None, "shape")])
def test_shape_check_judges_the_case(name, tmp_path):
    pytest.importorskip("PIL")
    import check_shape
    import delivery_common
    tester_cases.prepare(CASES[name], tmp_path, CLI)
    design = delivery_common.read_design(tmp_path / "delivered.solidcraft")
    reference = delivery_common.import_design((tmp_path / "original.step").read_text(encoding="utf-8"))
    result = check_shape.check(CLI, tmp_path, design, reference)
    assert result["status"] == ("verified" if CASES[name]["fault"] is None else "failed"), result


def test_matched_bodies_are_drawn_under_one_name():
    # SolidCraft hatches a cut face by the body's name, so two names made one shape look different
    import check_shape
    body = lambda name, x: {"name": name, "bbox": {"min": [x, 0, 0], "max": [x + 5, 5, 5]}, "center_of_mass": [x + 2.5, 2.5, 2.5]}  # noqa: E731
    saved = {"features": [{"id": 1, "type": "import", "step": "x"}]}
    ours = [body("Boss-Extrude1", 0), body("Boss-Extrude2", 20)]
    named = check_shape.named_alike(saved, [body("a", 20), body("b", 0)], ours)
    assert named["features"][0]["body_names"] == ["Boss-Extrude2", "Boss-Extrude1"]
    assert "body_names" not in saved["features"][0]
    assert check_shape.named_alike(saved, [body("a", 20)], ours) is saved     # a body is missing: nothing to match


def test_a_saved_design_keeps_its_imported_solid(tmp_path):
    import delivery_common
    import zipfile
    saved = tmp_path / "saved.solidcraft"
    with zipfile.ZipFile(saved, "w") as archive:
        archive.writestr("blobs/a.step", "ISO-10303-21;")
        archive.writestr("document.json", json.dumps({"features": [{"type": "import", "step_blob": "blobs/a.step"}, {"type": "box"}]}))
    assert delivery_common.read_design(saved)["features"] == [{"type": "import", "step": "ISO-10303-21;"}, {"type": "box"}]


def test_isolated_point_distance_requires_a_placed_point_outside_the_profile():
    sketch = {"points": [[1, 0, 0], [2, .01, 0], [3, .01, .01], [4, .02, 0]],
              "raw_points": [1, 2, 3, 4], "record_lines": [[1, 2, False, False], [2, 3, False, False], [3, 1, False, False]],
              "record_rounds": [], "lines": [[1, 2], [2, 3], [3, 1]], "arcs": [], "circles": [],
              "placed_points": [4], "relations": [], "problems": [],
              "dims": [["D1", "sgPntPntDist", .02, [["sgPointHandle", 0], ["sgPointHandle", 3]]]]}
    assert source_freedom.non_profile_point_distance(sketch, "D1") == (4, 1)
    assert source_freedom.non_profile_point_distance(dict(sketch, placed_points=[]), "D1") is None
    assert source_freedom.non_profile_point_distance(dict(sketch, lines=[[2, 4]]), "D1") is None
    assert source_freedom.non_profile_point_distance(dict(sketch, relations=[[9, [[["point", 3], ["point", 2]]]]]), "D1") is None
    shared = sketch["dims"] + [["D2", "sgPntPntHorDist", .02, [["sgPointHandle", 0], ["sgPointHandle", 3]]]]
    assert source_freedom.non_profile_point_distance(dict(sketch, dims=shared), "D1") is None
    guide = [[9, [[["line", 0], ["point", 3]]]]]
    assert source_freedom.non_profile_point_distance(dict(sketch, relations=guide), "D1") is None
    construction = [[1, 2, False, True], *sketch["record_lines"][1:]]
    assert source_freedom.non_profile_point_distance(
        dict(sketch, relations=guide, record_lines=construction), "D1") == (4, 1)


@pytest.mark.skipif(not CLI, reason="needs solidcraft-cli")
def test_dimension_check_measures_an_edit_to_a_non_profile_point(tmp_path):
    model = tester_cases.Model()
    lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
    sketch_id = model.sketch("Sketch1", 0, [(5, 2), (15, 2), (15, 8), (5, 8), (30, 2)], lines,
                             dims=[("D1", "sgPntPntDist", 25, {"type": "distance", "p": 1, "q": 5})])
    model.extrude("Boss-Extrude1", sketch_id, 3, tester_cases.BOX, new=True)
    sketch = model.source[0]["sketch"]
    sketch.update({"raw_points": [1, 2, 3, 4, 5], "record_lines": [[a, b, False, False] for a, b in lines],
                   "record_rounds": [], "placed_points": [5]})
    sketch["dims"][0][3] = [["sgPointHandle", 0], ["sgPointHandle", 4]]
    for point in model.features[0]["sketch"]["points"][1:5]:
        point["fixed"] = True
    result = check_dimensions.check(CLI, tmp_path, model.source, model.design(), jobs=1)
    assert result["status"] == "verified"
    assert result["dimensions"]["Sketch1_D1"] == "sketch_only"
    sketch["record_lines"].append([1, 5, False, False])
    result = check_dimensions.check(CLI, tmp_path, model.source, model.design(), jobs=1)
    assert result["status"] == "failed"
    assert result["dimensions"]["Sketch1_D1"] == "no_effect"
