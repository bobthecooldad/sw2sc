"""A sketch used by a second feature: its copy belongs to the feature made with it."""
from sw2sc import features as F
from sw2sc.solidevidence import _shared_sketches


def _made(kind, name, fid, offset, profile=None):
    f = F.Feature(kind, name, offset, "x", profile=profile)
    f.fid = fid
    if kind == "sketch":
        f.sketch = F.Sketch(name, offset)
        if "<" not in name:
            f.sketch.points = {1: (0.0, 0.0), 2: (0.01, 0.0)}
            f.sketch.add_plane((F.FRONT, (0.0, 0.0, 0.0)), "test")
    return f


def test_a_sketch_copy_belongs_to_the_feature_made_with_it():
    out = [_made("sketch", "Sketch1", 10, 0), _made("boss", "Boss1", 20, 10, "Sketch1"),
           _made("sketch", "Sketch2", 30, 20), _made("cut", "Cut1", 40, 30, "Sketch2"),
           _made("boss", "Boss2", 50, 40, "Sketch2"), _made("sketch", "Sketch1<3>", 51, 50),
           _made("cut", "Cut2", 60, 60, "Sketch1<3>")]
    _shared_sketches(out)
    assert [(f.name, f.profile) for f in out] == [
        ("Sketch1", None), ("Boss1", "Sketch1"), ("Sketch2", None), ("Cut1", "Sketch2"),
        ("Sketch1<3>", None), ("Boss2", "Sketch1<3>"), ("Cut2", "Sketch2")]
    assert len(out[4].sketch.points) == 2


def test_a_copy_without_ids_goes_to_the_extrude_before_it_that_uses_the_sketch():
    out = [_made("sketch", "Sketch1", 0, 0), _made("boss", "Boss1", 0, 10, "Sketch1"), _made("sketch", "Sketch1<2>", 0, 20)]
    _shared_sketches(out)
    assert [(f.name, f.profile) for f in out] == [("Sketch1", None), ("Sketch1<2>", None), ("Boss1", "Sketch1<2>")]
