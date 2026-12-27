"""A round or chamfer can name two faces of an imported body, which come from no sketch curve."""
import pytest

from sw2sc import features  # noqa: F401  (features first: the readers import each other)
from sw2sc import fillets
from sw2sc.features import Feature

EDGES = ["F1:face:0|F1:face:1", "F1:face:1|F1:face:2~1", "F1:face:2|F1:face:2", "F3:side:c1|F3:top"]


def candidates(monkeypatch, kind, edges):
    prefix = {"features": [
        {"id": 1, "name": "Body", "type": kind},
        {"id": 2, "name": "Sketch", "type": "sketch", "sketch": {"points": [], "curves": [{"id": "c1", "type": "circle", "center": 0}]}},
        {"id": 3, "name": "Cut", "type": "extrude", "sketch": 2}]}
    feats = [Feature("import", "Body", 0, "", fid=24), Feature("cut", "Cut", 1, "", fid=31)]
    chamfer = Feature("chamfer", "Chamfer", 2, "", edges=edges)
    found = [(fillets._faces(n, prefix), [float(k), 0.0, 0.0], n) for k, n in enumerate(EDGES)]
    monkeypatch.setattr(fillets, "body_edges", lambda *a, **k: found)
    return [[n for _mid, n in picked] for picked, _maps in fillets.candidates(prefix, chamfer, feats, "", "")]


IMPORTED = (("side", 24, 1), ("side", 24, 0))
CUT = (("end", 31, 1), ("side", 31, 2))


def test_an_edge_between_two_imported_faces_is_offered(monkeypatch):
    assert candidates(monkeypatch, "import", [CUT, IMPORTED]) == [
        ["F3:side:c1|F3:top", "F1:face:0|F1:face:1"], ["F3:side:c1|F3:top", "F1:face:1|F1:face:2~1"]]


@pytest.mark.parametrize("kind", ["sheet_plate", "extrude"])
def test_two_numbered_faces_of_a_built_body_are_still_a_seam(monkeypatch, kind):
    assert candidates(monkeypatch, kind, [IMPORTED]) == []
