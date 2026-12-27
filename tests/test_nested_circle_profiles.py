from sw2sc import design, features, verify


def concentric():
    sk = features.Sketch("S", 0)
    sk.points = {10: (.012, -.008), 20: (.012, -.008)}
    sk.circles = [(10, .009), (20, .004), (10, .006)]
    return sk


def test_isolated_disks_keep_the_original_curve_ids():
    sk = concentric()
    drops = verify._nested_circle_drops(sk)
    assert drops == [["c1", "c3"], ["c1", "c2"], ["c2", "c3"]]
    assert design.profile_loops(sk, frozenset(drops[0])) == [["c2"]]
    assert design.profile_loops(sk, frozenset(drops[1])) == [["c3"]]
    assert design.profile_loops(sk, frozenset(drops[2])) == [["c1"]]


def test_ambiguous_or_mixed_geometry_does_not_add_disk_candidates():
    sk = concentric()
    sk.points[20] = (.0121, -.008)
    assert verify._nested_circle_drops(sk) == []
    sk = concentric()
    sk.circles[1] = (20, .006)
    assert verify._nested_circle_drops(sk) == []
    sk = concentric()
    sk.lines.append((10, 20))
    assert verify._nested_circle_drops(sk) == []
    sk.construction.add(0)
    assert len(verify._nested_circle_drops(sk)) == 3
    sk.construction_circles.add(0)
    assert verify._nested_circle_drops(sk) == [["c3"]]
    del sk.points[20]
    assert verify._nested_circle_drops(sk) == []
    sk = concentric()
    sk.splines.append([10, 20])
    assert verify._nested_circle_drops(sk) == []
