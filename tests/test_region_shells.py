from sw2sc import xtgeom
from sw2sc.xtgeom import Edge, Face, Loop, Shell, Vertex


def box_shell(lo, hi, hollow=False):
    """The shell of a box, its loops running anticlockwise seen from outside it, or clockwise."""
    at = [Vertex(tuple((hi if c >> i & 1 else lo)[i] for i in range(3))) for c in range(8)]
    faces = []
    for quad in ((0, 4, 6, 2), (1, 3, 7, 5), (0, 1, 5, 4), (2, 6, 7, 3), (0, 2, 3, 1), (4, 5, 7, 6)):
        ends = [(at[a], at[b]) for a, b in zip(quad, quad[1:] + quad[:1])]
        edges = [(Edge(a, b, ("line", a.point, xtgeom.unit(xtgeom.sub(b.point, a.point))), True), not hollow) for a, b in ends]
        faces.append(Face(("plane", at[quad[0]].point, (0., 0., 1.), (1., 0., 0.)), True,
                          [Loop(edges[::-1] if hollow else edges)]))
    return Shell(faces, True)


BODY = box_shell((0, 0, 0), (10, 10, 10))
PIN = box_shell((20, 0, 0), (24, 4, 4))
IN_BODY = box_shell((1, 1, 1), (2, 2, 2), hollow=True)
IN_PIN = box_shell((21, 1, 1), (22, 2, 2), hollow=True)


def test_the_loops_tell_a_piece_from_a_hollow():
    assert [xtgeom._shell_side(s) for s in (BODY, PIN, IN_BODY, IN_PIN)] == [1, 1, -1, -1]
    assert xtgeom._shell_side(Shell([], True)) == 0


def test_separate_pieces_of_a_region_are_solids_and_hollows_stay_hollows():
    assert xtgeom._solids_of_region([IN_PIN, PIN, IN_BODY, BODY]) == [(BODY, [IN_BODY]), (PIN, [IN_PIN])]
    assert xtgeom._solids_of_region([IN_BODY, BODY]) == [(BODY, [IN_BODY])]


def test_shells_are_kept_together_where_the_largest_can_not_be_told():
    assert xtgeom._solids_of_region([PIN, IN_BODY]) == [(PIN, [IN_BODY])]
    inside_out = box_shell((0, 0, 0), (10, 10, 10), hollow=True)
    assert xtgeom._solids_of_region([PIN, inside_out]) == [(inside_out, [PIN])]
