"""A round or chamfer can name faces that a mirror copied. The part here is generated: a plate, a
notch cut down to the plate's top, and the notch's mirror image."""
from sw2sc import fillets
from sw2sc.features import Feature

DESIGN = {"params": [], "features": [
    {"id": 2, "name": "Plate", "type": "extrude", "operation": "new_body"},
    {"id": 5, "name": "Sketch2", "type": "sketch",
     "plane": {"type": "custom", "plane": {"origin": [10, 0, 0], "x_dir": [0, 1, 0], "y_dir": [0, 0, 1]}},
     "sketch": {"points": [{"pos": p} for p in ([-1, 10], [5, 10], [5, 21], [-1, 21])],
                "curves": [{"id": f"l{k + 1}", "type": "line", "a": k, "b": (k + 1) % 4} for k in range(4)]}},
    {"id": 6, "name": "Notch", "type": "extrude", "operation": "cut", "sketch": 5,
     "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]},
     "extent": {"convention": "total_distance", "direction": "negative", "distance": "4"}},
    {"id": 7, "name": "Mirror", "type": "mirror", "features": [6],
     "plane": {"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [0, 1, 0], "y_dir": [0, 0, 1]}}}]}
RIGHT = {"F2:top|F6:bottom": ([6, 0, 10], [6, 5, 10]), "F2:top|F6:side:l2": ([6, 5, 10], [10, 5, 10])}
LEFT = {n + "@F7.1": tuple([-p[0], *p[1:]] for p in ends) for n, ends in RIGHT.items()}
UPRIGHT = {"F6:bottom|F6:side:l2": ([6, 5, 10], [6, 5, 20]), "F6:bottom@F7.1|F6:side:l2@F7.1": ([-6, 5, 10], [-6, 5, 20])}


def offered(monkeypatch, refs, height=10):
    edges = {**RIGHT, **LEFT, **UPRIGHT}
    found = [{"name": n, "start": a, "end": b, "mid": [(p + q) / 2 for p, q in zip(a, b)],
              "length": sum(abs(p - q) for p, q in zip(a, b))} for n, (a, b) in edges.items()]

    def body_edges(design, cli, tmp, raw=None, records=None):
        if raw is not None:
            raw.extend((e["mid"], e["name"]) for e in found)
        if records is not None:
            records.extend(found)
        return [(fc, e["mid"], e["name"]) for e in found if (fc := fillets._faces(e["name"], design))]
    monkeypatch.setattr(fillets, "body_edges", body_edges)
    monkeypatch.setattr(fillets, "body_faces", lambda *a: [{"name": "F2:top", "plane_normal": [0, 0, 1], "point": [0, 1, height]}])
    feats = [Feature("boss", "Plate", 0, "", fid=30), Feature("cut", "Notch", 0, "", fid=31), Feature("mirror", "Mirror", 0, "", fid=32)]
    chamfer = Feature("chamfer", "Chamfer", 0, "", fid=33, edges=refs)
    return [{n for _mid, n in edges} for edges, _maps in fillets._candidates(DESIGN, chamfer, feats, "", "")]


# (the notch's side 1 lies in the plate's top, which keeps the plate's name; the mirror gives the
# copies of the notch's sides 1 and 2 one number)
NOTCH = [(("side", 31, 2), ("side", 31, 1)), (("end", 31, 1), ("side", 31, 1))]
COPY = [(("side", 32, 0x80A0), ("side", 32, 0x80A0)), (("side", 32, 0x80A0), ("side", 32, 0x8041))]


def test_a_copied_face_belongs_to_the_mirror():
    assert fillets._faces("F6:side:l2@F7.1|F2:top", DESIGN) == (("side", 7, "F6:side:l2@1"), ("end", 2, "top"))
    assert fillets._faces("F6:bottom@F7.2#3|F2:top", DESIGN)[0] == ("side", 7, "F6:bottom@2")


def test_a_cuts_side_in_the_plane_of_an_earlier_face_is_offered(monkeypatch):
    assert set(RIGHT) in offered(monkeypatch, NOTCH)
    assert set(RIGHT) not in offered(monkeypatch, NOTCH, height=11)


def test_edges_of_a_mirrored_notch_are_offered(monkeypatch):
    assert set(RIGHT) | set(LEFT) in offered(monkeypatch, NOTCH + COPY)
    assert all(names <= set(LEFT) | {"F6:bottom@F7.1|F6:side:l2@F7.1"} for names in offered(monkeypatch, COPY))
