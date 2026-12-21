"""Angular dimensions follow the recorded value across line orientations."""
import math

from sw2sc import design, features


def angle_sketch(turn, value):
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.01, 0.), 3: (0., 0.),
                 4: (.01 * math.cos(turn), .01 * math.sin(turn))}
    sk.lines = [(1, 2), (3, 4)]
    sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
    sk.dims = [("D1", "sgAnglDim", value, [("sgLineHandle", 1), ("sgLineHandle", 2)])]
    return sk


def test_angle_uses_order_and_flip_to_preserve_the_saved_value():
    value = math.pi / 3
    for turn, order, flip in ((value, (0, 1), False), (-value, (1, 0), False),
                              (value + math.pi, (0, 1), True),
                              (math.pi - value, (1, 0), True)):
        sk = angle_sketch(turn, value)
        out = design.sketch_feature(sk, 1)
        c = out["sketch"]["constraints"][0]
        assert (c["type"], c["a"], c["b"], c["flip"]) == ("angle", *order, flip)
        assert not sk.dims_skipped
        assert sk.params[0]["expr"] == "60.0 deg"


def test_angle_rejects_inconsistent_or_degenerate_geometry():
    sk = angle_sketch(math.pi / 4, math.pi / 3)
    design.sketch_feature(sk, 1)
    assert sk.dims_skipped == ["D1 (sgAnglDim)"]
    sk = angle_sketch(math.pi / 3, math.pi / 3)
    sk.points[4] = sk.points[3]
    design.sketch_feature(sk, 1)
    assert sk.dims_skipped == ["D1 (sgAnglDim)"]
