"""Synthetic records for the independently read sketch lettering layout."""
import struct

from sw2sc import sketchtext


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
