"""Planar draft candidates require bounded record and prefix evidence."""
import struct
from types import SimpleNamespace
from unittest.mock import patch

from sw2sc import features  # initialise the reader modules
from sw2sc.drafts import _extrude_end_planes, planar_candidates, planar_selection, move_candidates, move_selection, recorded_draft, recorded_faces


def test_prefix_excludes_later_sketches_when_a_feature_is_pending():
    from sw2sc import verify
    tree = [SimpleNamespace(name=n, kind=k) for n, k in
            (("Sketch", "sketch"), ("Move", "move"), ("Later sketch", "sketch"))]
    with patch.object(verify.features, "design", return_value={"pending": "Move"}) as design:
        with patch.object(verify, "_evaluate_design", return_value={"volume": 1}):
            result, measured = verify._prefix("part", tree, {}, {}, True, {}, "Move", "cli", "tmp")
    assert design.call_args.args[1] == tree[:2]
    assert "pending" not in result
    assert measured == {"volume": 1}


def header(owner=42):
    return b"\x01\x80\0\0\x02\0\0\0\x40\0\0" + struct.pack("<II", owner, owner)


def ref(fid, value, tail):
    return b"\x01\x80\0\0\x02\x80\0\0" + struct.pack("<IIII", fid, 0, value, tail)


def test_move_face_reads_distinct_first_references_only():
    sources = [SimpleNamespace(fid=8, offset=0, kind="boss"),
               SimpleNamespace(fid=9, offset=0, kind="cut")]
    data = b"\0" + header() + ref(8, 11, 0xffffffff) + ref(9, 3, 0)
    data += header() + ref(9, 0, 0)
    assert move_selection(data, 1, len(data), sources) == ((8, 11, False), (9, 0, True))
    assert move_selection(data, 1, len(data) - 1, sources) == ()
    assert move_selection(data, 1, len(data), sources[:1]) == ()
    assert move_selection(data + header() + ref(9, 0, 0), 1, len(data) + len(header() + ref(9, 0, 0)), sources) == ()


def test_move_face_candidates_respect_sources_kinds_and_bounds():
    sources = [SimpleNamespace(fid=8, name="Boss"), SimpleNamespace(fid=9, name="Cut")]
    move = SimpleNamespace(move_selection=((8, 11, False), (9, 10, False), (9, 14, False)))
    prefix = {"features": [{"id": 2, "name": "Boss"}, {"id": 4, "name": "Cut"}]}
    faces = [{"name": f"F{i}:side:l{j}", "point": [i, j, 0], "plane_normal": [1, 0, 0]}
             for i, j in ((2, 1), (4, 1), (4, 2))]
    faces += [{"name": "F4:top", "point": [0, 0, 1], "plane_normal": [0, 0, 1]},
              {"name": "F4:side:a1", "point": [0, 0, 0], "plane_normal": None}]
    assert move_candidates(move, sources, prefix, faces) == [
        ([[2, 1, 0], [4, 1, 0], [4, 2, 0]], 1),
        ([[2, 1, 0], [4, 1, 0], [4, 2, 0]], -1)]
    assert move_candidates(move, sources, prefix, faces[:-3]) == []
    faces.extend({"name": f"F4:side:l{j}", "point": [0, j, 0], "plane_normal": [1, 0, 0]}
                 for j in range(3, 40))
    assert move_candidates(move, sources, prefix, faces) == []


def test_move_mode_requires_a_direction_and_a_line_reference_before_selections():
    from sw2sc.drafts import move_mode
    tags = {0x8123: "moDirectionSpec_c", 0x8124: "moLineRef_w"}
    named = b"moDirectionSpec_c\0moLineRef_w" + header()
    tagged = struct.pack("<H", 0x8123) + b"\0\0" + struct.pack("<H", 0x8124) + header()
    assert move_mode(named, 0, len(named), tags) == "translate"
    assert move_mode(tagged, 0, len(tagged), tags) == "translate"
    assert move_mode(b"moDirectionSpec_c\0moEdgeRef_w", 0, 31, tags) == "unsupported"
    assert move_mode(header() + named, 0, len(header() + named), tags) == "offset"
    assert move_mode(b"plain offset", 0, 12, tags) == "offset"


def test_move_direction_reference_is_not_a_selected_face():
    sources = [SimpleNamespace(fid=8, offset=0, kind="boss"),
               SimpleNamespace(fid=9, offset=0, kind="cut")]
    tags = {0x8123: "moDirectionSpec_c", 0x8124: "moLineRef_w"}
    for direction in (b"moDirectionSpec_c\0moLineRef_w", struct.pack("<HH", 0x8123, 0x8124)):
        data = b"\0" + direction + header() + ref(8, 11, 0xffffffff)
        data += header() + ref(9, 10, 0xffffffff) + header() + ref(9, 14, 0xffffffff)
        assert move_selection(data, 1, len(data), sources, tags) == ((9, 10, False), (9, 14, False))


def test_move_translation_leaves_tangent_planes_unchanged():
    sources = [SimpleNamespace(fid=8, name="Boss"), SimpleNamespace(fid=9, name="Cut")]
    move = SimpleNamespace(move_selection=((8, 11, False), (9, 10, False), (9, 14, False)),
                           move_translation=True)
    prefix = {"features": [{"id": 2, "name": "Boss"}, {"id": 4, "name": "Cut"}]}
    faces = [{"name": "F2:side:l1", "point": [1, 0, 0], "plane_normal": [1, 0, 0]},
             {"name": "F4:side:l1", "point": [0, 0, 1], "plane_normal": [0, 0, 1]},
             {"name": "F4:side:l2", "point": [0, 1, 1], "plane_normal": [0, 0, 1]}]
    candidates = move_candidates(move, sources, prefix, faces)
    assert ([[0, 0, 1], [0, 1, 1]], 1) in candidates
    assert ([[0, 0, 1], [0, 1, 1]], -1) in candidates
    assert all(points != [[1, 0, 0], [0, 0, 1], [0, 1, 1]] for points, _ in candidates)
    faces[2]["plane_normal"] = [0.6, 0, 0.8]
    assert move_candidates(move, sources, prefix, faces) == []
    faces[0]["plane_normal"] = [0, 0, 1]
    faces[2]["plane_normal"] = [0, 0, -1]
    assert move_candidates(move, sources, prefix, faces) == []


def test_selection_uses_one_end_and_distinct_sides_of_one_earlier_feature():
    features = [SimpleNamespace(fid=8, offset=0, kind="boss"),
                SimpleNamespace(fid=9, offset=0, kind="cut")]
    data = header() + ref(8, 3, 0xffffffff) + header() + ref(8, 0, 0) + header() + ref(8, 4, 0xffffffff)
    assert planar_selection(data, 0, len(data), features) is None
    features = [SimpleNamespace(fid=8, offset=-1, kind="boss"), SimpleNamespace(fid=9, offset=-1, kind="cut")]
    assert planar_selection(data, 0, len(data), features) == (8, 2, 8)
    mixed = header() + ref(8, 0, 0) + header() + ref(9, 3, 0xffffffff)
    assert planar_selection(mixed, 0, len(mixed), features) == (9, 1, 8)
    mixed += header() + ref(8, 4, 0xffffffff)
    assert planar_selection(mixed, 0, len(mixed), features) is None
    duplicate = header() + ref(8, 0, 0) + (header() + ref(8, 3, 0xffffffff)) * 2
    assert planar_selection(duplicate, 0, len(duplicate), features) is None


def test_candidates_use_only_planar_perpendicular_prefix_faces():
    features = [SimpleNamespace(fid=8, name="Boss")]
    draft = SimpleNamespace(draft_selection=(8, 1, 8))
    prefix = {"features": [{"id": 11, "name": "Boss"}]}
    faces = [{"name": "F11:start", "point": [0, 0, 0], "plane_normal": [0, 0, 1]},
             {"name": "F11:side:l1", "point": [2, 0, 1], "plane_normal": [1, 0, 0]},
             {"name": "F12:side:l2", "point": [0, 2, 1], "plane_normal": [0, 1, 0]}]
    assert len(planar_candidates(draft, features, prefix, faces)) == 2
    faces[1]["plane_normal"] = None
    assert planar_candidates(draft, features, prefix, faces) == []


def test_neutral_end_can_belong_to_an_earlier_extrude():
    features = [SimpleNamespace(fid=8, name="Side"), SimpleNamespace(fid=9, name="Neutral")]
    draft = SimpleNamespace(draft_selection=(8, 1, 9))
    prefix = {"features": [{"id": 11, "name": "Side"}, {"id": 12, "name": "Neutral"}]}
    faces = [{"name": "F12:top", "point": [0, 0, 0], "plane_normal": [0, 0, 1]},
             {"name": "F11:side:l1", "point": [2, 0, 1], "plane_normal": [1, 0, 0]}]
    assert len(planar_candidates(draft, features, prefix, faces)) == 2


def test_blind_extrude_ends_can_supply_a_consumed_neutral_plane():
    feature = {"type": "extrude", "sketch": 3, "extent": {
        "convention": "total_distance", "direction": "negative", "distance": "Depth"}}
    prefix = {"features": [{"type": "sketch", "id": 3, "plane": {"plane": {
        "origin": [0, 0, 25.4], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}}],
        "params": [{"name": "Depth", "expr": "101.6"}]}
    ends = _extrude_end_planes(feature, prefix)
    assert len(ends) == 2
    assert ends[0]["point"] == [0, 0, 25.4]
    assert abs(ends[1]["point"][2] + 76.2) < 1e-9
    feature["extent"]["through_all"] = True
    assert _extrude_end_planes(feature, prefix) == []
    feature["extent"].pop("through_all")
    feature["extent"]["start_offset"] = "2"
    assert _extrude_end_planes(feature, prefix) == []


def test_consumed_mixed_neutral_also_tries_the_sides_extrusion_ends():
    features = [SimpleNamespace(fid=8, name="Side"), SimpleNamespace(fid=9, name="Neutral")]
    draft = SimpleNamespace(draft_selection=(8, 1, 9))
    prefix = {"features": [
        {"id": 1, "type": "sketch", "plane": {"plane": {"origin": [0, 0, 127],
         "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}},
        {"id": 2, "type": "sketch", "plane": {"plane": {"origin": [0, 0, 25.4],
         "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}},
        {"id": 11, "name": "Side", "type": "extrude", "sketch": 1,
         "extent": {"convention": "total_distance", "direction": "positive", "distance": "152.4"}},
        {"id": 12, "name": "Neutral", "type": "extrude", "sketch": 2,
         "extent": {"convention": "total_distance", "direction": "negative", "distance": "101.6"}}]}
    faces = [{"name": "F11:side:l1", "point": [2, 0, 150], "plane_normal": [1, 0, 0]}]
    candidates = planar_candidates(draft, features, prefix, faces)
    assert {round(c[1][2], 5) for c in candidates} == {127, 279.4, 25.4, -76.2}
    assert len(candidates) == 8


def draft_record(reverse=0, form=3, count=2, points=((0.01, 0.0, 0.005), (0.0, 0.01, 0.005)), zeros=20):
    b = b"\x09" + header() + ref(8, 1, 0)
    b += struct.pack("<10d", -1, 1, 1, -1, 0, 0, 0.002, 0, 0, 1) + bytes(58)
    b += struct.pack("<IBIHIH", reverse, 0, form, 0, 1, count)
    b += header() + ref(7, 3, 0xffffffff) + header() + ref(7, 4, 0xffffffff)
    return b + bytes(zeros) + struct.pack("<I", 2) + b"".join(struct.pack("<3d", *p) for p in points)


def test_recorded_draft_reads_plane_direction_and_points():
    def read(**kw):
        b = draft_record(**kw)
        return recorded_draft(b, 1, len(b))
    assert read() == ([[10, 0, 5], [0, 10, 5]], [0, 0, 2], [0, 0, 1], [7, 7])
    assert read(zeros=12) == read()                     # the older form
    b = draft_record()
    at = b.index(header(), 2) + len(header())
    far = b[:at] + bytes(101) + b[at:]                  # a face named 120 bytes into its wrapper
    assert recorded_draft(far, 1, len(far)) == read()
    assert read(reverse=1)[2] == [0, 0, -1]
    assert read(reverse=2) is None                      # unknown direction word
    assert read(form=1) is None                         # another form of draft
    assert read(count=3) is None                        # count disagrees with the wrappers
    assert read(points=((0.01, 0.0, 0.005),) * 2) is None  # the same face twice
    assert read(points=((0.01, 0.0, 0.005),)) is None   # a point missing


def test_recorded_faces_stay_on_the_recorded_plane_and_source():
    draft = SimpleNamespace(draft_record=([[30, 1, 0]], [-5, 0, 0], [-1, 0, 0], [8]))
    prefix = {"features": [{"id": 11, "name": "Boss"}]}
    faces = [{"name": n, "point": p, "centroid": p, "plane_normal": [0, 0, 1]} for n, p in
             (("F11:start#1", [-1, 0, 0]), ("F11:start#2", [-4, 0, 0]),
              ("F11:end", [-4, 0, 9]), ("F12:start", [-5, 0, 0]))]
    sources = [SimpleNamespace(fid=8, name="Boss")]
    assert recorded_faces(draft, sources, prefix, faces) == [
        ([[-4, 0, 0]], [-5, 0, 0], [-1, 0, 0]), ([[-1, 0, 0]], [-5, 0, 0], [-1, 0, 0])]
    draft.draft_record = ([[30, 1, 0], [0, 0, 0]], *draft.draft_record[1:])
    assert recorded_faces(draft, sources, prefix, faces) == []


def test_recorded_draft_is_written_with_its_angle_as_a_parameter():
    f = features.Feature("draft", "Draft1", 0, "moDraft_c", draft_deg=5.0)
    pick = ([[10, 0, 5], [0, 10, 5]], [0, 0, 2], [0, 0, -1])
    result = features.design("Part", [f], {}, None, False, {"draft:Draft1": pick})
    draft = result["features"][0]
    assert draft["faces"] == pick[0] and draft["pull"] == [0, 0, -1]
    assert draft["angle"] == "Draft1_D1" and draft["neutral"]["plane"]["origin"] == [0, 0, 2]
    assert [p["expr"] for p in result["params"] if p["name"] == "Draft1_D1"] == ["5.0 deg"]
