import math

from sw2sc import xtgeom
from sw2sc.parasolid import Node, Partition


def test_a_sparse_chart_of_a_long_crossing_lies_on_both_surfaces():
    # a 75 degree cone cut by a plane beside its axis, charted by three points far apart
    r, c, half = 0.025, 0.03, math.radians(75)

    def at(h):  # a negative height: the branch on the other side
        return (c, math.copysign(math.sqrt((r + abs(h) * math.tan(half)) ** 2 - c * c), h), abs(h))

    nodes = {
        1: Node(0, "CONE", 1, {"pvec": (0., 0., 0.), "axis": (0., 0., 1.), "x_axis": (1., 0., 0.), "radius": r,
                               "sin_half_angle": math.sin(half), "cos_half_angle": math.cos(half)}),
        2: Node(0, "PLANE", 2, {"pvec": (c, 0., 0.), "normal": (1., 0., 0.), "x_axis": (0., 1., 0.)}),
        3: Node(0, "CHART", 3, {"hvec": [at(h) for h in (0.15, 0.002, -0.05)]}),
        4: Node(0, "INTERSECTION", 4, {"chart": 3, "surface": [1, 2]}),
    }
    pts = xtgeom.Converter(Partition("", "", nodes, [])).refined_chart(4)
    worst = max(max(abs(x - c), abs((math.hypot(x, y) - r - z * math.tan(half)) * math.cos(half)))
                for x, y, z in pts)
    assert len(pts) >= 33 and worst < 1e-8, f"{len(pts)} points: {worst:.2e}"
