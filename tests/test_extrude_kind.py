"""An extrude's own record says whether it adds or removes material."""
from sw2sc import archive, features, sketchread


def record(name, mark):
    return (b"\x05\x80\x07\x80\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
            + bytes(4) + mark + b"\x00\xc0" + bytes(24))


def read(name, mark, cls, kw=""):
    b = record(name, mark)
    r = archive.Record(0, 1, cls, False)
    (_k, got, _nm), = sketchread._recover(b, [(0, r, name)], kw)
    return got.cls, sketchread.extrude_kind(b, r, name in sketchread.walled_extrudes(kw))


def test_the_record_decides_whatever_the_name():
    boss, cut = features.BOSS, features.CUT
    for name in ("Rib plate", "Cut-Extrude1", "Yükseklik1"):
        assert read(name, b"\x40\x01", cut) == (boss, "boss")
        assert read(name, b"\xca\x01", boss) == (cut, "cut")
        assert read(name, b"\xca\x02", "") == (cut, "cut")


def test_a_type_that_says_otherwise_does_not_count():
    kw = '<Extrusion id="9" Name="A1" Type="Cut-Extrude">'
    assert read("A1", b"\x40\x01", features.CUT, kw) == (features.BOSS, "boss")


def test_a_thin_cut_has_the_mark_of_a_boss():
    def kw(dim):
        return f'<Extrusion id="9" Name="A1"><Dimension Name="D1">5</Dimension><Dimension Name="{dim}">2</Dimension></Extrusion>'
    for cls in (features.CUT, features.BOSS):
        assert read("A1", b"\x40\x01", cls, kw("D5")) == (cls, None)
    assert read("A1", b"\x40\x01", features.CUT, kw("D2")) == (features.BOSS, "boss")
    assert read("A1", b"\xca\x01", features.BOSS, kw("D5")) == (features.CUT, "cut")


def test_another_mark_leaves_the_class_as_it_was():
    for mark in (b"\x00\x00", b"\x04\x00", b"\x40\x00"):
        assert read("A1", mark, features.CUT) == (features.CUT, None)
        assert read("A1", mark, features.BOSS) == (features.BOSS, None)


def test_other_features_are_left_alone():
    assert read("Fillet1", b"\x40\x01", features.FILLET)[0] == features.FILLET
