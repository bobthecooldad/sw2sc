from sw2sc import features
from sw2sc.planes import inverse_rotation_origin


def test_plane_record_rejects_truncated_references():
    import struct
    from sw2sc.planes import _plane_record

    record = b"\x01\x80\x02\x80\x02\x00" + bytes(41) + b"\xff" * 16
    record += struct.pack("<II", 18000, 73)
    new_record = b"\xff\xff\x01\x00\x01\x00X" + record[2:]
    for data, is_new in ((record, False), (new_record, True)):
        start_ff = data.index(b"\xff" * 16)
        # Four FF bytes alone can also be a valid face reference.
        for end in list(range(start_ff + 4)) + list(range(start_ff + 16, len(data))):
            assert _plane_record(data[:end], 0, is_new) is None
        assert _plane_record(data, 0, is_new) == (73, len(data))
    assert _plane_record(record, -1, False) is None


def test_face_frame_accepts_axes_stored_as_columns():
    import math
    import struct
    from sw2sc.planes import _face_frame_at

    rows = ((-2 / 3, 2 / 15, 11 / 15), (2 / 3, -1 / 3, 2 / 3), (1 / 3, 14 / 15, 2 / 15))
    columns = tuple(zip(*rows))
    origin = (0.1, 0.2, 0.3)
    raw = struct.pack("<6dB9d", *origin, *columns[2], 1, *(v for row in rows for v in row))
    candidates = _face_frame_at(raw, 0)
    assert isinstance(candidates, list)
    near = lambda a, b: math.dist(a, b) < 1e-9
    assert any(near(frame[0], columns[0]) for frame, _ in candidates)
    assert any(near(frame[0], tuple(-v for v in columns[0])) for frame, _ in candidates)
    assert all(near(frame[2], columns[2]) and pos == origin for frame, pos in candidates)
    assert all(abs(sum(a * b for a, b in zip(frame[0], frame[2]))) < 1e-9 for frame, _ in candidates)


def test_complete_face_frame_checks_inverse_translation_and_prefers_columns():
    import struct
    from sw2sc.planes import _face_frame_at, _recorded_face_frame

    rows = ((0., 1., 0.), (0., 0., 1.), (1., 0., 0.))
    axes = tuple(zip(*rows))
    origin = (.2, .3, .4)
    translation = tuple(-sum(x * y for x, y in zip(a, origin)) for a in axes)
    def data(matrix=rows, normal=axes[2], flag=1, shift=translation):
        return struct.pack("<6dB12d", *origin, *normal, flag, *(x for r in matrix for x in r), *shift)
    raw = data()
    assert _recorded_face_frame(raw, 0) == (axes, origin)
    candidates = _face_frame_at(raw, 0)
    assert candidates == (axes, origin) or candidates[0] == (axes, origin)
    for raw in (raw[:-1], data(flag=2), data(normal=(0., 0., 1.)), data(shift=(0., 0., 0.)),
                data(matrix=((1., 0., 0.),) * 3)):
        assert _recorded_face_frame(raw, 0) is None
    assert _recorded_face_frame(data(), -1) is None


def test_recorded_rotation_retains_inverse_translation_and_transposed_frame():
    frame = ((1., 0., 0.), (0., 0., 1.), (0., -1., 0.))
    translation = (0., 0., -0.42545)
    assert inverse_rotation_origin(frame, translation) == (0., 0.42545, 0.)
    sketch = features.Sketch("Sketch", 0)
    sketch.add_plane((frame, translation), "rotation in the plane reference")
    sketch.add_plane((features.FRONT, (0., 0., 0.)), "face reference")
    original = list(sketch.planes)
    features._rotation_planes(sketch)
    transposed = tuple(zip(*frame))
    assert sketch.planes[:2] == original
    assert (frame, (0., 0.42545, 0.)) in [(f, t) for f, t, _ in sketch.planes]
    assert (transposed, (0., 0.42545, 0.)) in [(f, t) for f, t, _ in sketch.planes]
    assert len(sketch.planes) == 5


def test_zero_translation_does_not_add_inverse_candidates():
    sketch = features.Sketch("Sketch", 0)
    sketch.add_plane((features.FRONT, (0., 0., 0.)), "rotation in the plane reference")
    features._rotation_planes(sketch)
    assert len(sketch.planes) == 1


def test_absolute_plane_uses_its_recorded_origin():
    import struct
    from sw2sc.archive import Record
    from sw2sc.planes import _absolute_plane_origin, _plane_frames

    axes = ((0., 1., 0.), (0., 0., 1.), (1., 0., 0.))
    origin = (.2, .3, .4)
    prefix = b"\x00\x80\x01\x80\xff\xfe\xff\x01P\x00" + bytes(7) + b"\x40" + struct.pack("<H", 73)
    records = [Record(0, 1, "moRefPlane_c", False), Record(len(prefix), 2, "moAbsoluteRefPlnData_c", False)]

    def data(normal=axes[2], rotation=axes, translation=(-.3, -.4, -.2), flag=0):
        return (prefix + b"\x02\x80" + struct.pack("<6dB12d", *origin, *normal, flag,
                *(v for row in rotation for v in row), *translation) + bytes(16))

    t = len(prefix) + 2 + 49
    for translation in ((-.3, -.4, -.2), (-.4, -.2, -.3)):
        raw = data(translation=translation)
        assert _absolute_plane_origin(raw, records, 0, t) == origin
        ids, offsets = _plane_frames(raw, records)
        assert ids[73] == (axes, origin)
        assert offsets[0] == (axes, origin)
    for raw in (data(normal=(0., 0., 1.)), data(translation=(0., 0., 0.)),
                data(rotation=((1., 0., 0.),) * 3), data(flag=2), data()[:t + 95]):
        assert _absolute_plane_origin(raw, records, 0, t) is None
    assert _absolute_plane_origin(data(), [records[0], Record(len(prefix), 2, "other", False)], 0, t) is None


def test_named_plane_confirms_inverse_reference_translation():
    import struct
    from sw2sc.archive import Record
    from sw2sc.planes import _referenced_rotation_frame, _plane_from_ref, _plane_inside, _sketch_plane

    axes = ((0., 1., 0.), (0., 0., 1.), (1., 0., 0.))
    origin = (.2, .3, .4)
    translation = (-.4, -.2, -.3)
    named = (axes, origin)
    raw_frame = (axes, translation)
    record = b"\x01\x80\x02\x80\x02\x00" + bytes(41) + b"\xff" * 16
    record += struct.pack("<II", 18000, 73)
    t = len(record)
    data = record + struct.pack("<12d", *(c for row in axes for c in row), *translation) + bytes(16)
    ref = Record(0, 1, "moCompRefPlane_c", False)
    sketch = Record(len(data), 2, "moSketch_c", False)
    ids = {73: named}
    assert _referenced_rotation_frame(data, t, 73, ids) == [named, raw_frame]
    assert _plane_from_ref(data, [ref], ref, ids, {})[0] == [named, raw_frame]
    assert _plane_inside(data, [ref], 0, len(data), ids, {})[0] == [named, raw_frame]
    assert _sketch_plane(data, [ref, sketch], 1, ids, {})[0] == [named, raw_frame]

    # Missing, conflicting or already matching records must retain the raw frame.
    assert _referenced_rotation_frame(data, t, 74, ids) == raw_frame
    assert _referenced_rotation_frame(data, t, 0xFFFFFFFF, {0xFFFFFFFF: named}) == raw_frame
    assert _referenced_rotation_frame(data, t, 73, {73: (features.FRONT, origin)}) == raw_frame
    assert _referenced_rotation_frame(data, t, 73, {73: (axes, (.7, .8, .9))}) == raw_frame
    assert _referenced_rotation_frame(data, t, 73, {73: raw_frame}) == raw_frame
