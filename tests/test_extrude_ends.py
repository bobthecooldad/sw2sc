from types import SimpleNamespace

import pytest

from sw2sc import extrudeends
from sw2sc.features import STREAM, Feature


def spec(flag, kind, depth, tag=0x8012):
    d = tag.to_bytes(2, "little") + b"\0\0\1\0" + bytes(6) + bytes([flag, 0, 0, 0, 0, 0, kind]) + bytes(7)
    if depth:
        d += b"\x31\x82" + bytes(9) + b"\x20" + bytes(6) + b"\xff\xff\0\0\1\xff\xff\xff\xff"
    else:
        d += b"\0\0\0\0\1\0\0\1"
    return d.ljust(80, b"\0")


def extrude(kind, offset, **more):
    return Feature(kind, f"F{offset}", offset, "", **more)


def test_end_spec_needs_the_whole_layout():
    assert extrudeends.end_specs(spec(1, 0, True), 0, 80) == [(0x8012, True, 0)]
    assert extrudeends.end_specs(spec(0, 1, False), 0, 80) == [(0x8012, False, 1)]
    declared = b"\xff\xff\1\0\x0b\0moEndSpec_c" + spec(1, 0, True)[2:]
    assert extrudeends.end_specs(declared, 0, len(declared)) == [(None, True, 0)]
    assert extrudeends.end_specs(spec(1, 0, True), 0, 52) == []


@pytest.mark.parametrize("at, value", [(1, 0), (4, 0), (12, 2), (18, 12), (22, 2), (44, 0), (48, 2)])
def test_end_spec_of_another_layout_is_not_read(at, value):
    bad = bytearray(spec(1, 0, True))
    bad[at] = value
    assert extrudeends.end_specs(bytes(bad), 0, 80) == []


def test_annotate_keeps_what_the_record_list_gave():
    b = (spec(1, 0, True) + spec(0, 2, False) + spec(1, 0, True) + spec(1, 0, True, tag=0x8013)
         + spec(1, 0, True) + spec(0, 0, True))
    feats = [extrude("boss", 0), extrude("cut", 80, through_all=True), extrude("boss", 160, end_type=6),
             extrude("cut", 240), extrude("cut", 320)]
    extrudeends.annotate(SimpleNamespace(streams={STREAM: b}), feats)
    got = [(f.end_type, f.through_all, getattr(f, "reverse_direction", None)) for f in feats]
    assert got == [(0, False, True), (2, False, False), (6, False, None),
                   (None, False, None),    # another class tag
                   (None, False, None)]    # two specs


def test_a_cut_goes_against_the_normal_by_default():
    f = extrude("cut", 0)
    assert extrudeends.recorded_direction(f) is None
    f.reverse_direction = False
    assert extrudeends.recorded_direction(f) == "negative"
    assert extrudeends.recorded_direction(f, "join") == "positive"
    f.reverse_direction = True
    assert extrudeends.recorded_direction(f) == "positive"
    f.mid_plane = True
    assert extrudeends.recorded_direction(f) is None


def test_recorded_side_and_the_sketch_plane_come_first():
    f = extrude("cut", 0)
    ways = [("positive", None, None), ("positive", None, 5.0), ("negative", None, None), ("negative", None, 5.0),
            ("symmetric", None, None)]
    plain = extrudeends.order_ways(f, None, ways)
    assert plain == [ways[0], ways[2], ways[4], ways[1], ways[3]]
    f.reverse_direction = False
    assert extrudeends.order_ways(f, None, plain) == [ways[2], ways[3], ways[0], ways[4], ways[1]]
    both = [("symmetric", 20.0, None), ("positive", None, None), ("negative", None, None)]
    assert extrudeends.order_ways(f, None, both) == [both[0], both[2], both[1]]
