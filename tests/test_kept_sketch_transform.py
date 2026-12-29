import struct

from sw2sc.features import Feature, Sketch
from sw2sc.planes import sketch_transforms
from sw2sc.verify import _kept_plane_worth_trying, _prefer_kept_planes


def test_sketch_transform_decodes_axes_and_inverse_translation():
    # The stored translation is expressed in the inverse frame.
    values = (0., -1., 0., 0., 0., -1., 1., 0., 0., 0.02, 0.03, 0.004, 1.)
    data = b"prefix" + struct.pack("<13d", *values) + b"suffix"
    [(axes, origin)] = sketch_transforms(data, 0, len(data))
    assert axes == ((0., 0., 1.), (-1., 0., 0.), (0., -1., 0.))
    assert all(abs(a-b) < 1e-12 for a, b in zip(origin, (0.03, 0.004, -0.02)))


def test_stored_transform_is_preferred_only_when_existing_frames_miss_box():
    sk = Sketch("test", 0)
    sk.points[1] = (0., 0.03)
    sk.circles.append((1, 0.006))
    face = (((0., 0., 1.), (0., 1., 0.), (-1., 0., 0.)), (-0.006, 0., 0.))
    kept = (((0., -1., 0.), (0., 0., -1.), (1., 0., 0.)), (-0.006, 0., 0.))
    sk.add_plane(face, "face")
    sk.kept_plane = kept
    lo, hi = [-9., -14., -30.], [9., 14., 12.]
    assert _kept_plane_worth_trying(sk, lo, hi)
    f = Feature("sketch", "test", 0, "", sketch=sk)
    _prefer_kept_planes([f], lo, hi)
    assert len(sk.planes) == 2
    assert sk.planes[0] == (*face, "face")
    assert sk.planes[1] == (*kept, "the sketch's transform")
    assert not _kept_plane_worth_trying(sk, lo, hi)
    sk.planes.pop()
    sk.kept_plane = face
    assert not _kept_plane_worth_trying(sk, lo, hi)
    sk.kept_plane = None
    assert not _kept_plane_worth_trying(sk, lo, hi)
