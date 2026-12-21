import struct

from sw2sc import features  # initialize the shared feature reader
from sw2sc.planes import _face_frame_at, _recorded_face_frame


def test_validated_face_frame_keeps_the_opposite_sketch_orientation():
    origin = (.13, -.21, .34)
    axes = ((-1., 0., 0.), (0., -1., 0.), (0., 0., 1.))
    turned = ((1., 0., 0.), (0., 1., 0.), axes[2])
    shift = tuple(-sum(a * b for a, b in zip(axis, origin)) for axis in axes)
    raw = struct.pack("<6dB12d", *origin, *axes[2], 1, *(v for axis in axes for v in axis), *shift)
    candidates = _face_frame_at(raw, 0)
    assert candidates == [(axes, origin), (turned, origin)]
    bad = raw[:-24] + struct.pack("<3d", 0., 0., 0.)
    assert _recorded_face_frame(bad, 0) is None
    assert _face_frame_at(bad, 0) == (axes, origin)
