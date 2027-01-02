from sw2sc import features
from sw2sc.design import _recorded_edge_circle_point, sketch_feature


def circle_sketch():
    sk = features.Sketch("Synthetic", 0)
    sk.points = {1: (.02, .01), 2: (.026, .01), 3: (.02, .016)}
    sk.raw_point_ids = [1, 2, 3]
    sk.point_flags = {1: 0, 2: 0, 3: 2}
    sk.record_circles = [(1, 2, True)]
    sk.relations = [(9, [[("point", 2), ("arc", 0)]])]
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    return sk


def test_recorded_model_circle_retains_point_incidence_without_profile_geometry():
    sk = circle_sketch()
    doc = sketch_feature(sk, 1)["sketch"]
    circle = next(i for i, c in enumerate(doc["curves"]) if c["id"] == "c1")
    assert doc["curves"][circle]["construction"]
    assert abs(doc["curves"][circle]["r"] - 6.) < 1e-9
    on = [c for c in doc["constraints"] if c["type"] == "point_on_curve"]
    assert len(on) == 2 and all(c["c"] == circle for c in on)
    points = {p["id"]: p for p in doc["points"]}
    assert points["p1"]["fixed"] and points["p2"]["fixed"]
    assert not points["p3"]["fixed"]
    curves = list(doc["curves"])
    count = len(curves)
    index = {1: 1, 2: 2, 3: 3}
    group = [("point", 2), ("arc", 0)]
    assert _recorded_edge_circle_point(sk, index, curves, group)
    assert len(curves) == count
    sk.points[3] = (.02, .017)
    assert _recorded_edge_circle_point(sk, index, curves, group) is None
    sk.points[3] = (.02, .016)
    sk.record_circles[0] = (1, 2, False)
    assert _recorded_edge_circle_point(sk, index, curves, group) is None
    sk.record_circles[0] = (1, 2, True)
    sk.curve_of[("arc", 0)] = "a1"
    assert _recorded_edge_circle_point(sk, index, curves, group) is None
