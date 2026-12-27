from sw2sc.verify import _plane_has_reference_support


def test_support_requires_parallel_coincident_planes():
    frame = (((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., .13))
    assert _plane_has_reference_support(frame, [((0., 0., -1.), -130.)])
    assert not _plane_has_reference_support(frame, [((0., 0., 1.), 100.)])
    assert not _plane_has_reference_support(frame, [((1., 0., 0.), 130.)])
    assert not _plane_has_reference_support(frame, [])
