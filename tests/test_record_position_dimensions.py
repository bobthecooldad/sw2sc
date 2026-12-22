"""Dimensions and relations that name points by their place among the sketch's point records, and
the points standing for something outside the sketch. Synthetic sketches."""
import math

from sw2sc import design, features

P, L, A = "sgPointHandle", "sgLineHandle", "sgArcHandle"


def sketch(points, raw, flagged=None):
    sk = features.Sketch("S", 0)
    sk.points = dict(points)
    sk.raw_point_ids = list(raw)
    sk.point_flags = {p: 0 for p in (points if flagged is None else flagged)}
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    return sk


def written(sk):
    doc = design.sketch_feature(sk, 1)["sketch"]
    names = [p["id"] for p in doc["points"]]
    by = {}
    for c in doc["constraints"]:
        if c.get("param"):
            by[c["param"]] = (c["type"], *(names[c[k]] for k in "pq" if k in c),
                              *(doc["curves"][c["l"]]["id"] for k in "l" if k in c))
    return doc, by


def row(values=(.02, .05)):
    """A line and three free points; the records in between are not points of the sketch."""
    sk = sketch({1: (0., 0.), 2: (.1, 0.), 3: (.01, .03), 4: (.03, .03), 5: (.06, .08)},
                [None, 1, None, 2, None, 3, None, 4, None, 5])
    sk.lines, sk.curve_of = [(1, 2)], {("line", 1): "l1"}
    sk.dims = [("D1", "sgPntPntHorDist", values[0], [(P, 5), (P, 7)]),
               ("D2", "sgPntPntHorDist", values[1], [(P, 5), (P, 9)]),
               ("D3", "sgPntLineDist", .08, [(P, 9), (L, 0)])]
    return sk


def test_points_are_named_by_record_position():
    sk = row()
    _doc, by = written(sk)
    assert sk.dims_skipped == []
    # the second's class says horizontal, and across it measures .05: along x it is
    assert by == {"S_D1": ("distance_x", "p3", "p4"), "S_D2": ("distance_x", "p3", "p5"),
                  "S_D3": ("point_line_distance", "p5", "l1")}


def test_the_value_decides_along_what_a_distance_is_measured():
    sk = row()
    # .05 up, stored as a horizontal one
    sk.points[5] = (.09, .08)
    _doc, by = written(sk)
    assert by["S_D2"] == ("distance_y", "p3", "p5")
    # both .05 along and .05 up: the class it is stored under stands
    sk = row()
    _doc, by = written(sk)
    assert by["S_D2"][0] == "distance_x"
    # neither class fits alone: not written
    sk.dims[1] = ("D2", "sgPntPntDist", .05, sk.dims[1][3])
    _doc, by = written(sk)
    assert "S_D2" not in by


def test_a_dimension_its_own_curve_record_does_not_fit_is_still_read():
    sk = row()
    sk.srec_geom = {("line", 0): (1, 3)}
    _doc, by = written(sk)
    assert by["S_D3"] == ("point_line_distance", "p5", "l1") and sk.dims_skipped == []


def test_equal_distances_count_where_every_other_step_measures_wrong():
    # after a first upright line, rungs 45 apart with a slanted line between each two
    pts = {2 * i + 1 + j: (.1 * j, .045 * i) for i in range(6) for j in (0, 1)}
    sk = sketch(pts, sorted(pts))
    sk.lines = [(1, 3), (2, 3), (3, 4), (4, 5), (5, 6), (6, 7), (7, 8)]
    sk.curve_of = {("line", i): f"l{i}" for i in range(1, 8)}
    sk.dims = [("D1", "sgLLDist", .045, [(L, 2), (L, 4)]), ("D2", "sgLLDist", .045, [(L, 4), (L, 6)])]
    assert len(written(sk)[1]) == 2
    # the first line level too, so that one step back fits as well, or only one of them
    sk.lines[0] = (1, 2)
    assert written(sk)[1] == {}
    sk.lines[0] = (1, 3)
    sk.dims.pop()
    assert written(sk)[1] == {}


def test_a_reference_point_kept_elsewhere_is_the_origin_its_distances_measure_from():
    def make():
        sk = sketch({1: (.04, .01), 2: (.04, .09), 3: (.04, .07), 4: (.09, .07), 5: (-.017, .083)},
                    [1, 2, 3, 4, 5], flagged=(1, 2, 3, 4))
        sk.lines, sk.curve_of = [(1, 2), (3, 4)], {("line", 0): "l1", ("line", 1): "l2"}
        sk.origin_external = True
        sk.dims = [("D1", "sgPntLineDist", .04, [(P, 4), (L, 0)]), ("D2", "sgPntLineDist", .07, [(P, 4), (L, 1)])]
        return sk
    assert written(make())[1] == {"S_D1": ("point_line_distance", "origin", "l1"),
                                  "S_D2": ("point_line_distance", "origin", "l2")}
    # one distance, one that contradicts, no declared origin: its place stands
    one, contradicted, undeclared = make(), make(), make()
    one.dims.pop()
    contradicted.dims[1] = ("D2", "sgPntLineDist", .0701, contradicted.dims[1][3])
    undeclared.origin_external = False
    for sk in (one, contradicted, undeclared):
        written(sk)
        assert sk.points[5] == (-.017, .083)


def test_one_contradicting_dimension_leaves_the_numbering_open():
    sk = row(values=(.02, .0512))
    _doc, by = written(sk)
    # the first is written by the older reading; the line's is not, though it measures right
    assert "S_D2" not in by and "S_D3" not in by
    assert sk.dims_skipped == ["D2 (sgPntPntHorDist)", "D3 (sgPntLineDist)"]


def test_one_value_does_not_establish_the_numbering():
    sk = row()
    sk.dims = sk.dims[2:]
    _doc, by = written(sk)
    assert by == {} and sk.dims_skipped == ["D3 (sgPntLineDist)"]


def test_a_reference_point_is_held():
    sk = sketch({1: (.01, .02), 2: (.03, .02), 3: (.05, -.04)}, [1, 2, 3], flagged=(1, 2))
    doc, _by = written(sk)
    assert {p["id"]: p["fixed"] for p in doc["points"]} == {"origin": True, "p1": False, "p2": False, "p3": True}
    # a point that has no record of its own is not one
    sk.raw_point_ids = [1, 2]
    assert not next(p for p in design.sketch_feature(sk, 1)["sketch"]["points"] if p["id"] == "p3")["fixed"]


def test_the_reference_point_at_the_origin_is_the_origin():
    sk = sketch({1: (.01, .02), 2: (.03, .02), 3: (0., 0.)}, [1, 2, 3], flagged=(1, 2))
    sk.origin_external = True
    doc, _by = written(sk)
    assert [p["id"] for p in doc["points"]] == ["origin", "p1", "p2"]
    sk.origin_external = False
    assert [p["id"] for p in design.sketch_feature(sk, 1)["sketch"]["points"]] == ["origin", "p1", "p2", "p3"]


def test_an_angle_stored_under_a_distance_class():
    a = math.radians(35)
    sk = sketch({1: (0., 0.), 2: (.1, 0.), 3: (.1 * math.cos(a), .1 * math.sin(a))}, [1, 2, 3])
    sk.lines, sk.curve_of = [(1, 2), (1, 3)], {("line", 1): "l1", ("line", 2): "l2"}
    sk.dims = [("D1", "sgLLDist", a, [(L, 1), (L, 2)])]
    doc, _by = written(sk)
    assert [c["type"] for c in doc["constraints"]] == ["angle"]
    assert sk.params[0]["unit"] == "deg" and sk.params[0]["expr"] == "35.0 deg"
    sk.dims = [("D1", "sgLLDist", a + 1e-6, [(L, 1), (L, 2)])]
    assert written(sk)[0]["constraints"] == []


def test_a_relation_follows_the_established_point_numbering():
    sk = row()
    # point record 5 is point 3 on the line's level; by id the handle would be point 6, not read,
    # and by number itself point 5, on it too
    sk.points.update({3: (.01, 0.), 5: (.06, 0.)})
    sk.dims = [("D1", "sgPntPntHorDist", .02, [(P, 5), (P, 7)]), ("D2", "sgPntPntHorDist", .03, [(P, 7), (P, 9)])]
    sk.relations = [(9, [[("point", 5), ("line", 1)]])]
    doc, _by = written(sk)
    on = [c for c in doc["constraints"] if c["type"] == "point_on_curve"]
    assert [doc["points"][c["p"]]["id"] for c in on] == ["p3"]


def level_lines(n):
    pts = {}
    for i in range(n):
        pts[2 * i + 1], pts[2 * i + 2] = (0., .01 * i), (.02 + .001 * i, .01 * i)
    sk = sketch(pts, sorted(pts))
    sk.lines = [(2 * i + 1, 2 * i + 2) for i in range(n)]
    sk.curve_of = {("line", i + 1): f"l{i + 1}" for i in range(n)}
    sk.relations = [(4, [[("line", i + 1)] for i in range(n)])]
    return sk


def test_a_handle_naming_no_curve_read_is_not_given_the_next_one():
    # two lines perpendicular hold by chance one number along
    sk = level_lines(6)
    sk.points.update({21: (.5, 0.), 22: (.5, .1)})
    sk.point_flags.update({21: 0, 22: 0})
    sk.lines.append((21, 22))
    sk.curve_of[("line", 20)] = "l7"
    sk.relations.append((5, [[("line", 19)]]))   # line 19 was not read; line 20 happens to be vertical
    doc, _by = written(sk)
    assert [c["type"] for c in doc["constraints"]] == ["horizontal"] * 6
    assert (sk.relations_written, sk.relations_skipped) == (6, 1)
    # where few read at the file's own numbers they do not outvote it
    sk = level_lines(2)
    sk.points.update({21: (.5, 0.), 22: (.5, .1)})
    sk.point_flags.update({21: 0, 22: 0})
    sk.lines.append((21, 22))
    sk.curve_of[("line", 20)] = "l3"
    sk.relations.append((5, [[("line", 19)]]))
    doc, _by = written(sk)
    assert [c["type"] for c in doc["constraints"]] == ["horizontal"] * 2 + ["vertical"]
