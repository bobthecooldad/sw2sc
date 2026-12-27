"""Dimensions and relations that name points by their place among the sketch's point records, and
the points standing for something outside the sketch. Synthetic sketches."""
import math
import struct

from sw2sc import design, features, sketchread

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


def on_an_edge():
    """A plate's outline over a model edge, record 0, that ends in points no curve was read through."""
    sk = sketch({1: (0., .02), 2: (.05, .02), 3: (.05, .04), 4: (0., .04), 5: (-.03, 0.), 6: (.08, 0.)}, [5, 1, 2, 3, 4, 6])
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
    sk.curve_of = {("line", n): f"l{n}" for n in range(1, 5)}
    sk.record_lines = [(5, 6, True, True), *((a, b, False, False) for a, b in sk.lines)]
    sk.relations = [(4, [[("line", 1)]])]
    return sk


def test_a_distance_from_a_model_edge_is_measured_to_that_edge():
    def fixed(doc):
        return [p["id"] for p in doc["points"] if p["fixed"]]
    # both lines at .02 from the point named, or the line named: the record says which
    for dim in (("D1", "sgPntLineDist", .02, [(P, 1), (L, 0)]), ("D1", "sgLLDist", .02, [(L, 1), (L, 0)])):
        sk = on_an_edge()
        sk.dims = [dim]
        doc, by = written(sk)
        assert by == {"S_D1": ("point_line_distance", "p1", "l5")}
        assert fixed(doc) == ["origin", "p5", "p6"] and doc["curves"][4]["construction"]
    # a value it does not measure is not given to the neighbour a relation names
    sk = on_an_edge()
    sk.points[6] = (.08, .001)
    sk.dims = [("D1", "sgPntLineDist", .02, [(P, 4), (L, 0)])]
    doc, by = written(sk)
    assert by == {} and fixed(doc) == ["origin"]
    # where no relation names it, the shifted reading stands
    sk.relations = []
    assert written(sk)[1] == {"S_D1": ("point_line_distance", "p5", "l1")}


def turned(value, axis=True, handles=((L, 2), (L, 0))):
    """A turned profile on its axis, which is record 0 as construction and record 4 as an outline."""
    sk = sketch({1: (0., 0.), 2: (.1, 0.), 3: (.1, .04), 4: (0., .04)}, [1, 2, 3, 4])
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
    sk.curve_of = {("line", 1): "l2", ("line", 2): "l3", ("line", 3): "l4", ("line", 4): "l1"}
    sk.record_lines = [(1, 2, False, axis), *((a, b, False, False) for a, b in sk.lines[1:]), (1, 2, False, False)]
    sk.relations = [(4, [[("line", 2)]])]
    sk.dims = [("D1", "sgLLDist" if handles[0][0] == L else "sgPntLineDist", value, list(handles))]
    return sk


def test_twice_the_distance_to_an_axis_is_a_diameter():
    for handles, point in ((((L, 2), (L, 0)), "p3"), (((P, 3), (L, 0)), "p4")):
        doc, by = written(turned(.08, handles=handles))
        assert by == {"S_D1_radial": ("point_line_distance", point, "l1")}
        assert next(c["value"] for c in doc["constraints"] if c.get("param")) == 40.
        # once the distance is no diameter
        assert written(turned(.04, handles=handles))[1] == {"S_D1": ("point_line_distance", point, "l1")}
        # twice it is nothing where the line is no axis
        assert written(turned(.08, axis=False, handles=handles))[1] == {}
    sk = turned(.08)
    design.sketch_feature(sk, 1)
    assert [(p["name"], p["expr"]) for p in sk.params] == [("S_D1", "80.0"), ("S_D1_radial", "S_D1 / 2")]


def test_a_reading_its_last_record_proves_comes_before_any_search():
    sk = row()
    sk.dims[1] = ("D2", "sgPntPntDist", .05, sk.dims[1][3])      # .05 along and .05 up, stored as neither
    assert "S_D2" not in written(sk)[1]
    sk.measured = {"D2": ("sgPntPntHorDist", sk.dims[1][3])}
    assert written(sk)[1]["S_D2"] == ("distance_x", "p3", "p5") and sk.dims_skipped == []
    # a distance to a line, among more that measure something else
    sk = on_an_edge()
    sk.dims = [(nm, "sgLLDist", v, [(L, 1), (L, 0)]) for nm, v in (("D1", .02), ("D2", .07), ("D3", .07))]
    assert written(sk)[1] == {"S_D1": ("point_line_distance", "p1", "l3")}      # another as far off
    sk.measured = {"D1": ("sgLLDist", sk.dims[0][3])}
    assert written(sk)[1] == {"S_D1": ("point_line_distance", "p1", "l5")}
    assert sk.dims_skipped == ["D2 (sgLLDist)", "D3 (sgLLDist)"]


def test_a_curve_on_a_model_edge_is_read_at_its_place_among_the_curves():
    def record(cid, body, refers=False):
        head = struct.pack("<I", cid) + b"\xff\xff\x1f\0\3" + b"\xff" * 8 + b"\0\0\x80\xbf" + bytes(16) + b"\x80\xbf"
        return head + (b"\xca\x80" + b"\7" * 60 if refers else bytes(20)) + b"\xf0?" + bytes(8) + body

    def curve(a, c, flag, minus=-1.):
        return struct.pack("<4Hd", a, c, flag, 0, minus) + bytes(40)
    pts = {10: (0., 0.), 20: (1., 0.), 30: (0., 1.)}
    points = b"".join(record(pid, b"\x1e\0" + struct.pack("<dd", *uv) + bytes(20)) for pid, uv in pts.items())
    plain = record(1, curve(0, 1, 1))
    for flag, minus, want in ((0, -1., [(30, 10, True, True), (10, 20, False, False)]), (1, -1., [(10, 20, False, False)]),
                              (0, 1., [(10, 20, False, False)])):
        b = points + record(9, curve(2, 0, flag, minus), refers=True) + plain
        assert sketchread._record_lines(sketchread._entities(b, 0, len(b), edges=True), list(pts), pts) == want
        # a line whose header holds a small number among the FF counts too, asked for only
        odd = bytearray(record(2, curve(1, 2, 0)))
        odd[13:15] = b"\4\0"
        more = [*want, (20, 30, False, True)]
        assert sketchread._record_lines(sketchread._entities(b + odd, 0, len(b + odd), edges=True), list(pts), pts) == more
        assert len(sketchread._entities(b + odd, 0, len(b + odd))) == len(sketchread._entities(b, 0, len(b)))
        # not asked for, it is the unlocated point it always was
        assert [x[4] for x in sketchread._entities(b, 0, len(b)) if x[0] == "P"] == [True, True, True, False]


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
