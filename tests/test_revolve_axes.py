from sw2sc.features import Sketch
from sw2sc.sketchread import revolve_axes


def test_revolve_considers_origin_aligned_lines_before_diagonals():
    sketch = Sketch("Profile", 0)
    sketch.points.update({1: (0., 0.), 2: (3., .0001), 3: (1., 2.), 4: (4., 5.)})
    sketch.lines = [(3, 4), (1, 2)]
    sketch.construction.add(0)
    assert revolve_axes(sketch) == ["l2", "l1"]
    sketch.points[2] = (3., 1.)
    assert revolve_axes(sketch) == ["l1", "l2"]
