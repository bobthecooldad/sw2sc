"""Synthetic records for the independently read sketch lettering layout."""
import struct
from types import SimpleNamespace

from sw2sc import design, features, sketchtext


def wide(s):
    return b"\xff\xfe\xff" + bytes([len(s)]) + s.encode("utf-16le")


def header(name):
    raw = name.encode("ascii")
    return b"\xff\xff" + struct.pack("<HH", 1, len(raw)) + raw


def record(mode=1, broken=False):
    data = header("sgTextHandle") + b"\0\0\xff\xff\xff\xff" + bytes(16)
    data += header("moDimText_c") + wide("R") + struct.pack("<dddI", 1., 2., 0., mode)
    if mode == 1:
        data += struct.pack("<H", 0x8010) + wide("Example font")
        data += struct.pack("<dI", .008, 0) + bytes(88)
    else:
        data += struct.pack("<HIdddd", 0, 2, 0., 0., 0., 1.)
    # One contour, one straight segment and one sampled segment.
    data += struct.pack("<6I", 1, 2, 1, 2, 2, 3)
    pts = [(0., 0., 0.), (1., 0., 0.), (1., 0., 0.), (.5, 1., 0.),
           (0., 1. if broken else 0., 0.)]
    return data + b"".join(struct.pack("<ddd", *p) for p in pts)


def test_stored_contours_and_path_layout():
    for mode in (1, 3):
        b = record(mode)
        found, texts = sketchtext.read(b, {0x8010: "utCharFormat_c"}, 0, len(b))
        assert found and len(texts) == 1
        t = texts[0]
        assert t.words == "R" and t.display_position == (1., 2., 0.) and t.mode == mode
        assert [s.kind for s in t.contours[0]] == [1, 2]
        assert t.contours[0][1].points[-1] == t.contours[0][0].points[0]
        assert (t.font, t.height) == (("Example font", .008) if mode == 1 else (None, None))


def test_contours_are_placed_in_sketch_coordinates():
    tags = {0x8010: "utCharFormat_c"}
    t = sketchtext.read(record(), tags, 0, len(record()))[1][0]
    assert t.contours[0][0].points[0] == (1., 2., 0.)
    # letter by letter: each character's own place replaces the text's, whatever the format's size
    table = struct.pack("<3I", 0, 1, 2) + struct.pack("<6d", 5., 6., 0., 7., 8., 0.) + struct.pack("<2I", 0, 1)
    for longer in (False, True):
        b = record() + table
        if longer:
            b = b.replace(struct.pack("<dI", .008, 0) + bytes(88), struct.pack("<dI", .008, 0) + bytes(92))
        t = sketchtext.read(b, tags, 0, len(b))[1][0]
        assert t.contours[0][0].points[0] == (7., 8., 0.) == t.display_position


def test_every_lettering_after_the_handle_is_read():
    b = record()
    b += b[b.index(wide("R")):]
    assert len(sketchtext.read(b, {0x8010: "utCharFormat_c"}, 0, len(b))[1]) == 2


def test_incomplete_and_open_contours_are_not_accepted():
    for b in (record()[:-1], record(broken=True)):
        found, texts = sketchtext.read(b, {0x8010: "utCharFormat_c"}, 0, len(b))
        assert found and not texts
    b = record()
    assert sketchtext.read(b, {0x8010: "some_other_class"}, 0, len(b)) == (True, [])
    assert sketchtext.read(b, {}, 0, 3) == (False, [])


def test_reference_headers_are_supported():
    b = record().replace(header("sgTextHandle"), struct.pack("<H", 0x8011), 1)
    b = b.replace(header("moDimText_c"), struct.pack("<H", 0x8012), 1)
    tags = {0x8010: "utCharFormat_c", 0x8011: "sgTextHandle", 0x8012: "moDimText_c"}
    found, texts = sketchtext.read(b, tags, 0, len(b))
    assert found and len(texts) == 1

def test_font_declared_at_the_start_of_the_format_record():
    b = record().replace(struct.pack("<H", 0x8010), header("utCharFormat_c"), 1)
    found, texts = sketchtext.read(b, {}, 0, len(b))
    assert found and len(texts) == 1
    assert (texts[0].font, texts[0].height) == ("Example font", .008)


def test_text_plane_needs_all_endpoints_and_one_distinct_saved_placement():
    points = [(.5, 0., 0.), (1.5, 0., 0.)]
    text = SimpleNamespace(mode=1, font="Example font", height=.008,
                           display_position=(.5, 0., 0.),
                           contours=[[SimpleNamespace(points=points)]])
    frame = (((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), "candidate")
    duplicate = (frame[0], frame[1], "duplicate record")
    shifted = (frame[0], (0., 1., 0.), "other placement")
    vertices = [(0.5, 0., 0.), (1.5, 0., 0.)]
    assert sketchtext.unique_saved_plane([text], [frame, duplicate], vertices) == 0
    assert sketchtext.unique_saved_plane([text], [frame], vertices[:1]) is None
    assert sketchtext.unique_saved_plane([text], [frame, shifted], vertices +
                                         [(0.5, 1., 0.), (1.5, 1., 0.)]) is None
    assert sketchtext.unique_saved_plane([text], [frame], vertices[:1] + [(1.5, .001, 0.)]) is None


def test_unique_saved_text_plane_writes_frozen_native_text_link():
    text = sketchtext.Text("R", (.5, 0., 0.), 1, "Example font", .008, 0,
                           [[sketchtext.Segment(1, [(.5, 0., 0.), (1.5, 0., 0.)])]])
    frame = (((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), "source frame")
    duplicate = (frame[0], frame[1], "duplicate frame")
    shifted = (frame[0], (0., 1., 0.), "other placement")

    def sketch(planes):
        result = features.Sketch("Sketch1", 0)
        result.planes = planes
        result.texts = [text]
        return result

    vertices = [(0.5, 0., 0.), (1.5, 0., 0.)]
    written = design.sketch_feature(sketch([frame, duplicate]), 1, constraints=False,
                                    saved_vertices=vertices)
    assert written["plane"]["plane"]["origin"] == [0., 0., 0.]
    assert written["sketch"]["links"] == [{"id": "j1", "kind": "text", "frozen": True,
        "source": {"type": "text", "text": "R", "at": [500., 0.],
                   "font": "Example font", "height": 8.}}]
    assert all(curve.get("link") == "j1" for curve in written["sketch"]["curves"])

    owner = features.Feature("sketch", "Sketch1", 0, "moProfileFeature_c", sketch=sketch([frame]))
    document = design.design("Text control", [owner], {}, constraints=False, saved_vertices=vertices)
    assert document["features"][0]["sketch"]["links"][0]["kind"] == "text"

    ambiguous = design.sketch_feature(sketch([frame, shifted]), 1, constraints=False,
                                      saved_vertices=vertices + [(0.5, 1., 0.), (1.5, 1., 0.)])
    assert "links" not in ambiguous["sketch"]


def test_promote_saved_text_without_hiding_other_unread_entities():
    frame = (features.FRONT, (0., 0., 0.), "source frame")
    text = sketchtext.Text("R", (.5, 0., 0.), 1, "Example", .008, 0,
                           [[sketchtext.Segment(1, [(.5, 0., 0.), (1.5, 0., 0.)])]])

    def source():
        sk = features.Sketch("Sketch", 0)
        sk.planes, sk.texts = [frame], [text]
        sk.problems = ["sketch text: placement unverified"]
        owner = features.Feature("tbd", "Sketch", 0, features.SKETCH, sketch=sk,
                                 reason="sketch curves not read")
        boss = features.Feature("boss", "Boss", 1, features.BOSS, profile="Sketch", from_face=True)
        return [owner, boss]

    vertices = [(.5, 0., 0.), (1.5, 0., 0.)]
    fs = source()
    sketchtext.promote_saved_text(fs, vertices)
    assert fs[0].kind == "sketch" and not fs[0].sketch.problems
    assert not fs[1].from_face
    fs = source()
    fs[0].sketch.problems.append("unread line")
    sketchtext.promote_saved_text(fs, vertices)
    assert fs[0].kind == "tbd" and fs[1].from_face
    fs = source()
    sketchtext.promote_saved_text(fs, vertices[:1])
    assert fs[0].kind == "tbd" and fs[1].from_face
