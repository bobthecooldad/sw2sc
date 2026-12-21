"""An internal dividing line must not truncate the exterior profile."""
from types import SimpleNamespace

from sw2sc import features  # Initialize the shared feature types before sketchread.
from sw2sc.sketchread import _outer_line_loops, profile_loops


def sketch(points, lines):
    return SimpleNamespace(points=points, lines=lines, arcs=[], circles=[], construction=set())


def test_divided_rectangle_has_an_exterior_candidate():
    s = sketch({1: (0., 0.), 2: (1., 0.), 3: (2., 0.), 4: (2., 1.),
                5: (1., 1.), 6: (0., 1.)},
               [(1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 1), (2, 5)])
    loops = _outer_line_loops(s)
    assert len(loops) == 1
    assert set(loops[0][0]) == {f"l{i}" for i in range(1, 7)}
    assert set(profile_loops(s, outer=True)[0]) == set(loops[0][0])


def test_crossings_and_dangling_lines_are_not_outer_candidates():
    s = sketch({1: (0., 0.), 2: (1., 1.), 3: (0., 1.), 4: (1., 0.)},
               [(1, 2), (2, 3), (3, 4), (4, 1), (1, 3)])
    assert _outer_line_loops(s) is None
    s.lines = [(1, 3), (3, 2), (2, 4), (4, 1), (1, 2)]
    s.points[5] = (-1., 0.)
    s.lines.append((1, 5))
    assert _outer_line_loops(s) is None


def test_construction_divider_is_ignored():
    s = sketch({1: (0., 0.), 2: (1., 0.), 3: (1., 1.), 4: (0., 1.)},
               [(1, 2), (2, 3), (3, 4), (4, 1), (1, 3)])
    s.construction = {4}
    assert _outer_line_loops(s) is None
