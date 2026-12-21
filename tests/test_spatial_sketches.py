import math
import struct

from sw2sc import design, features, spatial

POINT, LINE, PLANE, ARC = 0x8526, 0x8426, 0x8cdb, 0x8491   # any tags: their classes come from the evidence
NONE = 0xffffffff


def _head(eid, external=False, shared=True):
    b = bytearray(39)
    struct.pack_into("<I", b, 0, eid)
    b[4:8] = b"\xff\xff\x1f\0"
    b[17:21] = b"\0\0\x80\xbf"
    b[27:31] = b"\4\0\2\0" if shared else b"\5\0\1\0"
    b[37:39] = b"\x80\xbf"
    return bytes(b) + (b"\x40\x85" + bytes(30) if external else bytes(14)) + struct.pack("<d", 1.0) + bytes(8)


def _handle(tag, n):
    head = b"\xff\xff\1\0" + struct.pack("<H", len(tag)) + tag.encode() if isinstance(tag, str) else struct.pack("<H", tag)
    return head + struct.pack("<H", n) + b"\xff" * 4 + bytes(4)


def _point(eid, xyz, kind=1, on=(), shared=True):
    return (_head(eid, shared=shared) + b"\x0e\0" + struct.pack("<3d2H", *xyz, kind, len(on))
            + b"".join(_handle(LINE, n) for n in on) + bytes(20))


def _line(eid, a, c, construction=True, external=False):
    return _head(eid, external) + struct.pack("<3H", a, c, 0 if construction else 1) + bytes(2) + struct.pack("<d", -1.0) + bytes(24)


def _arc(eid, a, c, centre):
    return (_head(eid, True) + struct.pack("<3H", a, c, 0) + bytes(2) + struct.pack("<d", -1.0)
            + struct.pack("<I3H", 1, centre, a, 0) + b"\xfe\xff\xff\xff" * 3 + bytes(24))


def _plane(eid, o, x, y):
    return _head(eid, True) + struct.pack("<9d", *o, *x, *y) + bytes(24)


def _dim(name, value, *ops):
    return (b"\4\x80\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(7) + b"\x40" + b"\xff" * 4
            + bytes(4) + b"\xff\xfe\xff\0" + bytes(2) + struct.pack("<d", value) + bytes(30)
            + b"".join(_handle(*op) for op in ops) + bytes(40))


def _relation(kind, *ops):
    return struct.pack("<2I", kind, 2) + bytes(4) + b"\xfe\xff\0\0" + b"".join(_handle(*op) for op in ops) + bytes(20)


RIGHT = ((0, 0, 0), (0, 0, -1), (0, 1, 0))
TOP_FACE = ((0, 0.03, 0), (1, 0, 0), (0, 0, -1))


def _placement():
    """Two holes on a face 30 mm up: 40 mm from the Right plane, 25 mm from a model edge; the
    second on the crossing of two lines drawn along X and Z."""
    a, c = (0.04, 0.03, -0.01), (-0.02, 0.03, -0.07)
    return b"".join((
        _point(1, a), _point(NONE, (0, 0, 0), 0), _point(2, c),
        _point(3, (0.1, 0.03, 0.015), 8, shared=False), _point(4, (-0.1, 0.03, 0.015), 8, shared=False),
        _point(5, (0.05, 0.03, -0.07), 0, (1,)), _point(6, (-0.05, 0.03, -0.07), 0, (1,)),
        _point(7, (-0.02, 0.03, 0.02), 0, (2,)), _point(8, (-0.02, 0.03, -0.09), 0, (2,)),
        _line(1, 3, 4, external=True), _line(2, 5, 6), _line(3, 7, 8),
        _plane(1, *TOP_FACE), _plane(2, *RIGHT),
        _dim("D1", 0.011, (POINT, 0), (PLANE, 1)), _dim("D1", 0.04, (POINT, 0), (PLANE, 1)),
        _dim("D2", 0.012, (POINT, 0), (LINE, 0)), _dim("D2", 0.025), _dim("D3", 0.5, (POINT, 0), (LINE, 2)),
        _relation(9, (PLANE, 0), (POINT, 0)), _relation(9, (PLANE, 0), (POINT, 2)),
        _relation(64, (LINE, 1)), _relation(50, (LINE, 2)), _relation(13, (LINE, 1), (LINE, 2), (POINT, 2))))


def test_entities_and_references_are_numbered_by_kind():
    b = _placement() + _point(9, (0.01, 0, 0), 8) + _arc(1, 9, 9, 9)
    sk = spatial.read_spatial_sketch(b, 0, len(b), {})
    assert (len(sk.points), len(sk.lines), len(sk.arcs), len(sk.planes)) == (10, 3, 1, 2)
    assert [line.external for line in sk.lines] == [True, False, False]


def test_only_confirmed_relations_and_dimensions_are_kept():
    b = _placement()
    # the declared classes are wrong: the numbering has drifted
    sk = spatial.read_spatial_sketch(b, 0, len(b), {POINT: "sgLineHandle", LINE: "sgArcHandle"})
    assert sk.dims == [("D1", 0.04, [("point", 0), ("plane", 1)]), ("D2", 0.025, [("point", 0), ("line", 0)])]
    assert sk.unread == ["D3"]
    assert (13, [("line", 1), ("line", 2), ("point", 2)]) in sk.relations


def test_an_entity_is_not_related_to_itself():
    sk = spatial.SpatialSketch(points=[spatial.SpatialPoint(1, 1, True, (0, 0, 0), [])])
    assert not spatial._relation_holds(sk, 9, [("point", 0), ("point", 0)])


def test_hole_points_go_on_their_recorded_plane():
    b = _placement()
    sk = spatial.hole_placement("P", 0, spatial.read_spatial_sketch(b, 0, len(b), {}))
    (x, y, n), o = sk.plane
    assert n == (0, 1, 0) and o == (0, 0.03, 0)
    drilled = [k for k, flag in sk.point_flags.items() if flag == 2]
    places = [tuple(o[i] + sk.points[k][0] * x[i] + sk.points[k][1] * y[i] for i in range(3)) for k in drilled]
    assert places == [(0.04, 0.03, -0.01), (-0.02, 0.03, -0.07)]
    assert sk.construction == {0, 1, 2}
    assert sk.problems == ["3D sketch: dimension D3 not read"]


def test_placement_dimensions_drive_the_written_sketch():
    b = _placement()
    sk = spatial.hole_placement("P", 0, spatial.read_spatial_sketch(b, 0, len(b), {}))
    out = design.sketch_feature(sk, 1, True)["sketch"]
    assert [(p["name"], float(p["expr"])) for p in sk.params] == [("P_D1", 40.0), ("P_D2", 25.0)]
    assert {c["type"] for c in out["constraints"]} == {"distance_x", "point_line_distance", "horizontal", "vertical", "point_on_curve"}
    assert not sk.dims_skipped
    # the model edge a dimension is taken from stays where it is
    assert [p["id"] for p in out["points"] if p["fixed"]] == ["origin", "p5", "p6"]


def test_points_on_no_common_recorded_plane_are_left():
    b = _placement() + _point(9, (0.04, 0.5, 0))
    assert spatial.hole_placement("P", 0, spatial.read_spatial_sketch(b, 0, len(b), {})) is None


def test_free_points_and_lines_stay_in_model_space():
    b = b"".join((_point(1, (0.01, 0.02, 0.03), 0, (0,)), _point(2, (0.01, 0.05, 0.03), 0, (0,)),
                  _point(3, (-0.04, 0.01, 0.02)), _point(4, (0.3, 0, 0.1), 8), _point(NONE, (0.1, 0.1, 0.1)),
                  _line(1, 0, 1, construction=False), _plane(1, *RIGHT),
                  _dim("D1", 0.04, (POINT, 2), (PLANE, 0)), _dim("D2", 0.03, (LINE, 0)),
                  _relation(65, (LINE, 0)), _relation(9, (POINT, 0), (LINE, 0))))
    sk3 = spatial.read_spatial_sketch(b, 0, len(b), {POINT: "sgPointHandle"})
    sk = spatial.drawn_sketch("S", 0, sk3, [])
    assert sk.spatial_lines == [(0, (0.01, 0.02, 0.03), (0.01, 0.05, 0.03))]
    assert sk.spatial_points == [(2, (-0.04, 0.01, 0.02))]
    assert not sk.problems
    out = design.sketch_feature(sk, 1, True)["sketch"]
    assert [w["id"] for w in out["wires"]] == ["w1", "q3"]
    held = {c["param"]: c for c in out["wire_constraints"]}
    assert held["S_D1"]["plane"] == "yz" and held["S_D1"]["reversed"]     # the point is behind it
    assert held["S_D2"]["a"] == {"wire": "w1", "index": 0} and held["S_D2"]["b"] == {"wire": "w1", "index": 1}


def test_a_curve_of_unknown_kind_is_not_taken_for_a_line():
    b = b"".join((_point(1, (0.01, 0.02, 0.03), 0, (0,)), _point(2, (0.01, 0.05, 0.03), 0, (0,)),
                  _point(3, (0, 0, 0.01)), _line(1, 0, 1, construction=False)))
    sk = spatial.drawn_sketch("S", 0, spatial.read_spatial_sketch(b, 0, len(b), {}), [])
    assert not sk.spatial_lines and "unresolved" in sk.problems[0]


def test_a_plane_sketch_is_not_a_3d_one():
    b = _placement()
    assert spatial.is_spatial(b, 0, len(b))
    flat = b + b"\xf0\x3f" + bytes(8) + b"\x1e\0" + bytes(40)
    assert not spatial.is_spatial(flat, 0, len(flat))


def test_a_slash_is_kept_only_in_a_listed_hole_name():
    name = "CBORE for 3/8 Screw1"
    b = b"\1\x80\4\x80\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(20)
    rec = features.archive.Record(0, 1, features.HOLE, False)
    assert features._name(b, rec) is None
    assert features._name(b, rec, {name}) == name


def test_line_direction_relations_follow_the_model_axes():
    sk = spatial.SpatialSketch()
    ends = [(0, 0, 0), (0.1, 0, 0), (0, 0.1, 0), (0, 0, 0.1)]
    sk.points = [spatial.SpatialPoint(i + 1, 0, True, p, []) for i, p in enumerate(ends)]
    sk.lines = [spatial.SpatialCurve(i, 0, i, None, True, False) for i in (1, 2, 3)]
    for kind, line in ((64, 0), (65, 1), (50, 2)):
        assert [spatial._relation_holds(sk, kind, [("line", n)]) for n in range(3)] == [n == line for n in range(3)]
    assert math.isclose(spatial._apart("line", spatial._entity(sk, "line", 0), (0.5, 0.03, 0.04)), 0.05)
