"""Which sketches KeyWords lists are looked for by their name."""
from sw2sc import archive, features, sketchread  # noqa: F401 (features first: they import each other)


def record(name):
    return b"\x05\x80\x07\x80\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(24)


def names(kw, first_class):
    first, other = record("First"), record("Lines1")
    b = first + other
    named = [(0, archive.Record(0, 1, first_class, False), "First")]
    return [(r.cls, nm) for _k, r, nm in sketchread._recover(b, named, kw)]


def test_a_plain_sketch_is_not_taken_by_its_name_alone():
    kw = '<Sketch id="9" Name="Lines1" Type="Sketch"/>'
    assert sketchread._kw_features(kw) == []
    assert names(kw, sketchread.BOSS) == [(sketchread.BOSS, "First")]


def test_a_plain_sketch_right_after_a_hole_is_its_placement():
    kw = '<Sketch id="9" Name="Lines1" Type="Sketch"/>'
    assert names(kw, sketchread.HOLE) == [(sketchread.HOLE, "First"), (sketchread.SKETCH, "Lines1")]


def test_dissectable_and_3d_sketches_are_looked_for():
    kw = '<Sketch id="9" Name="Lines1" Dissectable="true"/><Sketch id="10" Name="3DSketch1" Type="Sketch"/>'
    assert [n for _e, n, _t in sketchread._kw_features(kw)] == ["Lines1", "3DSketch1"]
    assert names(kw, sketchread.BOSS) == [(sketchread.BOSS, "First"), (sketchread.SKETCH, "Lines1")]
