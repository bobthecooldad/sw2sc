from types import SimpleNamespace

from sw2sc.verify import _can_trim_after, _end_face_plane_rank, _first_extrude_directions, _first_extrude_plane_matches, _temporary_box_matches_record


def test_box_center_orders_only_a_first_blind_extrusion():
    sk = SimpleNamespace(name="Profile", kind="sketch")
    boss = SimpleNamespace(kind="boss", profile="Profile", through_all=False, both_ways=False, end_type=None,
                           bbox_center_mm=(0, 6, 0), depth_mm=12, mid_plane=False)
    y_normal = (((1, 0, 0), (0, 0, 1), (0, 1, 0)), (0, 0, 0))
    z_normal = (((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0))
    assert _first_extrude_plane_matches([sk, boss], "Profile", y_normal)
    assert not _first_extrude_plane_matches([sk, boss], "Profile", z_normal)
    h = 0.5**0.5
    oblique = (((-h, h, 0), (0, 0, 1), (h, h, 0)), (0, 0, 0))
    boss.bbox_center_mm = (6*h, 6*h, 0)
    assert not _first_extrude_plane_matches([sk, boss], "Profile", oblique)
    boss.bbox_center_mm = (0, -6, 0)
    assert _first_extrude_directions([sk, boss], "Profile", y_normal)[0] == "negative"
    boss.both_ways = True
    assert not _first_extrude_plane_matches([sk, boss], "Profile", y_normal)
    boss.both_ways = False
    boss.through_all = True
    assert not _first_extrude_plane_matches([sk, boss], "Profile", y_normal)


def test_temporary_box_requires_recorded_center_first_plane_and_later_trim():
    from types import SimpleNamespace
    from sw2sc import features

    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    profile = SimpleNamespace(name="Profile", kind="sketch", sketch=sk)
    first = SimpleNamespace(name="First", kind="boss", profile="Profile", through_all=False, both_ways=False,
                            end_type=None, bbox_center_mm=(0., 0., 6.), depth_mm=12., mid_plane=False)
    prefix = SimpleNamespace(kind="cut", bbox_center_mm=(0., 0., 6.))
    bounds = {"lo": [-4., -4., 0.], "hi": [4., 4., 12.]}
    feats = [profile, first, prefix]
    assert _temporary_box_matches_record(feats, {}, prefix, bounds, True)
    assert not _temporary_box_matches_record(feats, {}, prefix, bounds, False)
    prefix.bbox_center_mm = (0., 0., 5.)
    assert not _temporary_box_matches_record(feats, {}, prefix, bounds, True)
    prefix.bbox_center_mm = (0., 0., 6.)
    first.depth_mm = 8.
    assert not _temporary_box_matches_record(feats, {}, prefix, bounds, True)


def test_temporary_box_uses_active_plane_and_only_later_removals():
    from types import SimpleNamespace
    from sw2sc import features

    sk = features.Sketch("Profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
    sk.add_plane(((((1., 0., 0.), (0., 0., 1.), (0., -1., 0.))), (0., 0., 0.)), "test")
    profile = SimpleNamespace(name="Profile", kind="sketch", sketch=sk)
    first = SimpleNamespace(kind="boss", profile="Profile", through_all=False, both_ways=False, end_type=None,
                            bbox_center_mm=(0., -6., 0.), depth_mm=12., mid_plane=False)
    prefix = SimpleNamespace(kind="boss", bbox_center_mm=(0., -6., 0.))
    bounds = {"lo": [-4., -12., -4.], "hi": [4., 0., 4.]}
    assert _temporary_box_matches_record([profile, first, prefix], {"Profile": 1}, prefix, bounds, True)
    assert not _temporary_box_matches_record([profile, first, prefix], {"Profile": 0}, prefix, bounds, True)
    pattern = SimpleNamespace(kind="pattern")
    fillet = SimpleNamespace(kind="fillet")
    cut = SimpleNamespace(kind="cut")
    assert not _can_trim_after([first, prefix, pattern], prefix)
    assert _can_trim_after([first, prefix, fillet], prefix)
    assert _can_trim_after([first, cut, prefix, pattern], prefix)


def test_end_face_frames_prefer_direct_record_only_with_corroborated_first_boss():
    from types import SimpleNamespace
    from sw2sc import features

    sk = features.Sketch("First profile", 0)
    sk.add_plane((features.FRONT, (0., 0., 0.)), "face the sketch is on")
    ref_sk = features.Sketch("End profile", 0)
    direct = "face it is on (after its points)"
    offset = direct + ", its offset in the plane's axes"
    ref_sk.add_plane((features.FRONT, (0., 0., 0.)), direct)
    ref_sk.add_plane((features.FRONT, (1., 0., 0.)), offset)
    first = SimpleNamespace(name="First", kind="boss", profile="First profile", through_all=False, both_ways=False,
                            end_type=None, bbox_center_mm=(0., 0., 6.), depth_mm=12., mid_plane=False)
    cut = SimpleNamespace(name="Cut", kind="cut", profile="End profile", end_face=("end", 12, 0), end_type=4)
    feats = [SimpleNamespace(name="First profile", kind="sketch", sketch=sk), first,
             SimpleNamespace(name="End profile", kind="sketch", sketch=ref_sk), cut]
    assert _end_face_plane_rank(feats, "End profile", direct) == 0
    assert _end_face_plane_rank(feats, "End profile", offset) == 1
    assert _end_face_plane_rank(feats, "End profile", "face the sketch is on, its offset in the plane's axes") == 1
    assert _end_face_plane_rank(feats, "End profile", "plane reference, its offset in the plane's axes") == 0
    cut.end_face = None
    assert _end_face_plane_rank(feats, "End profile", offset) == 0
    cut.end_face = ("end", 12, 0)
    first.depth_mm = 8.
    assert _end_face_plane_rank(feats, "End profile", offset) == 0
