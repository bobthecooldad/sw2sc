import struct
from sw2sc.archive import Record
from sw2sc.features import Feature, Sketch, _split_profile


def wrapper(fid, nested=False, marker=18000):
    data = bytearray(89 + (2 if nested else 0))
    if nested:
        data[:2] = b"\x82\x82"
    p = 2 if nested else 0
    data[p:p+4] = b"\x2e\x80\x02\x00"
    struct.pack_into("<II", data, p + 81, marker, fid)
    return bytes(data)


def feature(name, fid):
    sk = Sketch(name, 0)
    sk.lines = [(1, 2)]
    return Feature("sketch", name, 0, "sketch", sketch=sk, fid=fid)


def test_split_profile_uses_explicit_prior_sketch():
    fs = [feature("first", 11), feature("last", 12)]
    for nested in (False, True):
        blob = bytes(6) + wrapper(11, nested)
        records = [Record(0, 0, "moSplit_c", False), Record(4, 1, "moCompProfile_c", False)]
        assert _split_profile(blob, records, 0, len(blob), fs) == (True, None if nested else "first")


def test_split_profile_rejects_ambiguous_truncated_and_unresolved_records():
    fs = [feature("first", 11), feature("second", 12)]
    records = [Record(0, 0, "moSplit_c", False), Record(4, 1, "moCompProfile_c", False)]
    for payload in (wrapper(99), wrapper(11, marker=7), wrapper(11)[:50]):
        blob = bytes(6) + payload
        assert _split_profile(blob, records, 0, len(blob), fs) == (True, None)
    first = bytes(6) + wrapper(11)
    blob = first + bytes(2) + wrapper(12)
    records.append(Record(len(first), 2, "moCompProfile_c", False))
    assert _split_profile(blob, records, 0, len(blob), fs) == (True, None)
    assert _split_profile(blob, records[:1], 0, len(blob), fs) == (False, None)
    assert _split_profile(first, records[:2], 0, 30, fs) == (True, None)
    assert _split_profile(first, records[:2], 0, len(first), fs + [feature("duplicate", 11)]) == (True, None)



def test_split_face_uses_first_named_face_and_rejects_unknown_or_conflicting_wrappers():
    from sw2sc.features import _split_face_ref
    def face(fid, value, following):
        return bytes.fromhex("11 80 00 00 22 80 00 00") + struct.pack("<IIII", fid, 0, value, following)
    fs = [Feature("boss", "first", 0, "boss", fid=11), Feature("cut", "second", 0, "cut", fid=12)]
    records = [Record(0, 0, "moSplit_c", False), Record(4, 1, "moSingleFaceRef_w", False)]
    blob = bytes(6) + face(11, 0, 0) + face(12, 4, 0)
    assert _split_face_ref(blob, records, 0, len(blob), fs) == (True, ("end", 11, 0))
    assert _split_face_ref(blob, records, 0, len(blob), fs[1:]) == (True, None)
    assert _split_face_ref(blob, records, 0, 15, fs) == (True, None)
    second_at = len(blob)
    blob += bytes(2) + face(12, 4, 0)
    records.append(Record(second_at, 2, "moSingleFaceRef_w", False))
    assert _split_face_ref(blob, records, 0, len(blob), fs) == (True, None)
    assert _split_face_ref(blob, records[:1], 0, len(blob), fs) == (False, None)



def test_split_face_tools_require_one_corroborated_plane(monkeypatch):
    from sw2sc import verify
    base = Feature("boss", "base", 0, "boss", fid=11)
    split = Feature("split", "split", 1, "split", mirror_face=("end", 11, 1))
    prefix = {"features": [{"id": 2, "name": "base", "type": "extrude"}]}
    monkeypatch.setattr(verify.features, "design", lambda *a: prefix.copy())
    faces = [
        {"name": "F2:start", "plane_normal": [0, 0, -1], "centroid": [0, 0, 0]},
        {"name": "F2:top", "plane_normal": [0, 0, 1], "centroid": [0, 0, 5]},
        {"name": "F2:top", "plane_normal": [0, 0, 1], "centroid": [3, 0, 5]},
    ]
    monkeypatch.setattr(verify, "_body_faces", lambda *a: faces)
    args = (split, [base, split], {}, {}, False, {}, "part", "cli", "tmp")
    result = verify._split_face_tools(*args)
    assert len(result) == 1 and result[0]["plane"]["origin"][2] == 5
    split.mirror_face = ("side", 11, 4)
    faces[:] = [
        {"name": "F2:side:l1", "plane_normal": [1, 0, 0], "centroid": [0, 0, 0]},
        {"name": "F2:side:l2", "plane_normal": [0, 1, 0], "centroid": [0, 0, 0]},
    ]
    assert verify._split_face_tools(*args) == []


def test_split_curved_face_requires_a_unique_surface_and_one_body(monkeypatch):
    from sw2sc import verify
    base = Feature("boss", "base", 0, "boss", fid=11)
    split = Feature("split", "split", 1, "split", mirror_face=("side", 11, 4))
    prefix = {"features": [{"id": 2, "name": "base", "type": "extrude"}]}
    monkeypatch.setattr(verify.features, "design", lambda *a: prefix.copy())
    faces = [{"name": "F2:side:c1", "plane_normal": None, "surface_type": "cylinder",
              "point": [2, 0, 3]}]
    monkeypatch.setattr(verify, "_body_faces", lambda *a: faces)
    result = {"bodies": ["body"], "errors": []}
    monkeypatch.setattr(verify, "_evaluate_design", lambda *a: result)
    args = (split, [base, split], {}, {}, False, {}, "part", "cli", "tmp")
    assert verify._split_face_tools(*args) == [{"tool": {"body": "body", "point": [2, 0, 3]}}]
    result["bodies"].append("other")
    assert verify._split_face_tools(*args) == []
    result["bodies"].pop()
    result["errors"].append("failed")
    assert verify._split_face_tools(*args) == []
    result["errors"].clear()
    faces.append({"name": "F2:side:l1", "plane_normal": [1, 0, 0],
                  "centroid": [0, 0, 0], "surface_type": "plane"})
    assert verify._split_face_tools(*args) == []
    faces.pop(0)
    faces.append({"name": "F2:side:l2", "plane_normal": [0, 1, 0],
                  "centroid": [0, 0, 0], "surface_type": "plane"})
    assert verify._split_face_tools(*args) == []
    faces[:] = [{"name": "F2:side:c1", "surface_type": "cylinder", "point": [float("nan"), 0, 3]}]
    assert verify._split_face_tools(*args) == []


def test_split_profile_accepts_individual_curves_and_ignores_construction():
    from sw2sc.features import split_curve_ids, _single_split_curve
    records = [Record(0, 0, "moSplit_c", False), Record(4, 1, "moCompProfile_c", False)]
    blob = bytes(6) + wrapper(11)
    f = feature("path", 11)
    sk = f.sketch
    sk.lines = [(1, 2)]
    sk.construction.add(0)
    sk.arcs = [(3, 4, 5)]
    sk.circles = [(6, 0.001)]
    sk.construction_circles.add(0)
    assert split_curve_ids(sk) == ["a1"]
    assert _single_split_curve(sk)
    assert _split_profile(blob, records, 0, len(blob), [f]) == (True, "path")
    sk.arc_construction.add(0)
    assert split_curve_ids(sk) == []
    assert _split_profile(blob, records, 0, len(blob), [f]) == (True, None)
    sk.construction_circles.clear()
    assert split_curve_ids(sk) == ["c1"]
    assert _single_split_curve(sk)
    sk.spatial_lines.append((0, (0, 0, 0), (1, 0, 0)))
    assert not _single_split_curve(sk)
