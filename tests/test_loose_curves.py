"""Generic profile geometry for construction curves crossing holes."""
from sw2sc import features
from sw2sc.design import _loose_curves, sketch_feature


def profile():
    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0, 0, 0)), "synthetic")
    sk.points.update({1: (0, 0), 2: (.04, 0), 3: (.04, .04), 4: (0, .04),
                      5: (.02, .02), 6: (.04, .02)})
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1), (5, 6)]
    sk.circles = [(5, .005)]
    return sk


def test_unused_curve_crossing_a_hole_becomes_construction():
    sk = profile()
    out = [sketch_feature(sk, 1, False),
           {"id": 2, "type": "extrude", "sketch": 1,
            "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]}}]
    _loose_curves(out, {"Profile": 1}, {"Profile": sk})
    curves = {c["id"]: c for c in out[0]["sketch"]["curves"]}
    assert curves["l5"]["construction"]
    assert not any(curves[f"l{k}"]["construction"] for k in range(1, 5))


def test_shared_axis_and_curves_inside_a_hole_are_unchanged():
    sk = profile()
    sketch = sketch_feature(sk, 1, False)
    extrude = {"id": 2, "type": "extrude", "sketch": 1,
               "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]}}
    revolve = {"id": 3, "type": "revolve", "sketch": 1, "axis": "l5"}
    out = _loose_curves([sketch, extrude, revolve], {"Profile": 1}, {"Profile": sk})
    assert not next(c for c in out[0]["sketch"]["curves"] if c["id"] == "l5")["construction"]
    sk.points[6] = (.022, .02)
    out = _loose_curves([sketch_feature(sk, 1, False), extrude], {"Profile": 1}, {"Profile": sk})
    assert not next(c for c in out[0]["sketch"]["curves"] if c["id"] == "l5")["construction"]


def test_default_writer_applies_construction_after_profile_selection():
    sk = profile()
    feats = [features.Feature("sketch", "Profile", 0, "", sketch=sk),
             features.Feature("boss", "Pad", 1, "", profile="Profile", depth_mm=4)]
    d = features.design("Part", feats, {}, {}, False, {})
    curves = next(g for g in d["features"] if g["type"] == "sketch")["sketch"]["curves"]
    assert next(c for c in curves if c["id"] == "l5")["construction"]
