"""Synthetic measurement and search comparisons shared with the native reader."""
from unittest.mock import patch

from sw2sc import verify


def test_volume_weighted_centre_and_open_shell_fallback():
    bodies = [
        {"name": "a", "volume_mm3": 3, "center_of_mass": [0, 0, 0]},
        {"name": "b", "volume_mm3": 1, "center_of_mass": [8, 4, 0]},
    ]
    assert verify._eval_from({"bodies": bodies})["com"] == [2, 1, 0]
    for body in bodies:
        body["volume_mm3"] = 0
    assert verify._eval_from({"bodies": bodies})["com"] == [0, 0, 0]


def test_metrics_reject_mixed_shell_and_solid_and_shifted_aggregate_centre():
    a = {"volume": 4, "area": 8, "lo": [0, 0, 0], "hi": [8, 4, 2],
         "errors": [], "com": [2, 1, 0], "bodies": ["a", "b"]}
    shell = dict(a, volume=0)
    assert verify.same(shell, shell)
    assert not verify.same(a, shell)
    assert not verify.same(shell, a)
    assert not verify.same(a, dict(a, com=[4, 1, 0]))
    assert verify.same(a, dict(a, com=None))


def test_search_keys_keep_reflections_and_tolerate_small_centre_noise():
    a = {"volume": 4, "area": 8, "lo": [0, 0, 0], "hi": [8, 4, 2], "com": [2, 1, 0]}
    key = verify.geometry_key(a)
    near = verify.geometry_key(dict(a, com=[2.001, 1, 0]))
    reflected = verify.geometry_key(dict(a, com=[6, 1, 0]))
    assert key == near
    assert key != reflected
    assert key.same_but_mass(reflected)
    assert not key.same_but_mass(verify.geometry_key(dict(a, volume=5)))


def test_shell_shape_requires_face_evidence():
    with patch.object(verify, "_raw_eval", return_value={"total": {"volume_mm3": 0}}), \
            patch.object(verify, "same_shape_by_faces", return_value=False) as faces:
        assert not verify.same_shape("cli", "reference", "candidate")
        faces.assert_called_once_with("cli", "reference", "candidate")
