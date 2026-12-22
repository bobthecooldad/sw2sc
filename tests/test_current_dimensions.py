"""A dimension's records under one name are its history: the last one is current. Synthetic records."""
import math
import struct

from sw2sc import features, sketchread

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
