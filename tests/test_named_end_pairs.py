from types import SimpleNamespace

from sw2sc import features, verify


def test_named_planar_end_pairs_use_parallel_faces_and_offsets():
    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    source = SimpleNamespace(name="Source", kind="boss", fid=12, sketch=None)
    profile = SimpleNamespace(name="Profile", fid=99, sketch=sk)
    f = SimpleNamespace(profile="Profile", end_type=4, end_face=("side", 12, 6), depth_mm=None)
    design = {"features": [{"id": 2, "name": "Source", "type": "extrude"}]}
    faces = [{"name": "F2:side:l3", "point": [0, 0, -7], "plane_normal": [0, 0, 1]},
             {"name": "F2:side:l6", "point": [0, 0, -12], "plane_normal": [0, 0, -1]},
             {"name": "F9:top", "point": [0, 0, -2], "plane_normal": [0, 0, 1]},
             {"name": "F9:top", "point": [0, 0, -.5], "plane_normal": [1, 0, 1]}]
    args = (f, [source, profile], design, faces, {})
    assert verify._named_end_pairs(*args)[0] == ("negative", 10., -2.)
    f.end_type, f.depth_mm = 5, 2.
    assert verify._named_end_pairs(*args)[:2] == [("negative", 12., -2.), ("negative", 8., -2.)]
    f.end_face = None
    assert verify._named_end_pairs(*args) == []


def test_projected_ends_filter_before_bound_and_offsets_can_cross_start():
    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    source = SimpleNamespace(name="Source", kind="boss", fid=12, sketch=None)
    profile = SimpleNamespace(name="Profile", fid=99, sketch=sk)
    f = SimpleNamespace(profile="Profile", end_type=5, end_face=("side", 12, 6), depth_mm=5.)
    design = {"features": [{"id": 2, "name": "Source", "type": "extrude"}]}
    faces = [{"name": f"F2:side:l{i}", "point": [0, 0, i], "plane_normal": [1, 0, 0]}
             for i in range(10, 20)]
    faces += [{"name": "F2:side:l6", "point": [0, 0, 2], "plane_normal": [0, 0, 1]},
              {"name": "F2:side:l3", "point": [0, 0, 8], "plane_normal": [0, 0, 1]},
              {"name": "F9:top", "point": [0, 0, 1], "plane_normal": [0, 0, 1]}]
    args = (f, [source, profile], design, faces, {})
    assert verify._named_end_spans(*args)[:2] == [("negative", 3.), ("positive", 7.)]
    assert verify._named_end_pairs(*args)[:4] == [
        ("negative", 4., 1.), ("positive", 6., 1.), ("positive", 2., 1.), ("positive", 12., 1.)]


def test_dispatch_accepts_only_named_start_span_pairs():
    f = SimpleNamespace(mid_plane=False, through_all=False)
    plain = [("negative", 12.)]
    pairs = [("negative", 10., -2.)]
    ordinary = [("negative", None, None, None, None, 9., -1., None, False, False),
                ("negative", None, [0, 0, 0], None, None, 10., -2., None, False, False),
                ("negative", None, None, None, None, None, -1., None, False, False)]
    attempts = list(verify._extrude_attempts(f, plain, pairs, [None], [None], [None], [False], ordinary))
    assert [(a[5], a[6]) for a in attempts] == [(12., None), (10., -2.), (None, -1.)]


def test_dispatch_orders_remaining_plain_variations_after_pairs():
    f = SimpleNamespace(mid_plane=False, through_all=False)
    attempts = list(verify._extrude_attempts(f, [("negative", 12.), ("positive", 4.)],
                                             [("negative", 10., -2.)], [None, "join"],
                                             [None], [None], [False], []))
    assert [(a[0], a[1], a[5], a[6]) for a in attempts] == [
        ("negative", None, 12., None), ("negative", None, 10., -2.),
        ("negative", "join", 10., -2.), ("negative", "join", 12., None),
        ("positive", None, 4., None), ("positive", "join", 4., None)]


def test_dispatch_prefers_ordinary_profile_then_retains_outer_alternative():
    f = SimpleNamespace(mid_plane=False, through_all=False)
    attempts = list(verify._extrude_attempts(f, [("negative", 12.)], [("negative", 10., -2.)],
                                             [None], [None], [None], [True, False], []))
    assert [(a[5], a[6], a[9]) for a in attempts] == [
        (12., None, False), (10., -2., False), (10., -2., True), (12., None, True)]


def test_anchor_requires_opposing_sides_of_the_named_source():
    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    source = SimpleNamespace(name="Source", kind="boss", fid=12, sketch=None)
    profile = SimpleNamespace(name="Profile", fid=99, sketch=sk)
    f = SimpleNamespace(profile="Profile", end_type=4, end_face=("side", 12, 6), depth_mm=None,
                        mid_plane=False, through_all=False)
    design = {"features": [{"id": 2, "name": "Source", "type": "extrude"},
                           {"id": 9, "name": "Other", "type": "extrude"}]}
    faces = [{"name": "F2:side:l6", "point": [0, 0, -12], "plane_normal": [0, 0, -1]},
             {"name": "F9:side:l1", "point": [0, 0, -1], "plane_normal": [0, 0, 1]},
             {"name": "F2:side:l2", "point": [0, 0, -2], "plane_normal": [0, 0, 1]}]
    assert verify._anchored_end_pair(f, [source, profile], design, faces, {}) == (
        ("negative", 12.), ("negative", 10., -2.))
    assert verify._anchored_end_pair(f, [source, profile], design, faces[:2], {}) is None
    a = {"volume": 10., "area": 8., "lo": [0., 0., 0.], "hi": [1., 1., 1.], "com": [.5, .5, .5]}
    assert not verify._prefer_paired_prefix(a, dict(a))
    assert verify._prefer_paired_prefix(a, dict(a, volume=9.))
    assert not verify._prefer_paired_prefix(a, None)
    attempts = list(verify._extrude_attempts(f, [("negative", 12.)], [("negative", 10., -2.)],
                                             [None], [None], [None], [False], [], True))
    assert [(x[5], x[6]) for x in attempts] == [(10., -2.), (12., None)]


def test_up_to_ends_with_no_named_face_try_square_faces_first():
    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    profile = SimpleNamespace(name="Profile", fid=99, sketch=sk)
    f = SimpleNamespace(profile="Profile", end_type=4, end_face=None)
    # a side face, the sketch's own plane, a face the boss could end on
    faces = [{"point": [5, 0, 3], "plane_normal": [1, 0, 0]},
             {"point": [1, 1, 0], "plane_normal": [0, 0, -1]},
             {"point": [1, 1, 9], "plane_normal": [0, 0, 1]}]
    assert verify._up_to_points(f, [profile], faces, {}) == [(1, 1, 9), (5, 0, 3), (1, 1, 0)]
    # a face the file names has its own way: the order stays
    f.end_face = ("side", 1, 1)
    assert verify._up_to_points(f, [profile], faces, {})[0] == (5, 0, 3)
