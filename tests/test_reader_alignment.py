import math
import struct

import pytest

from plugin.tools.compare_features import collect_paths, py_feature
from sw2sc import archive
from sw2sc.features import Feature, Sketch, _mark_unread_sketches
from sw2sc.sketchread import (_complete_one_ended, _counted_centres, _curves_from_records, _handle_shift,
                             _kw_length, _loops, _read_ellipses,
                             _recover_ellipse_tags, _recover_unknown_curves,
                             _read_segments, _read_sketch_once, _symmetric_points)


def _named_node(name):
    # Node tag followed by a counted UTF-16 name, as in the object stream.
    return b"\x7f\x80\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(12)


def _class_record(cls, name=None):
    return (b"\xff\xff" + struct.pack("<HH", 0, len(cls)) + cls.encode("ascii")
            + (_named_node(name) if name else bytes(12)))


def _class_ref(number, name):
    return struct.pack("<H", 0x8000 | number) + _named_node(name)


def test_typed_resync_moves_classes_after_the_last_confirmed_record():
    stream = _class_record("moAlpha_c", "Original1") + _class_record("moBeta_c") + _class_ref(3, "Renamed")
    untyped = archive.records(stream, start=1, resync=True)
    typed = archive.records(stream, start=1, resync=True, types={"Original1": "Profile", "Renamed": "Profile"})
    assert untyped[-1].cls == "moBeta_c"
    assert [(r.cls, r.number) for r in typed] == [("moAlpha_c", 4), ("moBeta_c", 6), ("moAlpha_c", 7)]
    unrelated = archive.records(stream, start=1, resync=True, types={"Original1": "Profile", "Renamed": "Other"})
    assert unrelated[-1].cls == "moBeta_c"


def test_unique_saved_type_recovers_a_distant_unknown_tag():
    stream = _class_record("moAlpha_c", "Original1") + _class_ref(256, "Renamed")
    assert len(archive.records(stream, start=1, resync=True)) == 1
    typed = archive.records(stream, start=1, resync=True, types={"Original1": "Profile", "Renamed": "Profile"})
    assert typed[-1].cls == "moAlpha_c"
    assert archive._name_keys_at(_named_node("Renamed___EndTag___"), 0, {"Renamed___EndTag___": "Profile"}) == {"Renamed___EndTag___"}


def test_displayed_zero_length_does_not_use_a_denormal():
    unit = [None]
    assert _kw_length("0.00", struct.pack("<d", 1e-310), 0, 8, unit) == 0.0
    assert unit == [None]


def test_unknown_handle_with_ellipse_points_is_distinguished_from_its_axis():
    sk, _ = ellipse_sketch(0.4)
    by_tag = {120: [(1, [6, 7])], 121: [(2, [2, 3])]}
    tags = {}
    _recover_ellipse_tags(sk.points, by_tag, tags)
    assert tags == {120: "sgEllipseHandle"}
    assert list(by_tag) == [121]


def test_unknown_line_handles_require_shared_ends():
    points = {1: (0, 0), 2: (0.003, 0), 3: (0.004, 0.002), 4: (0.009, 0.005)}
    by_tag = {120: [(10, [1, 2]), (11, [2, 3]), (12, [3, 1])]}
    tags, curves, plain = {}, {}, [1, 2, 3]
    _recover_unknown_curves(points, by_tag, tags, curves, plain)
    assert tags[120] == "sgLineHandle"
    assert list(curves.values()) == [[1, 2], [2, 3], [3, 1]]
    assert not plain
    tags, curves, plain = {}, {}, [1, 2, 3]
    _recover_unknown_curves(points, {120: [(10, [1, 2]), (11, [3, 4])]}, tags, curves, plain)
    assert not tags and not curves and plain == [1, 2, 3]


def test_unknown_arc_handles_require_a_centre_and_a_shared_end():
    points = {1: (-0.003, 0), 2: (0.003, 0), 3: (0, -0.003)}
    tags, curves, plain = {}, {("sgLineHandle", 7): [1, 3]}, [2]
    _recover_unknown_curves(points, {120: [(10, [1, 2])]}, tags, curves, plain)
    assert tags[120] == "sgArcHandle"
    assert curves[("sgArcHandle", 10)] == [1, 2]
    assert not plain


def test_one_ended_line_uses_direction_and_construction_evidence():
    sk = Sketch("profile", 0, points={1: (0, 0), 2: (0.01, 0), 3: (0.003, 0.01)})
    sk.dropped = ["line 9 has 1 end points"]
    sk.relations = [(4, [[("line", 9)]])]
    _complete_one_ended(sk, {9: [1]}, [(10, 1, 2, 0)], 0)
    assert sk.lines == [(1, 2)]
    assert sk.construction == {0}
    assert sk.curve_of[("line", 9)] == "l1"
    assert not sk.dropped


def test_one_ended_line_does_not_guess_ambiguous_or_shifted_endpoints():
    sk = Sketch("profile", 0, points={1: (0, 0), 2: (0.01, 0), 3: (0.02, 0)})
    sk.dropped = ["line 9 has 1 end points"]
    sk.relations = [(4, [[("line", 9)]])]
    _complete_one_ended(sk, {9: [1]}, [], 0)
    assert not sk.lines
    _complete_one_ended(sk, {9: [1]}, [(10, 1, 2, 0)], 1)
    assert not sk.lines


def records(monkeypatch, *segs):
    """A square's points 1 to 4 and a fifth in its middle, and curve records by point position."""
    import sw2sc.sketchread as reader
    at = [(0, 0), (1, 0), (1, 1), (0, 1), (.5, .5)]
    free = (0, 0, 65535, 65535, 65535, 31)
    ents = [("P", n + 1, x, y, True) for n, (x, y) in enumerate(at)]
    ents += [("S", n + 1, a, c, flag, tail or free) for n, (a, c, flag, tail) in enumerate(segs)]
    monkeypatch.setattr(reader, "_entities", lambda *_a, **_k: ents)
    return {n + 1: xy for n, xy in enumerate(at)}


SQUARE = [(0, 1, 1, None), (1, 2, 1, None), (2, 3, 1, None), (3, 0, 0, None)]


def test_curve_records_add_what_a_one_ended_line_lacks(monkeypatch):
    points = records(monkeypatch, *SQUARE)
    sk = Sketch("profile", 0, points={k: points[k] for k in (1, 2, 3)}, lines=[(2, 3), (1, 2)],
                curve_of={("line", 7): "l1", ("line", 8): "l2"}, problems=["line 5 has 1 end points", "line 6 has 1 end points"])
    _curves_from_records(b"", sk, 0, 0, {5: [3], 6: [1]})
    # the curves read keep their numbers, and each end's line takes that end's
    assert sk.lines == [(2, 3), (1, 2), (3, 4), (4, 1)] and sk.construction == {3} and not sk.problems
    assert sk.curve_of == {("line", 7): "l1", ("line", 8): "l2", ("line", 5): "l3", ("line", 6): "l4"}
    assert sk.points[4] == (0, 1)


def test_curve_records_do_not_replace_valid_handles_for_a_one_ended_line(monkeypatch):
    points = records(monkeypatch, *SQUARE)
    for lines, partial in (([(1, 3)], {9: [2]}),                         # a line no record has
                           ([(1, 2), (2, 3), (3, 4)], {8: [1], 9: [4]})):   # fewer records than lines
        sk = Sketch("profile", 0, points=dict(points), lines=list(lines), problems=[f"line {n} has 1 end points" for n in partial])
        _curves_from_records(b"", sk, 0, 0, partial)
        assert sk.lines == lines and len(sk.problems) == len(partial)


def test_a_curve_record_puts_a_circle_round_its_centre(monkeypatch):
    arc = lambda centre: (centre, 65534, 0, 0, 0, 0)  # noqa: E731
    points = records(monkeypatch, (0, 1, 1, None), (2, 2, 1, arc(4)))
    sk = Sketch("profile", 0, points=dict(points), circles=[(2, 1.0)], curve_of={("arc", 3): "c1"}, problems=["line 9 has 1 end points"])
    _curves_from_records(b"", sk, 0, 0, {9: [1]})
    assert sk.circles == [(5, pytest.approx(.5 ** .5))] and sk.lines == [(1, 2)] and sk.curve_of[("arc", 3)] == "c1"
    # one that is an arc there: the records are taken as they are
    points = records(monkeypatch, (0, 1, 1, None), (1, 2, 1, arc(4)))
    sk = Sketch("profile", 0, points=dict(points), circles=[(4, 1.0)], problems=["line 9 has 1 end points"])
    _curves_from_records(b"", sk, 0, 0, {9: [1]})
    assert sk.arcs == [(2, 3, 5)] and not sk.circles and sk.lines == [(1, 2)]


@pytest.mark.parametrize("old,visible_during_completion", [(False, False), (True, True)])
def test_raw_points_are_deferred_while_completing_modern_handles(monkeypatch, old, visible_during_completion):
    import sw2sc.sketchread as reader
    def read_handles(sk, _curves):
        sk.points[1] = (0, 0)
        sk.problems.append("line 9 has 1 end points")
    monkeypatch.setattr(reader, "_counted_centres", read_handles)
    monkeypatch.setattr(reader, "_curves_from_records", lambda *_: None)
    monkeypatch.setattr(reader, "_entities", lambda *_, **_edges: [("P", 2, 0.01, 0, True)])
    seen = []
    monkeypatch.setattr(reader, "_complete_one_ended", lambda sk, *_: seen.append(2 in sk.points))
    sk = Sketch("profile", 0)
    _read_sketch_once(b"", {}, sk, 0, 0, old=old)
    assert seen == [visible_during_completion]
    assert sk.points[2] == (0.01, 0)


def test_used_sketch_with_only_points_remains_unresolved():
    points = Sketch("points", 0, points={1: (0, 0), 2: (1, 1)})
    curve = Sketch("curve", 0, points={1: (0, 0)}, circles=[(1, 2)])
    unused = Sketch("unused", 0, points={1: (0, 0)})
    hole = Sketch("placement", 0, points={1: (0, 0)})
    out = [Feature("sketch", s.name, 0, "sketch", sketch=s) for s in (points, curve, unused, hole)]
    out += [Feature("boss", "body", 1, "boss", profile="points"),
            Feature("cut", "opening", 2, "cut", profile="curve"),
            Feature("hole", "drill", 3, "hole", profile="placement")]
    _mark_unread_sketches(out)
    assert [(f.kind, f.reason) for f in out[:4]] == [
        ("tbd", "sketch curves not read"), ("sketch", ""), ("sketch", ""), ("sketch", "")]


def ellipse_sketch(angle):
    # Recorded centre, opposing axis endpoints, and two points on the ellipse.
    cp, major, minor = (0.013, -0.007), 0.006, 0.002
    ex, ey = math.cos(angle), math.sin(angle)

    def at(t):
        return (cp[0] + major * math.cos(t) * ex - minor * math.sin(t) * ey,
                cp[1] + major * math.cos(t) * ey + minor * math.sin(t) * ex)

    sk = Sketch("profile", 0)
    sk.points = {1: cp, 2: at(0), 3: at(math.pi), 4: at(math.pi / 2),
                 5: at(3 * math.pi / 2), 6: at(0.2), 7: at(2.5)}
    sk.lines = [(2, 3), (4, 5)]
    return sk, at


@pytest.mark.parametrize("angle", [0, 0.43, 1.9])
def test_whole_and_trimmed_ellipses_from_handle_points(angle):
    whole, _ = ellipse_sketch(angle)
    _read_ellipses(whole, {12: [6, 6]})
    assert len(whole.ellipses) == 1
    centre, major, radius = whole.ellipses[0]
    assert centre == 1
    assert math.dist(whole.points[centre], whole.points[major]) == pytest.approx(0.006)
    assert radius == pytest.approx(0.002)
    assert whole.construction == {0, 1}
    assert [ids for ids, _poly in _loops(whole)] == [["e1"]]

    trimmed, _ = ellipse_sketch(angle)
    _read_ellipses(trimmed, {12: [6, 7]})
    assert not trimmed.ellipses
    assert len(trimmed.conics) == 2
    assert trimmed.conics[0][1] == trimmed.conics[1][0]
    for a, b, apex, rho in trimmed.conics:
        assert a in trimmed.points and b in trimmed.points and apex in trimmed.points
        assert 0 < rho < 0.5
    trimmed.lines.append((7, 6))
    assert set(_loops(trimmed)[0][0]) == {"l3", "n1", "n2"}


def test_unfitted_ellipse_does_not_create_geometry():
    sk = Sketch("profile", 0, points={1: (0, 0), 2: (1, 0)})
    _read_ellipses(sk, {9: [2]})
    assert not sk.ellipses and not sk.conics
    assert len(sk.problems) == 1


def test_point_handle_shift_requires_dimension_evidence():
    sk = Sketch("profile", 0, points={2: (0, 0), 3: (0.003, 0), 4: (0.010, 0)})
    sk.dims = [("D1", "sgPntPntHorDist", 0.007, [("sgPointHandle", 1), ("sgPointHandle", 2)])]
    assert _handle_shift(sk, set()) == 1
    assert _handle_shift(sk, {4}) == 0
    sk.points[1] = (0, 0)
    assert _handle_shift(sk, set()) == 0


def test_counted_centres_replace_a_geometrically_ambiguous_arc_once():
    sk = Sketch("profile", 0, points={1: (-1, 0), 2: (1, 0), 3: (0, -1), 4: (0, 1)})
    sk.arcs = [(1, 2, 3), (1, 2, 3)]
    sk.centre_of = {3: 0, 4: 1}
    sk.curve_of = {("arc", 7): "a1", ("arc", 8): "a2"}
    _counted_centres(sk, {("sgArcHandle", 7): [1, 2], ("sgArcHandle", 8): [1, 2]})
    assert sk.arcs == [(1, 2, 4), (1, 2, 3)]


def test_counted_centres_preserve_a_recorded_centre_and_handle_circles():
    sk = Sketch("profile", 0, points={1: (0, 0), 2: (1, 0), 3: (2, 0), 4: (1, 1)})
    sk.circles = [(1, 1), (4, 1)]
    sk.centre_of = {1: 1, 3: 1, 4: 0}
    sk.curve_of = {("arc", 7): "c1", ("arc", 8): "c2"}
    _counted_centres(sk, {("sgArcHandle", 7): [2], ("sgArcHandle", 8): [2]})
    assert sk.circles == [(1, 1), (3, 1)]


def test_point_centre_count_is_read_after_its_handle_list():
    record = (struct.pack("<I", 19) + b"\xff\xff\x1f\x00" + bytes(24) + b"\xf0\x3f\x1e\x00"
              + struct.pack("<dd", 0.004, -0.006) + bytes(4)
              + struct.pack("<HH", 0, 3) + b"\xfe\xff\xff\xff" + bytes(8))
    sk = Sketch("profile", 0)
    _read_sketch_once(record, {}, sk, 0, len(record))
    assert sk.centre_of[19] == 3


def test_symmetric_relation_recovers_unlocated_point_about_recorded_axis():
    sk = Sketch("profile", 0, points={1: (0, 0), 2: (1e-310, 1e-309), 3: (0.005, 0.004),
                                     4: (0.001, 0.001), 5: (0.005, 0.001)})
    sk.relations = [(11, [[("point", 1), ("point", 2), ("line", 7)],
                           [("point", 3), ("point", 4), ("line", 7)]])]
    _symmetric_points(sk)
    assert sk.points[2] == pytest.approx((0.001, 0.004))
    assert sk.points[1] == (0, 0)


def test_symmetric_relation_preserves_origin_and_requires_evidence_for_unknown_handles():
    sk = Sketch("profile", 0, points={1: (0, 0), 2: (0, 0), 3: (0.005, 0.004),
                                     4: (0.001, 0.001), 5: (0.005, 0.001)})
    sk.relations = [(11, [[("?", 1), ("point", 2), ("line", 7)],
                           [("point", 3), ("point", 4), ("line", 7)],
                           [("point", 0), ("point", 2), ("line", 8)]])]
    _symmetric_points(sk)
    assert sk.points[1] == (0, 0)
    assert sk.points[2] == (0, 0)


def test_segment_flags_mark_existing_arcs_and_lines_only_after_validation():
    def segment(cid, a, b, flag):
        return struct.pack("<I", cid) + b"\xff\xff\x1f\x00\xf0\x3f" + bytes(8) + struct.pack("<HHH", a - 1, b - 1, flag)

    sk = Sketch("profile", 0, points={1: (0, 0), 2: (1, 0), 3: (1, 1), 4: (0, 1)},
                lines=[(1, 2), (2, 3)], arcs=[(3, 4, 1)])
    records = segment(1, 1, 2, 1) + segment(2, 2, 3, 1) + segment(3, 3, 4, 0)
    _read_segments(records, sk, 0, len(records), {})
    assert sk.arc_construction == {0}
    assert not sk.construction.intersection({0, 1})


def test_comparison_accepts_explicit_paths_and_projects_reader_fields(tmp_path):
    part = tmp_path / "part.sldprt"
    part.touch()
    assert collect_paths([str(tmp_path), str(part)]) == [str(part.resolve())]
    sk, _ = ellipse_sketch(0)
    _read_ellipses(sk, {12: [6]})
    projected = py_feature(Feature("sketch", "profile", 0, "sketch", sketch=sk))
    assert projected["sketch"]["ellipses"] == [list(sk.ellipses[0])]
    assert projected["sketch"]["handle_shift"] == 0
    assert projected["alt_thin_mm"] is None
