from types import SimpleNamespace

from sw2sc.verify import _named_end_points


def test_end_reference_prefers_the_named_feature_and_end():
    source = SimpleNamespace(name="Source", kind="boss", fid=12)
    f = SimpleNamespace(end_type=4, end_face=("end", 12, 1))
    design = {"features": [{"id": 7, "name": "Source", "type": "extrude"}]}
    faces = [{"name": "F7:start", "point": [0, 0, 0]}, {"name": "F7:top", "point": [0, 0, 5]},
             {"name": "F8:top", "point": [0, 0, 9]}]
    assert _named_end_points(f, [source], design, faces) == [[0, 0, 5]]


def test_side_references_try_distinct_source_faces_and_reject_ambiguous_sources():
    source = SimpleNamespace(name="Source", kind="boss", fid=12)
    f = SimpleNamespace(end_type=5, end_face=("side", 12, 6))
    design = {"features": [{"id": 7, "name": "Source", "type": "extrude"}]}
    faces = [{"name": "F7:side:l1", "point": [1, 0, 0]}, {"name": "F7:side:l2", "point": [2, 0, 0]},
             {"name": "F7:side:l1", "point": [1, 0, 0]}, {"name": "F7:side:l3", "point": [None, 0, 0]}]
    assert _named_end_points(f, [source], design, faces) == [[1, 0, 0], [2, 0, 0]]
    assert _named_end_points(f, [source, source], design, faces) == []
