import struct

from sw2sc import design, lofts
from sw2sc.archive import Record


def _rec(offset, cls):
    return Record(offset, 0, cls, False)


def test_loft_profiles_and_guides_are_the_sketches_its_records_name():
    b = bytearray(400)
    for at, sketch in ((40, 7), (100, 9), (200, 11), (260, 7)):
        struct.pack_into("<I", b, at + 12, sketch)
    recs = [_rec(40, "moCompProfile_c"), _rec(100, "moCompProfile_c"), _rec(160, "moWireContact_c"),
            _rec(200, "moCompProfile_c"), _rec(260, "moCompProfile_c")]
    assert lofts.read_loft(bytes(b), recs, 0, 400, {7, 9, 11}) == ([7, 9], [11])


class _Sketch:
    def __init__(self, lines):
        self.spatial_lines = lines


def test_guides_drawn_in_one_3d_sketch_are_chained_one_by_one():
    a, b, c, d, e, f = (0, 0, 0), (1, 1, 0), (0, 2, 0), (5, 0, 0), (6, 1, 0), (5, 2, 0)
    sk = _Sketch([(0, a, b), (3, f, e), (1, c, b), (2, d, e)])
    assert design._guide_curves(sk) == [["w1", "w2"], ["w4", "w3"]]


def test_a_circle_on_the_models_origin_kept_as_outside_geometry_names_the_displaced_origin():
    class Sketch:
        points = {1: (0.0, 0.0), 2: (-2.0, 0.0)}
        raw_point_ids = [2, 1]
        point_flags = {1: 0}
        circles = [(1, 0.07)]
    Sketch.points[1] = (-2.0, 0.0)
    assert design._displaced_origin(Sketch) == (-2.0, 0.0)
    Sketch.circles = []
    assert design._displaced_origin(Sketch) is None


def test_a_gusset_keeps_a_body_of_its_own():
    from sw2sc import extrudeends
    from sw2sc.features import GUSSET, Feature
    f = Feature("boss", "Gusset1", 0, GUSSET)
    extrudeends._annotate_merges(b"", [f], [0])
    assert f.own_body
