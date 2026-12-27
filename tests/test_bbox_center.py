"""Recorded bounding-box centers must be complete and unambiguous."""
import struct

from sw2sc import archive, features
from sw2sc import verify


def test_recorded_bbox_center_is_bounded_and_unambiguous():
    b = bytearray(80)
    for p in (2, 42):
        struct.pack_into("<I3d", b, p, 1, .01, -.02, 0.)
    rs = [archive.Record(p, p, "moBBoxCenterData_c", False) for p in (0, 40)]
    offsets = [r.offset for r in rs]
    read = lambda start, end: features._bbox_center_mm(b, rs, offsets, start, end)
    assert read(0, 80) == (10., -20., 0.)
    assert read(0, 20) is None
    struct.pack_into("<d", b, 46, .04)
    assert read(0, 80) is None
    struct.pack_into("<I", b, 2, 0)
    assert read(0, 40) is None


def test_prefix_center_is_a_preference_only_with_valid_bounds():
    f = features.Feature("cut", "feature", 0, "test", bbox_center_mm=(0., 1.5, 0.))
    bounds = {"lo": [-50., -10., -25.], "hi": [50., 13., 25.]}
    assert verify._prefix_center_matches(f, bounds) is True
    bounds["hi"][1] = 6.5
    assert verify._prefix_center_matches(f, bounds) is False
    bounds["hi"][1] = -11.
    assert verify._prefix_center_matches(f, bounds) is None
    bounds["hi"][1] = float("nan")
    assert verify._prefix_center_matches(f, bounds) is None
    f.kind = "sketch"
    assert verify._prefix_center_matches(f, bounds) is None
