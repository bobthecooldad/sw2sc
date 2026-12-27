"""Sketches drawn on a face, put on that face in the rebuilt tree, so that they move with it when
an earlier size changes. The Rust converter's `on_face.rs` does the same."""
from __future__ import annotations

import copy
import json
import os
import tempfile

OFF_MM = 1e-4   # how far a sketch's plane may lie from the face it was drawn on


def _dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def _cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def _one_plane(p, n, q, m):
    """Whether both planes, each a point (mm) and a normal, are one."""
    return abs(_dot(n, m)) > 1 - 1e-9 and abs(_dot([b - a for a, b in zip(p, q)], n)) < OFF_MM


def drawn_on_a_face(sk, origin, normal):
    """Whether the file says that the sketch was drawn on a face, and that face lies in this plane.
    A sketch on a plane feature that a face happens to lie in was not."""
    return any(("face it is on" in how or "face the sketch is on" in how)
               and _one_plane(origin, normal, [c * 1000 for c in t], _cross(r[0], r[1])) for r, t, how in sk.planes)


def only_face(faces, plane):
    """The one flat face in the plane, as a sketch's plane names it; None where none or several lie there."""
    n = _cross(plane["x_dir"], plane["y_dir"])
    there = [f for f in faces or [] if f.get("plane_normal") and f.get("point")
             and _one_plane(plane["origin"], n, f["point"], f["plane_normal"])]
    if len(there) != 1 or not there[0].get("name"):
        return None
    return {"type": "face", "name": there[0]["name"], "at": there[0]["point"], "plane": plane}


def attach(reference, tree, feats, cli):
    """`tree` with each such sketch on its face, where it still builds `reference`. None where
    nothing changes. A sketch whose face doesn't hold it keeps its fixed plane."""
    from . import fillets, verify
    with tempfile.TemporaryDirectory(prefix="sw2sc-face-") as tmp:
        def saved(design, name):
            path = os.path.join(tmp, name)
            with open(path, "w", encoding="utf-8") as fh:
                json.dump(design, fh)
            return path

        found = []
        for i, g in enumerate(tree["features"]):
            at = g.get("plane")
            if not i or not isinstance(at, dict) or at.get("type") != "custom" or not isinstance(g.get("sketch"), dict):
                continue
            plane = at["plane"]
            n = _cross(plane["x_dir"], plane["y_dir"])
            if any(f.name == g["name"] and f.sketch and drawn_on_a_face(f.sketch, plane["origin"], n) for f in feats):
                on = only_face(fillets.body_faces(dict(tree, features=tree["features"][:i]), cli, tmp), plane)
                if on:
                    found.append((i, on))
        if not found:
            return None
        was = verify.evaluate(cli, saved(tree, "was.solidcraft"))

        def put(base, on):
            out = copy.deepcopy(base)
            for i, plane in on:
                out["features"][i]["plane"] = plane
            return out

        def holds(design):
            got = verify.evaluate(cli, saved(design, "trial.solidcraft"))
            return bool(got) and not got.get("errors") and verify.same(got, was) and verify.same_volume(got, was)

        out = put(tree, found)
        if not holds(out):
            out = tree   # one of them loses its face: each by itself
            for one in found:
                trial = put(out, [one])
                if holds(trial):
                    out = trial
        if out == tree or not verify.same_shape(cli, saved(reference, "ref.solidcraft"), saved(out, "cand.solidcraft")):
            return None
        return out
