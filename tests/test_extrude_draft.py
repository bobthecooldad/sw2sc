"""An extrude's draft angles (KeyWords D3 and D4): read, written as driven tapers, leaning either way."""
import math
import struct

from sw2sc import design, features as F


def _part(**kw):
    sk = F.Sketch("S", 0)
    sk.points = {1: (0.0, 0.0)}
    sk.circles = [(1, 0.02)]
    sk.add_plane((((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.0)), "test")
    return [F.Feature("sketch", "S", 0, "x", sketch=sk), F.Feature("boss", "Boss", 1, "x", profile="S", depth_mm=8.0, **kw)]


def _written(feats, picks=None):
    d = design.design("t", feats, {}, fillets=picks)
    return next(x for x in d["features"] if x["type"] == "extrude")["extent"], {p["name"]: p for p in d["params"]}


def test_angles_are_read_exactly_and_lengths_are_not_angles():
    b = bytes(16) + struct.pack("<d", math.radians(12.25)) + bytes(16)
    assert F._extrude_drafts({"D1": "8", "D3": "12.3&#176;"}, b, 0, len(b)) == (math.degrees(math.radians(12.25)), None)
    assert F._extrude_drafts({"D3": "5\u00b0", "D4": "7\u00b0"}, b, 0, len(b)) == (5.0, 7.0)
    assert F._extrude_drafts({"D1": "8", "D3": "12"}, b, 0, len(b)) == ()
    assert F._extrude_drafts({}, b, 0, len(b)) == ()


def test_draft_uses_its_named_parameter_before_other_rounded_angles():
    def record(name, angle):
        return (b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(8)
                + b"\xff" * 4 + bytes(4) + b"\xff\xfe\xff\x00" + bytes(2)
                + struct.pack("<d", math.radians(angle)) + bytes(8))
    b = record("D4", 2.277714933) + record("D3", 2.0)
    assert math.isclose(F._extrude_drafts({"D3": "2°"}, b, 0, len(b))[0], 2.0)


def test_a_drafted_extrude_leans_in_or_out_by_its_own_dimension():
    feats = _part(draft_deg_sides=(20.0, None))
    ext, params = _written(feats)
    assert ext["taper"] == "-Boss_D3" and "taper2" not in ext
    assert (params["Boss_D3"]["expr"], params["Boss_D3"]["unit"]) == ("20.0 deg", "deg")
    assert _written(feats, {"draftout:Boss": True})[0]["taper"] == "Boss_D3"


def test_a_straight_extrude_has_no_taper():
    ext, params = _written(_part())
    assert "taper" not in ext and "Boss_D3" not in params


def test_each_side_keeps_its_own_draft():
    sides = dict(both_ways=True, depth_sides_mm=[("D1", 1, 8.0), ("D2", -1, 4.0)])
    ext, params = _written(_part(draft_deg_sides=(20.0, None), **sides))
    assert (ext["taper"], ext["taper2"]) == ("-Boss_D3", "0 deg") and "Boss_D4" not in params
    ext, params = _written(_part(draft_deg_sides=(20.0, 5.0), **sides))
    assert ext["taper2"] == "-Boss_D4" and params["Boss_D4"]["expr"] == "5.0 deg"
