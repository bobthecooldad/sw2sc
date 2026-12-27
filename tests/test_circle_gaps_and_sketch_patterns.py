"""The gap between two circles, one of them on a model edge, and a sketch pattern whose number of
copies is a dimension. Synthetic records and sketches."""
import math
import struct
import sys
from pathlib import Path

import pytest

from sw2sc import design, features, sketchread, verify

sys.path.insert(0, str(Path(__file__).parents[1] / "plugin" / "tools"))
import check_dimensions  # noqa: E402

P, L, A = "sgPointHandle", "sgLineHandle", "sgArcHandle"
CLI = verify.find_cli()


def record(cid, body, refers=False):
    """A point or curve record of a stream without the 8 zero bytes before its values."""
    head = struct.pack("<I", cid) + b"\xff\xff\x1f\0\3" + b"\xff" * 8 + b"\0\0\x80\xbf" + bytes(16) + b"\x80\xbf"
    return head + (b"\xca\x80" + b"\7" * 60 if refers else bytes(20)) + b"\xf0?" + body


def point(pid, x, y):
    return record(pid, b"\x1e\0" + struct.pack("<dd", x, y) + bytes(20))


def curve(cid, a, c, centre=None, refers=False):
    tail = (0xFFFE, 0xFFFF) if centre is None else (centre, 0xFFFE)
    return record(cid, struct.pack("<4Hd4x6H", a, c, 0 if refers else 1, 0, -1., *tail, 0, 0, 0, 0) + bytes(8), refers)


def test_circles_are_numbered_among_themselves_and_one_on_a_model_edge_is_among_them():
    pts = {10: (0., 0.), 20: (.1, 0.), 30: (.06, 0.), 40: (0., .05)}
    b = b"".join(point(pid, *uv) for pid, uv in pts.items())
    b += curve(1, 1, 2) + curve(2, 2, 2, 0) + curve(3, 1, 3, 0) + curve(9, 3, 3, 0, refers=True)
    ents = sketchread._entities(b, 0, len(b), edges=True)
    assert sketchread._record_circles(ents, list(pts), pts) == [(10, 30, False), None, (10, 40, True)]   # the second no arc
    assert sketchread._record_lines(ents, list(pts), pts) == [(20, 30, False, False), None, None, None]
    # not asked for, the one on the edge is the unlocated point it always was
    assert [x[4] for x in sketchread._entities(b, 0, len(b)) if x[0] == "P"] == [True] * 4 + [False]


def rings(edge=True):
    sk = features.Sketch("S", 0)
    sk.points = {1: (.02, .01), 2: (.06, .01), 3: (.02, .01), 4: (.02, .06), 5: (.12, .01), 6: (.15, .01)}
    sk.raw_point_ids, sk.point_flags = [1, 2, None, 3, 4, 5, 6], dict.fromkeys(range(1, 7), 0)
    sk.circles = [(1, .04), (5, .03)] + ([] if edge else [(3, .05)])
    sk.record_circles = [(1, 2, False), (5, 6, False), (3, 4, edge)]
    sk.curve_of = {("arc", 0): "c1", ("arc", 1): "c2"}
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    return sk


def states(*rows):
    """Parameter records: name, value, then handles by (tag, number)."""
    out = b""
    for name, value, *handles in rows:
        out += b"\x99\x87\0\0\0\0\x88\x88\4\x80" + b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(8)
        out += b"\xff" * 4 + bytes(4) + b"\xff\xfe\xff\0\0\0" + struct.pack("<d", value)
        out += b"".join(struct.pack("<HH", *h) + b"\xff\xff\xff\xff\0\0\0\0" for h in handles)
    return out


def test_two_circles_with_one_centre_are_as_far_apart_as_their_edges():
    C = 0x8030
    raw = states(("D1", .01, (C, 0), (C, 2)), ("D2", .1, (C, 1), (C, 2)), ("D3", .1, (C, 1), (0x8010, 0)))
    for edge in (True, False):
        sk = rings(edge)
        sketchread._current_dimensions(raw, {C: A}, sk, 0, len(raw))
        assert sk.measured == {"D1": ("sgPntPntDist", [(A, 0), (A, 2)]), "D2": ("sgPntPntDist", [(P, 5), (P, 3)]),
                               "D3": ("sgPntPntDist", [(P, 5), (P, 0)])}
        doc = design.sketch_feature(sk, 1)["sketch"]
        assert sk.dims_skipped == []
        gap = next(c for c in doc["constraints"] if c.get("param") == "S_D1")
        ids = [c["id"] for c in doc["curves"]]
        assert (gap["type"], ids[gap["a"]], ids[gap["b"]], gap["circles"], gap["value"]) == ("circle_circle_distance", "c1", "c3", "nested", 10.)
        fixed = {p["id"] for p in doc["points"] if p["fixed"]}
        on = [(doc["points"][c["p"]]["id"], ids[c["c"]]) for c in doc["constraints"] if c["type"] == "point_on_curve"]
        assert (fixed, on) == (({"origin", "p3", "p4"}, [("p4", "c3")]) if edge else ({"origin"}, []))
        assert doc["curves"][2]["construction"] is edge
        # written again it is the same: no second circle on the edge
        again = design.sketch_feature(sk, 1)["sketch"]
        assert [len(again[k]) for k in ("curves", "points", "constraints")] == [len(doc[k]) for k in ("curves", "points", "constraints")]
    # neither the gap nor anything else
    sk = rings()
    raw = states(("D1", .02, (C, 0), (C, 2)))
    sketchread._current_dimensions(raw, {C: A}, sk, 0, len(raw))
    assert sk.measured == {}


def test_a_parameter_that_holds_a_whole_number():
    def number(name, n, text=True):
        return (b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(8) + b"\xff" * 4 + bytes(4)
                + (b"\xff\xfe\xff\0" if text else b"") + bytes(2) + struct.pack("<I", n) + b"\0\0\0\x35" + bytes(8))
    raw = number("D1", 6) + number("D2", 24, text=False) + number("D1", 7) + states(("D3", .25)) + number("D4", 1) + number("D5", 501)
    assert sketchread._whole_numbers(raw, 0, len(raw)) == {"D2": 24, "D1": 7}


def around(count=6, step=None, centre=(.01, .02), mirrored=False):
    """Two seeds, a big and a small circle, and their copies about a point of the sketch."""
    sk = features.Sketch("S", 0)
    sk.points = {1: centre}
    turn = (step or 2 * math.pi / count) * (-1 if mirrored else 1)
    for i in range(count):
        for k, (r, at) in enumerate(((.06, .3), (.05, .7))):
            sk.points[2 * i + k + 2] = (centre[0] + r * math.cos(at + i * turn), centre[1] + r * math.sin(at + i * turn))
            sk.circles.append((2 * i + k + 2, (.004, .002)[k]))
    sk.curve_of = {("arc", n): f"c{n + 1}" for n in range(2 * count)}
    sk.relations = [(57, [[("arc", k), ("arc", 2 * i + k)]]) for i in range(1, count) for k in (0, 1)]
    sk.relations += [(57, [[("arc", 2 * count - 2 + k), ("arc", 2 + k)]]) for k in (0, 1)]
    sk.counts = {"D2": count}
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    return sk


def test_a_sketch_pattern_keeps_its_number_of_copies():
    for mirrored in (False, True):
        sk = around(mirrored=mirrored)
        doc = design.sketch_feature(sk, 1)["sketch"]
        (pattern,) = doc["patterns"]
        assert pattern["entities"] == ["c1", "c2"] and pattern["count_expression"] == "S_D2"
        assert pattern["kind"] == {"type": "circular", "center": "p1", "count": 6, "angle": 360., "alignment": "right", "reversed": mirrored}
        assert [i["curves"] for i in pattern["instances"]] == [[f"c{2 * i + 1}", f"c{2 * i + 2}"] for i in range(1, 6)]
        assert pattern["instances"][0]["points"] == [["p2", "p4"], ["p3", "p5"]]
        # it takes the place of the equal radii, and every constraint of it is its own
        kinds = [c["type"] for c in doc["constraints"]]
        assert kinds.count("equal") == 0 and kinds.count("pattern_point") == kinds.count("pattern_radius") == 10
        assert [c["id"] for c in doc["constraints"]] == [f"k{n + 1}" for n in range(len(kinds))]
        assert sorted(k for i in pattern["instances"] for k in i["constraints"]) == sorted(c["id"] for c in doc["constraints"])
        assert sk.params == [{"name": "S_D2", "expr": "6", "model": True, "unit": ""}] and doc["counters"]["pat"] == 1


def test_no_pattern_is_written_that_the_records_do_not_bear_out():
    whole = around()
    cases = [around(step=.9), around(), around(), around(), around(), around()]
    cases[1].counts = {"D2": 7}                                 # another number
    cases[2].counts = {"D2": 6, "D3": 6}                        # which of two is not known
    del cases[3].relations[3]                                   # a copy not linked
    cases[4].circles[5] = (cases[4].circles[5][0], .003)        # a copy of another size
    del cases[5].points[1]                                      # no point to turn about
    for sk in cases:
        doc = design.sketch_feature(sk, 1)["sketch"]
        assert "patterns" not in doc and sk.params == [] and doc["counters"].get("pat") is None or sk is cases[3]
    # the other seed's copies are all linked
    assert cases[3].patterns[0]["entities"] != ["c1", "c2"] and design.sketch_feature(whole, 1)["sketch"]["patterns"]


def cut(sk, loops):
    sketch = design.sketch_feature(sk, 1)
    extrude = {"id": 2, "name": "E", "type": "extrude", "sketch": 1, "suppressed": False, "operation": "new_body",
               "profiles": {"type": "curves", "loops": loops},
               "extent": {"convention": "total_distance", "direction": "positive", "distance": "3"}}
    out = [sketch, extrude]
    design._patterned_profiles(out)
    return {"format": "solidcraft/28", "name": "T", "units": "mm", "params": sk.params, "features": out, "next_id": 3}


def test_a_whole_pattern_is_extruded_as_the_area_drawn():
    each = [[f"c{n + 1}"] for n in range(12)]
    assert cut(around(), each)["features"][1]["profiles"] == {"type": "drawn_material"}
    assert cut(around(), each[1:])["features"][1]["profiles"]["type"] == "curves"        # not all of it
    sk = around()
    sk.circles = [(c, 10 * r) for c, r in sk.circles]                                    # they overlap
    assert cut(sk, each)["features"][1]["profiles"]["type"] == "curves"
    sk = around()
    sk.counts = {}
    assert cut(sk, each)["features"][1]["profiles"]["type"] == "curves"                  # no pattern


@pytest.mark.skipif(not CLI, reason="needs solidcraft-cli")
def test_a_changed_number_of_copies_and_gap_change_the_solid(tmp_path):
    def volume(doc, name, **change):
        path = check_dimensions.common.write_design(tmp_path / f"{name}.solidcraft", doc)
        report = check_dimensions.common.evaluate(CLI, path, change)
        assert not check_dimensions.common.problems(report)
        return sum(b["volume_mm3"] for b in report["bodies"])
    doc = cut(around(), [[f"c{n + 1}"] for n in range(12)])
    one = 3 * math.pi * (4 ** 2 + 2 ** 2)
    for count in (6, 7, 3):
        assert volume(doc, "copies", S_D2=str(count)) == pytest.approx(count * one, rel=1e-6)
    sk = rings()
    sk.dims, sk.measured = [("D1", "sgPntPntDist", .01, [(A, 0), (A, 2)])], {"D1": ("sgPntPntDist", [(A, 0), (A, 2)])}
    doc = cut(sk, [["c1"]])
    for gap in (10, 5, 20):     # inside the edge's circle, 50 mm
        assert volume(doc, "gap", S_D1=str(gap)) == pytest.approx(3 * math.pi * (50 - gap) ** 2, rel=1e-6)


def test_the_check_expects_a_listed_number_of_copies():
    source = [{"kind": "sketch", "name": "S", "sketch": {"dims": [], "counts": {"D2": 6, "D9": 4}}}]
    assert check_dimensions.source_dimensions(source) == [("S_D2", 6, "count", "S", None), ("S_D9", 4, "count", "S", None)]
    assert check_dimensions.misread([("S_D2", 6, "count", "S", None)], {"S_D2": "6"}) == {}
    assert check_dimensions.misread([("S_D2", 6, "count", "S", None)], {"S_D2": "8"})["S_D2"][0] == "outdated"
