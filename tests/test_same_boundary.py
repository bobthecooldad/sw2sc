"""Two solids told to be one by their faces and edges, without cutting them from each other."""
import json
import math

from sw2sc import verify


def face(kind, area, at, normal=(0.0, 0.0, 1.0)):
    return {"surface_type": kind, "area": area, "centroid": list(at), "exact": True, "name": "x", "index": 0,
            "point": list(at), "plane_normal": list(normal) if kind == "plane" else None}


def line(a, b):
    return list(a), list(b), [(p + q) / 2 for p, q in zip(a, b)], math.dist(a, b)


def test_faces_pair():
    part = [face("plane", 9.6, (0, 0, 1)), face("spline", 0.416, (5, 1, 0))]
    # the round SolidCraft computes lies some thousandths from the saved one and is of another kind
    assert verify.faces_pair(part, [face("other", 0.416001, (5.003, 1, 0)), face("plane", 9.60001, (0, 0, 1))], 0.01)
    # a round elsewhere, of another size, a face more, a flat face that isn't flat or is turned
    assert not verify.faces_pair(part, [face("other", 0.416, (5.03, 1, 0)), part[0]], 0.01)
    assert not verify.faces_pair(part, [face("other", 0.42, (5, 1, 0)), part[0]], 0.01)
    assert not verify.faces_pair(part, part + [part[1]], 0.01)
    assert not verify.faces_pair(part, [part[1], face("other", 9.6, (0, 0, 1))], 0.01)
    assert not verify.faces_pair(part, [face("plane", 9.6, (0, 0, 1), (0, 0.01, 0.99995)), part[1]], 0.01)
    assert not verify.faces_pair([], [], 0.01)


def test_edges_pair():
    def ring(x):
        return [x, 0, 0], [x, 0, 0], [-x, 0, 0], 12.566
    a, b, c, d = (0, 0, 0), (10, 0, 0), (10, 5, 0), (0, 5, 0)
    edges = [line(a, b), line(b, c), line(c, d), line(d, a), ring(2)]
    # run the other way, begun elsewhere on the ring, one in two pieces
    assert verify.edges_pair(edges, [line(b, a), line(b, c), line(c, (4, 5, 0)), line((4, 5, 0), d), line(d, a), ring(-2)], 0.01)
    # one elsewhere, one missing, most of them different
    assert not verify.edges_pair(edges, [line(a, b), line(b, c), line(c, (0, 6, 0)), line(d, a), ring(2)], 0.01)
    assert not verify.edges_pair(edges, edges[:4], 0.01)
    assert not verify.edges_pair(edges, [line(a, c), line(b, d), line(c, a), line(d, b), ring(2)], 0.01)


def test_the_slit_of_a_round_face_is_no_edge(monkeypatch):
    from sw2sc import fillets

    def records(_design, _cli, _tmp, records):
        records += [{"start": [0, 0, 0], "end": [5, 0, 0], "mid": [2.5, 0, 0], "length": 5.0, "name": name}
                    for name in ("F3:side:c1", "F3:side:c1|F3:top", None)]
    monkeypatch.setattr(fillets, "body_edges", records)
    assert len(verify._design_edges("cli", {}, "tmp")) == 3
    assert len(verify._design_edges("cli", {}, "tmp", False)) == 2
    # a blend is one face, though its name holds the two it lies between
    assert not verify._between_faces("F5:blend(F3:top|F4:side:c1)")
    assert verify._between_faces("F3:top|F5:blend(F3:top|F4:side:c1)")
    assert verify._between_faces("F5:blend(F3:top|F4:side:c1)|F4:side:c1")


def test_the_boundary_check_needs_the_measurements_to_agree(monkeypatch, tmp_path):
    from sw2sc import fillets
    good = {"volume": 100.0, "area": 160.0, "lo": [0, 0, 0], "hi": [10, 5, 2], "errors": [], "com": [5, 2.5, 1], "bodies": ["b"]}
    numbers = {"ref": good, "cand": good}
    for name in ("ref", "cand"):
        (tmp_path / name).write_text(json.dumps({"features": []}), encoding="utf-8")
    monkeypatch.setattr(verify, "evaluate", lambda _cli, path: numbers[str(path).replace(chr(92), "/").rsplit("/", 1)[1]])
    monkeypatch.setattr(fillets, "body_faces", lambda *_: [face("plane", 9.6, (0, 0, 1))])
    monkeypatch.setattr(verify, "_design_edges", lambda *_: [line((0, 0, 0), (10, 0, 0)), line((10, 0, 0), (10, 5, 0))])
    ref, cand = str(tmp_path / "ref"), str(tmp_path / "cand")
    assert verify.same_boundary("cli", ref, cand)
    # the part's own solid can hold two bodies as one
    numbers["cand"] = dict(good, bodies=["b", "c"])
    assert verify.same_boundary("cli", ref, cand)
    for change in ({"volume": 100.01}, {"area": 161.0}, {"com": [5.1, 2.5, 1]}, {"errors": ["x"]}):
        numbers["cand"] = dict(good, **change)
        assert not verify.same_boundary("cli", ref, cand)
