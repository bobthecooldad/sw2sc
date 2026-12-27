"""A fillet can list its own faces, each with the faces around it, before the selected edges."""
import struct

from sw2sc import features  # noqa: F401  (features first: the readers import each other)
from sw2sc.sketchread import _edge_refs

SIDE, END, OWN = 0x80AF, 0x80D5, 0x8098
FILLET, POCKET, TOP, FLOOR = 90, 20, 10, 30


def ref(tag, fid, v, nxt=0):
    return struct.pack("<HHHHIIII", tag, 0, 0x8011, 1, fid, 7, v, nxt) + bytes(4)


def listed(refs, kind=2, stamp=0):
    head = struct.pack("<IBBHI", 6 if len(refs) == 5 else 4, 0, kind, 0, stamp) + bytes([0x7D]) * 16 + bytes(2)
    return head + b"".join(refs)


def face(n, a, b, kind=2):
    """Face n of the fillet: round the corner of the pocket's sides a and b, top to floor."""
    return listed([ref(OWN, FILLET, n), ref(END, TOP, 1), ref(SIDE, POCKET, a, 99), ref(END, FLOOR, 1),
                   ref(SIDE, POCKET, b, 99)], kind)


def edge(a, b, stamp):
    return listed([ref(SIDE, POCKET, a, 99), ref(SIDE, POCKET, b, 99), ref(END, TOP, 1), ref(END, FLOOR, 1)], 2, stamp)


def read(data, **kw):
    return _edge_refs(data, [], None, len(data), {FILLET, POCKET, TOP, FLOOR}, FILLET, 0, **kw)


CORNERS = [(3, 4), (4, 5), (5, 3)]
WANT = [(("side", POCKET, a), ("side", POCKET, b), ("end", TOP, 1), ("end", FLOOR, 1)) for a, b in CORNERS]
# (padding: records between lists put them further apart than references in one list)
GAP = bytes(24)
EDGES = GAP.join(edge(a, b, 100 + a) for a, b in CORNERS)


def test_the_borders_of_the_fillets_faces_are_not_the_selected_edges():
    faces = GAP.join(face(n, a, b) for n, (a, b) in enumerate(CORNERS, 1))
    # the edges once, then again: beside the faces, one by one
    again = GAP.join(face(n, a, b, 3) + GAP + edge(a, b, 0) for n, (a, b) in enumerate(CORNERS, 1))
    data = faces + GAP + EDGES + GAP + again + GAP + edge(8, 9, 0)
    assert read(data) == WANT
    assert read(data, explicit=True) == WANT      # so no other selection is offered


def test_the_edges_end_at_the_first_one_repeated():
    faces = GAP.join(face(n, a, b) for n, (a, b) in enumerate(CORNERS, 1))
    assert read(faces + GAP + EDGES + GAP + edge(3, 4, 7) + GAP + edge(8, 9, 8)) == WANT


def test_edges_listed_without_faces_are_read_as_before():
    assert read(EDGES) == WANT


def test_fewer_edges_than_the_reading_before_are_not_the_whole_selection():
    faces = GAP.join(face(n, a, b) for n, (a, b) in enumerate(CORNERS, 1))
    numbered = b"".join(ref(OWN, FILLET, n) for n in (1, 2, 3))      # so three edges are expected
    assert len(read(numbered + GAP + faces + GAP + edge(3, 4, 7) + GAP + edge(3, 4, 7))) == 3
    assert read(numbered + GAP + faces + GAP + EDGES) == WANT


def test_a_chamfers_references_are_read_as_before():
    faces = GAP.join(face(n, a, b) for n, (a, b) in enumerate(CORNERS, 1))
    assert read(faces + GAP + EDGES, own_faces_first=False) != WANT
    assert read(EDGES, own_faces_first=False) == WANT
