from sw2sc import design, features


def test_external_origin_and_circle_radius_record():
    sk = features.Sketch("S", 0)
    sk.points = {2: (0., 0.), 1: (.003, .004), 3: (0., 0.)}
    sk.point_order = [2, 1, 3]
    sk.raw_point_ids = [2, 1, 3]
    sk.point_flags = {2: 1, 1: 0}
    sk.circles = [(2, .005)]
    sk.circle_markers = {1}
    sk.origin_external = True
    sk.relations = [(9, [[("point", 0), ("point", 2)]])]
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    written = design.sketch_feature(sk, 1)["sketch"]
    assert len(written["points"]) == 2
    assert written["curves"][0]["c"] == 1
    assert any(c["type"] == "coincident" and c["p"] == 1 and c["q"] == 0
               for c in written["constraints"])
    sk.origin_external = False
    assert len(design.sketch_feature(sk, 1)["sketch"]["points"]) == 3
    sk.origin_external = True
    sk.point_flags[3] = 1
    assert design._external_origin_alias(sk) is None
    sk.point_flags.pop(3)
    sk.point_flags[1] = 1
    assert len(design.sketch_feature(sk, 1)["sketch"]["points"]) == 3


def test_pruning_preserves_and_renumbers_referenced_points():
    points = [{}, {}, {}, {}]
    curves = [{"type": "circle", "c": 3}]
    constraints = [{"type": "coincident", "p": 2, "q": 3}]
    design._prune_circle_markers(points, curves, constraints, {1, 2})
    assert len(points) == 3
    assert curves[0]["c"] == 2
    assert constraints[0]["p"] == 1 and constraints[0]["q"] == 2
