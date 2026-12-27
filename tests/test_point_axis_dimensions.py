from sw2sc import features
from sw2sc.design import _recorded_point_axis_distance, sketch_feature


def axis_sketch(axis=1):
    sk = features.Sketch("synthetic", 0)
    xy = [(8, 9), (4, .002), (5, 0), (6, -.003), (7, .004)]
    sk.points = {i + 1: (p if axis == 1 else p[::-1]) for i, p in enumerate(xy)}
    sk.point_order = [1, 2, 3, 4, 5]
    sk.raw_point_ids = [2, 4, 5, 3]
    sk.origin_external = True
    sk.relations = [(4 if axis == 1 else 5, [[("line", 99)]]),
                    (9, [[("line", 99), ("point", 3)]])]
    sk.dims = [(f"D{i + 1}", "sgPntLineDist", v,
                [("sgPointHandle", i), ("sgLineHandle", 99)])
               for i, v in enumerate((.002, .003, .004))]
    return sk


def read(sk, n=0):
    _name, cls, value, handles = sk.dims[n]
    return _recorded_point_axis_distance(sk, cls, value, handles, {i: i for i in sk.points})


def test_point_axis_distances_require_complete_independent_evidence():
    for axis in (0, 1):
        sk = axis_sketch(axis)
        kind = "distance_x" if axis == 0 else "distance_y"
        assert read(sk, 0) == {"type": kind, "p": 0, "q": 2}
        assert read(sk, 1) == {"type": kind, "p": 4, "q": 0}
        assert read(sk, 2) == {"type": kind, "p": 0, "q": 5}
        sk.planes = [(((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), "synthetic")]
        out = sketch_feature(sk, 1)
        assert {c["param"] for c in out["sketch"]["constraints"] if "param" in c} >= {
            "synthetic_D1", "synthetic_D2", "synthetic_D3"}


def test_point_axis_distances_reject_conflicts_and_ambiguous_numbering():
    for case in ("origin", "direction", "incidence", "conflict", "record", "single",
                 "equal", "value", "ambiguous", "raw", "other_class"):
        sk = axis_sketch()
        if case == "origin":
            sk.origin_external = False
        elif case == "direction":
            sk.relations.pop(0)
        elif case == "incidence":
            sk.relations.pop()
        elif case == "conflict":
            sk.relations.append((5, [[("line", 99)]]))
        elif case == "record":
            sk.srec_geom[("line", 99)] = (1, 2)
        elif case == "single":
            sk.dims = sk.dims[:1]
        elif case == "equal":
            sk.dims = [(n, c, .002, h) for n, c, _v, h in sk.dims]
        elif case == "value":
            n, c, _v, h = sk.dims[0]
            sk.dims[0] = (n, c, .012, h)
        elif case == "ambiguous":
            sk.points[6] = sk.points[2]
            sk.point_order = [6, 4, 5, 3]
        elif case == "raw":
            sk.raw_point_ids[0] = None
        else:
            n, _c, v, h = sk.dims[0]
            sk.dims[0] = (n, "sgLLDist", v, h)
        assert read(sk) is None, case
