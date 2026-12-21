from sw2sc.features import Sketch
from sw2sc.profile_candidates import nested_loop_drops, recoverable_profile_lines, revolve_closures


def rectangles():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0, 0), 2: (4, 0), 3: (4, 4), 4: (0, 4),
                 5: (6, 0), 6: (8, 0), 7: (8, 2), 8: (6, 2)}
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7), (7, 8), (8, 5)]
    return sk


def test_recovers_only_an_isolated_partly_drawn_cycle():
    sk = rectangles()
    sk.construction.update((5, 7))
    assert recoverable_profile_lines(sk) == [5, 7]
    assert sk.construction == {5, 7}
    sk.construction.add(6)
    assert recoverable_profile_lines(sk) == []


def test_branches_and_construction_diagonals_do_not_become_profiles():
    sk = rectangles()
    sk.lines.append((1, 3))
    sk.construction.add(8)
    assert recoverable_profile_lines(sk) == []
    sk.lines.append((5, 7))
    sk.construction.update((5, 7, 9))
    assert recoverable_profile_lines(sk) == []


def test_nested_rectangles_offer_each_boundary_and_disjoint_ones_do_not():
    sk = rectangles()
    assert nested_loop_drops(sk) == []
    sk.points.update({5: (1, 1), 6: (3, 1), 7: (3, 3), 8: (1, 3)})
    assert nested_loop_drops(sk) == [["l5", "l6", "l7", "l8"], ["l1", "l2", "l3", "l4"]]


def test_revolve_closes_only_a_unique_path_on_one_side_of_the_axis():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0, 0), 2: (0, 3), 3: (2, 0), 4: (2, 3), 5: (1, 1)}
    sk.lines = [(1, 2), (1, 3), (3, 4), (4, 2)]
    sk.construction = {0}
    assert revolve_closures(sk) == [(0, "y", ["l2", "l3", "l4", "l1"])]
    sk.lines.extend([(1, 5), (5, 2)])
    assert revolve_closures(sk) == []
