"""A dimension's records under one name are its history: the last one is current. Synthetic records."""
import math
import struct

from sw2sc import archive, features, sketchread

P, L = 0x8010, 0x8020       # the tags a point and a line have here; only the line's is known


def state(name, value, *handles):
    text = name.encode("utf-16le")
    out = b"\x99\x87\0\0\0\0\x88\x88\4\x80" + b"\xff\xfe\xff" + bytes([len(name)]) + text + bytes(8) + b"\xff" * 4 + bytes(4)
    out += b"\xff\xfe\xff\0\0\0" + struct.pack("<d", value)
    return out + b"".join(struct.pack("<HH", *h) + b"\xff\xff\xff\xff\0\0\0\0" for h in handles)


def read(raw, known=()):
    sk = features.Sketch("S", 0)
    sk.points = {10: (0., 0.), 20: (.1, 0.), 30: (.1, .04), 40: (0., .04)}
    sk.raw_point_ids = [10, 20, 30, 40]
    sk.record_lines = [(10, 20, False, False), (30, 40, False, False), (20, 30, False, False)]
    sk.dims = list(known)
    sketchread._current_dimensions(raw, {L: "sgLineHandle"}, sk, 0, len(raw))
    return [(nm, cls, v, [h for _c, h in handles]) for nm, cls, v, handles in sk.dims]


FIRST = (state("D1", .1, (P, 0), (P, 1)) + state("D1", .03, (L, 0), (L, 1)) + state("D1", .04, (L, 0), (L, 1))
         + state("D2", .1, (L, 2), (P, 0)) + state("D3", math.pi / 2, (L, 0), (L, 2)))
OLD = ("D1", "sgPntPntDist", .1, [])


def test_the_last_record_is_the_current_state():
    assert read(FIRST, [OLD]) == [("D1", "sgLLDist", .04, [0, 1]), ("D2", "sgPntLineDist", .1, [0, 2]),
                                  ("D3", "sgAnglDim", math.pi / 2, [0, 2])]


def test_a_dimension_read_with_its_current_value_stays_as_read():
    assert read(FIRST, [("D1", "sgPntPntDist", .04, [])])[0] == ("D1", "sgPntPntDist", .04, [])


def test_a_current_state_not_understood_is_kept_over_an_earlier_one():
    assert read(FIRST + state("D1", .07, (L, 0), (L, 1)), [OLD])[0] == ("D1", "sgLLDist", .07, [0, 1])


def test_records_that_mostly_measure_something_else_are_not_used():
    assert read(state("D1", .07, (L, 0), (L, 1)) + state("D2", .1, (L, 2), (P, 0)), [OLD]) == [OLD]


def test_the_state_in_force_is_the_one_whose_value_is_shown():
    raw = (state("D1", .1, (P, 0), (P, 1)) + state("D1", .04, (L, 0), (L, 1)) + state("D1", .07, (L, 0), (L, 1))
           + state("D2", math.pi / 2, (L, 0), (L, 2)) + state("D3", .1, (P, 0), (P, 1)))
    lines = [("sgLineHandle", 0), ("sgLineHandle", 2)]

    def shown(texts, unit=1.0):
        sk = features.Sketch("S", 0)
        sk.points = {10: (0., 0.), 20: (.1, 0.), 30: (.1, .04), 40: (0., .04)}
        sk.raw_point_ids = [10, 20, 30, 40]
        sk.record_lines = [(10, 20, False, False), (30, 40, False, False), (20, 30, False, False)]
        sk.dims = [("D1", "sgLLDist", .07, lines), ("D2", "sgLLDist", math.pi / 2, lines)]
        sk.shown, sk.shown_unit = texts, unit
        sketchread._shown_dimensions(raw, {L: "sgLineHandle"}, sk, 0, len(raw))
        return [(nm, cls, v, [h for _c, h in handles]) for nm, cls, v, handles in sk.dims]
    wrong = [("D1", "sgLLDist", .07, [0, 2]), ("D2", "sgLLDist", math.pi / 2, [0, 2])]
    assert shown({"D1": "40", "D2": "90°", "D3": "2x 100,0"}) == [
        ("D1", "sgLLDist", .04, [0, 1]), ("D2", "sgAnglDim", math.pi / 2, [0, 2]), ("D3", "sgPntPntDist", .1, [0, 1])]
    # no record has the value shown, or the unit isn't known: as before
    assert shown({"D1": "41", "D3": "<MOD-DIAM>7"}) == wrong
    assert shown({"D1": "40"}, None) == wrong


def test_construction_rounds_only_their_records_hold_take_sizes_and_edges_take_angles():
    from sw2sc import design
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.01, 0.), 3: (.03, 0.), 4: (.04, 0.), 5: (0., .03), 6: (.01, -.02), 7: (.02, -.01)}
    raw = sk.raw_point_ids = [1, 2, 3, 4, 5, 6, 7]
    sk.lines, sk.curve_of = [(1, 3)], {("line", 0): "l1"}
    straight, round_ = (0, 0xFFFF, 0, 0, 0, 0), (0, 0xFFFE, 0, 0, 0, 0)       # (the centre is the first point)
    ents = [("S", 1, 0, 2, 1, straight), ("S", 2, 1, 1, 0, round_), ("S", 3, 2, 4, 0, round_),
            ("S", 4, 3, 3, 1, round_), ("E", 9, 5, 6, 0, straight)]
    sketchread._construction_rounds(sk, ents, raw)
    # one that isn't construction is left to the readers of the profile
    assert (sk.circles, sk.construction_circles, sk.arcs, sk.construction_arcs) == ([(1, .01)], {0}, [(3, 5, 1)], {0})
    assert sk.curve_of == {("line", 0): "l1", ("arc", 1): "c1", ("arc", 2): "a1"}
    sketchread._construction_rounds(sk, ents, raw)
    assert (len(sk.circles), len(sk.arcs)) == (1, 1)

    sk.record_lines, sk.record_circles = sketchread._record_lines(ents, raw, sk.points), sketchread._record_circles(ents, raw, sk.points)
    sk.dims = [("D1", "sgCircleDim", .02, [("sgArcHandle", 0)]), ("D2", "sgCircleDim", .03, [("sgArcHandle", 1)]),
               ("D3", "sgAnglDim", math.pi / 4, [("sgLineHandle", 0), ("sgLineHandle", 4)])]
    sk.measured = {"D3": ("sgAnglDim", sk.dims[2][3])}
    out = design.sketch_feature(sk, 1)["sketch"]
    got = {c["param"]: c for c in out["constraints"] if c.get("param")}
    name = lambda n: out["curves"][n]["id"]
    assert [(got[f"S_{d}"]["type"], name(got[f"S_{d}"]["c"])) for d in ("D1", "D2")] == [("diameter", "c1"), ("radius", "a1")]
    assert (got["S_D3"]["type"], {name(got["S_D3"][k]) for k in "ab"}) == ("angle", {"l1", "l2"})
    assert [p["fixed"] for p in out["points"] if p["id"] in ("p6", "p7")] == [True, True]
    # a size that doesn't fit the circle at its place: the sketch numbers them some other way
    sk.dims[0] = ("D1", "sgCircleDim", .05, [("sgArcHandle", 0)])
    assert design._record_rounds(sk, sk.points) == {}


def test_a_size_shared_by_a_construction_arc_and_a_drawn_circle_drives_the_circle():
    from sw2sc import design
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.01, 0.), 3: (0., .01)}
    sk.arcs = [(2, 3, 1)]
    sk.construction_arcs = {0}
    sk.circles = [(1, .01)]
    sk.construction_circles = set()
    sk.record_circles = [(1, 2, False)]
    sk.dims = [("D1", "sgCircleDim", .02, [("sgArcHandle", 0)])]
    assert design._record_rounds(sk, sk.points) == {"D1": ("diameter", "c1")}
    sk.construction_arcs.clear()
    assert design._record_rounds(sk, sk.points) == {"D1": ("diameter", "a1")}


def test_the_unit_lengths_are_shown_in():
    raw = state("D1", .0508, (P, 0), (P, 1)) + state("D2", .00635, (P, 0), (P, 1))
    unit = lambda *shown: sketchread._shown_unit(raw, [(0, len(raw), list(shown))])
    assert unit(("D1", "2"), ("D2", ".25")) == 25.4
    assert unit(("D1", "50.8"), ("D2", "6.35")) == 1.0
    assert unit(("D1", "3"), ("D2", "90°")) is None


def test_a_distance_that_fits_both_axes_runs_along_the_one_its_class_names():
    number = b"\x55\x80"

    def record(name, head, value, *ids):
        return bytes(20) + head + state(name, value, *((P, h) for h in ids)).replace(b"\x99\x87\0\0\0\0\x88\x88\4\x80", bytes(8))

    def axes(raw):
        sk = features.Sketch("S", 0, len(raw))
        sk.points = {1: (0., 0.), 2: (.03, .03), 3: (.05, .02)}
        sk.raw_point_ids = [1, 2, 3]
        sketchread._current_dimensions(raw, {}, sk, 0, len(raw))
        sketchread._settle_axes(raw, [sk])
        assert [d[1] for d in sk.dims] == [cls for cls, _operands in sk.measured.values()]
        return [d[1][8:] for d in sk.dims]
    both = record("D1", number, .03, 0, 1)
    # its class number is that of a vertical distance elsewhere
    assert axes(both + record("D2", number, .02, 0, 2)) == ["VertDist", "VertDist"]
    # nothing tells, or another number does: as before
    assert axes(both) == ["HorDist"]
    assert axes(both + record("D2", b"\x56\x80", .02, 0, 2)) == ["HorDist", "VertDist"]
    # the first of a class declares its name
    assert axes(record("D1", b"sgPntPntVertDist", .03, 0, 1)) == ["VertDist"]


def test_a_number_of_copies_is_not_a_size():
    copies = struct.unpack("<d", b"\3" + bytes(6) + b"\x1a")[0]
    raw = state("D1", .1, (P, 0), (P, 1)) + state("D2", copies, (P, 0), (P, 3))

    def names(counts):
        sk = features.Sketch("S", 0)
        sk.points = {10: (0., 0.), 20: (.1, 0.), 40: (0., .04)}
        sk.raw_point_ids = [10, 20, 30, 40]
        sk.counts = counts
        sketchread._current_dimensions(raw, {}, sk, 0, len(raw))
        return [d[0] for d in sk.dims]
    counts = sketchread._whole_numbers(raw, 0, len(raw))
    assert counts == {"D2": 3}
    assert names({}) == ["D1", "D2"] and names(counts) == ["D1"]


def test_an_earlier_size_under_the_name_of_a_number_of_copies_is_dropped():
    def read(*records):
        raw = b"\xff\xff\1\0\x0c\0sgPntPntDist" + bytes(4) + b"\x88\x88\4\x80" + b"".join(records)
        sk = features.Sketch("S", 0, len(raw))
        sketchread._read_sketch_once(raw, {}, sk, 0, len(raw))
        return [(d[0], d[2]) for d in sk.dims], sk.counts
    copies = struct.unpack("<d", struct.pack("<I", 5) + bytes(3) + b"\x37")[0]
    size = state("D1", .016, (P, 0), (P, 1))[10:]
    assert read(size) == ([("D1", .016)], {})
    assert read(size, state("D1", copies)) == ([], {"D1": 5})
    assert read(state("D1", copies), size)[1] == {}    # the last record is the current one


def test_a_round_value_is_read_in_the_older_parameter_layout_too():
    def record(zeros, value, number=47):
        return (b"\4\x80\xff\xfe\xff\2D\x001\0" + bytes(8) + b"\xff" * 4 + bytes(zeros) + value + bytes(3)
                + struct.pack("<I", number) + bytes(14))
    for v in (.5, .25, 0., -.125, 2., .0127):
        for zeros in (2, 6):
            assert sketchread._param_value(record(zeros, struct.pack("<d", v)), 0) == v
    # a number of copies in the newer layout is not taken for a size of the older one
    assert abs(sketchread._param_value(record(6, struct.pack("<I", 5)), 0)) < 1e-80
    # cut off after the value, as before
    assert sketchread._param_value(record(6, struct.pack("<d", .5))[:36], 0) == .5


def test_a_chamfer_has_an_angle_or_a_second_distance():
    def record(dim, value):
        return b"\xff\xfe\xff\2D\0" + dim + b"\0" + bytes(8) + b"\xff" * 4 + bytes(2) + struct.pack("<d", value) + bytes(3) + struct.pack("<I", 47) + bytes(14)

    def second(*records, cls="moLengthParameter_c"):
        b = record(b"1", .0006) + b"".join(records)
        return features._chamfer_second(b, [archive.Record(len(b) - len(records[-1]) if records else 0, 9, cls, False)], 0, len(b))
    assert second() == (45.0, None, "D3")
    assert second(record(b"2", .5)) == (28.64789, None, "angle")
    assert second(record(b"2", .05), cls="moAngleParameter_c") == (2.864789, None, "angle")
    assert second(record(b"2", .01)) == (None, 10.0, "D2")
    assert second(record(b"3", .01)) == (None, 10.0, "D3")
