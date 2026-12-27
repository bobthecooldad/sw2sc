import struct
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


# --- the two ends of a depth

X, Y, Z = (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)
ORIGIN = (0.0, 0.0, 0.0)


def _depth(name, metres, base, tip):
    d = b"\xff\xfe\xff\x02" + name.encode("utf-16le")
    d = d.ljust(30, b"\0") + struct.pack("<d", metres)
    return (d.ljust(61, b"\0") + struct.pack("<6d", *base, *tip)).ljust(120, b"\0")


def _blind(b, planes, mid_plane=False):
    sketch = SimpleNamespace(kind="sketch", name="S", offset=9000, profile=None,
                             sketch=SimpleNamespace(planes=[(*p, "read") for p in planes]))
    f = SimpleNamespace(kind="boss", name="F", offset=0, profile="S", sketch=None, depth_mm=20.0, end_type=None,
                        mid_plane=mid_plane, through_all=False, both_ways=False, depth_sides_mm=[])
    extrudeends._annotate_depths(b, [sketch, f], [0, 9000])
    return sketch, f


def test_the_depth_says_the_plane_and_the_side():
    # the second point sits to one side, as it can: only the distance along the normal counts
    b = _depth("D1", 0.02, (0.3, 0.05, 0.1), (0.301, 0.05, 0.08))
    far, near = ((X, Y, Z), ORIGIN), ((X, Y, Z), (0.0, 0.0, 0.1))
    sketch, f = _blind(b, [far, near])
    assert not extrudeends.fits_depth([sketch, f], "S", far) and extrudeends.fits_depth([sketch, f], "S", near)
    assert len(sketch.sketch.planes) == 2
    assert extrudeends.recorded_direction(f, None, Z) == "negative"
    assert extrudeends.recorded_direction(f, None, (0.0, 0.0, -1.0)) == "positive"
    assert extrudeends.recorded_direction(f, None, X) is None
    assert not hasattr(_blind(_depth("D1", 0.03, ORIGIN, (0.0, 0.0, 0.03)), [near])[1], "depth_end")


@pytest.mark.parametrize("early", [4, 8])
def test_older_files_lack_the_empty_texts_before_the_depth_and_the_ends(early):
    # (four bytes before the value, or eight, and two after it)
    old = lambda b: (b[:10] + b[10 + early:40] + b[42:]).ljust(120, b"\0")  # noqa: E731
    one = old(_depth("D1", 0.02, (0.3, 0.05, 0.1), (0.3, 0.05, 0.12)))
    base, v = extrudeends.depth_ends(one, 0, 120, "D1", 20.0)
    assert base == (0.3, 0.05, 0.1) and v == pytest.approx((0, 0, 0.02))
    two = old(_depth("D2", 0.005, (0.3, 0.05, 0.1), (0.3, 0.05, 0.095)))
    assert _blind(one + two, [((X, Y, Z), ORIGIN)])[1].both_ways


def test_a_plane_the_reader_missed_is_added():
    b = _depth("D1", 0.02, (0.3, 0.05, 0.1), (0.3, 0.05, 0.12))
    # read with the right normal at the wrong height: moved onto the base point
    planes = _blind(b, [((X, Y, Z), ORIGIN)])[0].sketch.planes
    assert len(planes) == 2 and planes[0][:2] == ((X, Y, Z), (0.0, 0.0, 0.1))
    # no plane read across the depth: the model axis it runs along, every way round
    sketch, f = _blind(b, [((Y, Z, X), ORIGIN)])
    planes = sketch.sketch.planes
    assert len(planes) == 9 and planes[8][:2] == ((Y, Z, X), ORIGIN)
    assert all(extrudeends.fits_depth([f], "S", p[:2]) and p[1] == (0.0, 0.0, 0.1) for p in planes[:8])
    # a mid-plane depth runs from one end to the other
    sketch, f = _blind(b, [((X, Y, Z), (0.0, 0.0, 0.11))], mid_plane=True)
    assert len(sketch.sketch.planes) == 1 and extrudeends.recorded_direction(f, None, Z) is None


def test_a_shared_sketch_written_inside_an_extrusion_ends_nothing():
    # the second use of sketch S is written just after the head of the extrusion that brings it in
    b = bytes(100) + spec(1, 0, True) + _depth("D1", 0.02, (0, 0, 0.3), (0, 0, 0.32))
    def read(name):
        feats = [Feature("sketch", "S", 900, ""), extrude("boss", 0, profile=name, depth_mm=20.0),
                 Feature("sketch", name, 60, ""), Feature("sketch", "Next", len(b), "")]
        extrudeends.annotate(SimpleNamespace(streams={STREAM: b}), feats)
        return feats[1]
    f = read("S<2>")
    assert f.reverse_direction is True and f.depth_end[0] == (0, 0, 0.3)
    # a sketch of its own does end it
    assert not any(hasattr(read(name), "reverse_direction") for name in ("T", "T<2>"))


def test_extrusions_of_one_sketch_start_at_their_own_heights():
    x, y, z = (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)
    front = ((x, y, z), (0.0, 0.0, 0.1))
    ends = [((0.0, 0.0, 0.1), (0, 0, 0.02)), ((0.0, 0.5, 0.4), (0, 0, -0.02)), ((0.0, 0.0, 0.4), (0.02, 0, 0))]
    feats = []
    for k, end in enumerate(ends):
        feats.append(extrude("boss", k, profile="S", depth_mm=20.0))
        feats[-1].depth_end = end
    assert extrudeends.recorded_start(feats[0], front) is None
    assert extrudeends.recorded_start(feats[1], front) == pytest.approx(300)
    assert extrudeends.recorded_start(feats[2], front) is None   # another way
    assert [extrudeends.depth_misfit(feats[:n], "S", front) for n in (1, 2, 3)] == [0, 1, 1001]
    ways = [("positive", None, None), ("positive", None, 300.0), ("positive", None, 5.0), ("negative", None, None), ("negative", None, 300.0)]
    assert extrudeends.order_ways(feats[1], None, ways, z, 300.0) == [
        ("negative", None, 300.0), ("negative", None, None), ("positive", None, 300.0), ("positive", None, None), ("positive", None, 5.0)]


def test_a_second_depth_the_other_way_makes_two_sides():
    one = _depth("D1", 0.02, ORIGIN, (0.0, 0.0, 0.02))

    def sides(base, tip):
        f = _blind(one + _depth("D2", 0.005, base, tip), [((X, Y, Z), ORIGIN)])[1]
        return f.both_ways, [s[1:] for s in f.depth_sides_mm]

    assert sides(ORIGIN, (0.0, 0.0, -0.005)) == (True, [(1, 20.0), (-1, 5.0)])
    assert sides(ORIGIN, (0.0, 0.0, 0.005)) == (False, [])
    assert sides((0.1, 0.0, 0.0), (0.1, 0.0, -0.005)) == (False, [])


def from_end(before, tag=None, following=b"\x88\x82\x04\x80\xff\xfe\xff\1S\0"):
    """A record's end: `before` its `moFromEndSpec_c` object (declared, or with `tag`), then the next object."""
    start = extrudeends._FROM_END if tag is None else tag.to_bytes(2, "little")
    return b"\7" * 16 + before.rjust(12, b"\0") + start + bytes(20) + extrudeends._WEIGHT + bytes(4) + following


@pytest.mark.parametrize("on", [b"\1" + bytes(7), b"\1" + bytes(11)])
def test_a_boss_that_stays_its_own_body_says_so(on):
    # (a tag's record counts where another object follows it; one that says it alone doesn't)
    records = [from_end(on), from_end(on, 0x8586), from_end(b"", 0x8586), from_end(b"", 0x8586, b"\t" * 12),
               from_end(b"", 0x8111, b"\t" * 12), from_end(b"\2" + bytes(7), 0x8586)]
    b, feats = b"", []
    for r in records:
        feats.append(extrude("boss", len(b)))
        b += r
    extrudeends._annotate_merges(b, feats, extrudeends._own_offsets(feats))
    assert [f.own_body for f in feats] == [False, False, True, True, False, False]
    feats[2].kind = "cut"
    extrudeends._annotate_merges(b, feats, extrudeends._own_offsets(feats))
    assert not feats[2].own_body


def test_a_boss_that_does_not_merge_is_a_body_of_its_own():
    """A boss whose record says it doesn't merge stays a body of its own; a cut always cuts."""
    from sw2sc import features

    def made(kind, own_body):
        feats = []
        for i, r in enumerate((.006, .002)):
            disc = features.Sketch(f"S{i}", 0, points={2: (0., 0.)}, circles=[(2, r)])
            disc.add_plane((features.FRONT, (0., 0., 0.)), "test")
            feats.append(features.Feature("sketch", disc.name, i, "moProfileFeature_c", sketch=disc))
            feats.append(features.Feature(kind if i else "boss", f"E{i}", i, "moExtrusion_c", profile=f"S{i}", depth_mm=10.))
        feats[3].own_body = own_body
        return features.design("t", feats, {})["features"][3]
    assert made("boss", True)["operation"] == "new_body" and made("boss", True)["body_names"] == ["E1"]
    assert made("boss", False)["operation"] == "join"
    assert made("cut", True)["operation"] == "cut"
