"""A full round has no size: it lists two side faces and the face between them that it replaces."""
import json
import math
import subprocess

import pytest

from sw2sc import features  # noqa: F401  (features first: the readers import each other)
from sw2sc import fillets
from sw2sc.sketchread import _edge_refs
from test_fillet_own_faces import END, FILLET, FLOOR, GAP, POCKET, SIDE, TOP, listed, ref


def face(n):
    """Side n of an upright block, or its top (None)."""
    return ref(END, TOP, 1) if n is None else ref(SIDE, POCKET, n, 99)


def faces(*names):
    refs = [face(n) for n in names]
    return bytes([len(refs) + 1]) + listed(refs, 3)[1:]


def read(data):
    return _edge_refs(data, [], None, len(data), {FILLET, POCKET, TOP, FLOOR}, FILLET, 0, full_round=True)


ONE, OTHER = faces(3, 4, None, 6, 5), faces(5, 4, 3, 6, None)


def test_the_last_face_and_each_side_meet_in_the_two_edges():
    got = read(GAP.join([face(None), ONE, OTHER, faces(None, 3, 4, 5, 6)]))
    s = lambda n: ("side", POCKET, n)  # noqa: E731
    top = ("end", TOP, 1)
    assert got == [(top, s(3), s(6), s(4)), (top, s(5), s(4), s(6))]


@pytest.mark.parametrize("lists", [
    [ONE, OTHER],                                    # a face short
    [ONE, OTHER, faces(None, 3, 4, 7, 6)],           # not between the two
    [ONE, ONE, faces(None, 3, 4, 5, 6)],             # one side twice
    [ONE, OTHER, faces(None, 3, 4, 5, 6), OTHER],    # more than one face in a set
])
def test_other_lists_are_no_full_round(lists):
    assert read(GAP.join(lists)) == []


def line(name, y, z=20.0, x=40.0):
    return {"name": name, "start": [0.0, y, z], "end": [x, y, z], "mid": [x / 2, y, z], "length": x}


def circle(r, z):
    return {"name": "A|B", "start": [r, 0.0, z], "end": [r, 0.0, z], "mid": [-r, 0.0, z], "length": 2 * math.pi * r}


def test_the_radius_is_half_the_distance_between_the_edges():
    flat = {"L": [0, -1, 0], "R": [0, 1, 0]}
    assert fillets._round_between(line("L|T", 0.0), line("R|T", 10.0), flat) == 5
    assert fillets._round_between(line("L|T", 0.0), line("R|T", 10.0), {**flat, "R": [0, 0.8, 0.6]}) is None
    assert fillets._round_between(line("L|T", 0.0), line("R|T", 10.0), {"L": [0, -1, 0]}) is None    # a curved side
    assert fillets._round_between(line("L|T", 0.0), {**line("R|T", 10.0), "end": [40.0, 11.0, 20.0]}, flat) is None
    assert fillets._round_between(circle(20, 0), circle(20, 6), {}) == 3      # a disc's rim
    assert fillets._round_between(circle(20, 6), circle(12, 6), {}) == 4      # a tube's end
    assert fillets._round_between(circle(20, 0), circle(12, 6), {}) is None


def test_solidcraft_rounds_the_whole_face(tmp_path):
    from sw2sc.verify import find_cli
    cli = find_cli()
    if not cli:
        pytest.skip("solidcraft-cli not found")
    script, box, out = (str(tmp_path / n) for n in ("a.json", "a.solidcraft", "b.solidcraft"))
    with open(script, "w", encoding="utf-8") as fh:
        json.dump([{"command": "solid.box", "params": {"length": 40, "width": 10, "height": 20}}], fh)
    subprocess.run([cli, "run", script, "--out", box], capture_output=True, timeout=120)
    with open(box, encoding="utf-8") as fh:
        design = json.load(fh)
    edges: list = []
    fillets.body_edges(design, cli, str(tmp_path), edges)
    edges = [(m, n) for m, n in edges if m[0] == 20 and m[2] == 20]
    radius = fillets.full_round_radius(design, edges, cli, str(tmp_path))
    assert radius == 5
    with open(script, "w", encoding="utf-8") as fh:
        json.dump([{"command": "solid.fillet", "params": {"edges": [m for m, _n in edges], "radius": repr(radius)}}], fh)
    subprocess.run([cli, "run", script, "--in", box, "--out", out], capture_output=True, timeout=120)
    body = json.loads(subprocess.run([cli, "eval", out], capture_output=True, timeout=120).stdout)["bodies"][0]
    assert body["volume_mm3"] == pytest.approx(40 * (10 * 15 + math.pi * 25 / 2), rel=1e-6)
    assert body["face_types"] == {"cylinder": 1, "plane": 5}
