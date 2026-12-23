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
    assert second(record(b"2", .5)) == (28.64789, None, "D3")
    assert second(record(b"2", .05), cls="moAngleParameter_c") == (2.864789, None, "D3")
    assert second(record(b"2", .01)) == (None, 10.0, "D2")
    assert second(record(b"3", .01)) == (None, 10.0, "D3")
