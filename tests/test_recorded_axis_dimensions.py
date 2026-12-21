from sw2sc import features
from sw2sc.design import _recorded_axis_distance, sketch_feature


def sketch(axis=0):
    sk = features.Sketch("synthetic", 0)
    swap = lambda p: p if axis == 0 else p[::-1]  # noqa: E731
    sk.points = {n: swap(p) for n, p in {
        1: (.03, .01), 2: (.03, .04), 3: (.06, .02),
        4: (.07, .02), 5: (0., .01), 6: (0., .04)}.items()}
    sk.point_order = [1, 2, 3, 4, 5, 6]
    sk.raw_point_ids = list(sk.point_order)
    sk.lines = [(1, 2)]
    sk.curve_of = {("line", 2): "l1"}
    sk.srec_geom = {("line", 2): (1, 2)}
    sk.relations = [(12, [[("line", 0), ("point", 5)]])]
    sk.dims = [("length", "sgLLDist", .03, [("sgLineHandle", 2), ("sgLineHandle", 0)])]
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    return sk


def read(sk, value=.03):
    return _recorded_axis_distance(sk, "sgLLDist", value, sk.dims[0][3], {1: 1, 2: 2})


def test_midpoint_witness_drives_both_axis_directions():
    for axis, kind in ((0, "distance_x"), (1, "distance_y")):
        sk = sketch(axis)
        assert read(sk) == {"type": kind, "p": 0, "q": 1}
        constraints = sketch_feature(sk, 1, True)["sketch"]["constraints"]
        assert any(c.get("param") == "synthetic_length" and c["type"] == kind for c in constraints)


def test_no_witness_or_conflicting_point_numbering_is_rejected():
    sk = sketch()
    sk.relations = []
    assert read(sk) is None
    sk = sketch()
    sk.points[6] = (.01, .04)
    assert read(sk) is None
    sk = sketch()
    sk.srec_geom[("line", 2)] = (3, 4)
    assert read(sk) is None
    assert read(sketch(), .02) is None


def test_ambiguous_or_recorded_reference_is_rejected():
    sk = sketch()
    sk.relations.append((12, [[("line", 0), ("point", 4)]]))
    assert read(sk) is None
    sk = sketch()
    sk.srec_geom[("line", 0)] = (5, 6)
    assert read(sk) is None
