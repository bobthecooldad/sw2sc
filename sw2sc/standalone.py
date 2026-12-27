"""Preserve unambiguous independent sketches alongside an unchanged imported body."""
from copy import deepcopy
from math import isfinite
from . import design


def applies(features):
    kinds = {f.kind for f in features}
    return {"import", "sketch"} <= kinds and kinds <= {"import", "sketch", "plane", "absorbed"}


def reason(sk):
    if sk.used:
        return "sketch is referenced by another feature"
    if not sk.planes:
        return "sketch plane not read"
    if len(sk.planes) != 1 and sk.dropped:
        return "sketch plane has multiple possible frames and curve records are incomplete"
    if len(sk.planes) != 1:
        return "sketch plane has multiple possible frames"
    if sk.problems:
        return "sketch geometry is incomplete"
    if sk.dropped:
        return "sketch has incomplete curve records"
    if sk.arcs or sk.splines or sk.ellipses or sk.conics or sk.spatial_lines or sk.alt_centres:
        return "sketch curves need a rebuild to resolve their geometry"
    if not sk.lines and not sk.circles:
        return "sketch has no readable curves"
    axes, origin, _how = sk.planes[0]
    dot = lambda a, b: sum(x*y for x, y in zip(a, b))
    cross = [axes[0][1]*axes[1][2]-axes[0][2]*axes[1][1],
             axes[0][2]*axes[1][0]-axes[0][0]*axes[1][2],
             axes[0][0]*axes[1][1]-axes[0][1]*axes[1][0]]
    if (not all(isfinite(v) for v in (*origin, *(v for axis in axes for v in axis)))
            or any(abs(dot(a, a)-1) > 1e-6 for a in axes)
            or any(abs(dot(axes[a], axes[b])) > 1e-6 for a, b in ((0, 1), (0, 2), (1, 2)))
            or dot(cross, axes[2]) < 1-1e-6):
        return "sketch plane is invalid"
    point = lambda p: (p == 0 and p not in sk.points) or (p in sk.points and all(isfinite(v) for v in sk.points[p]))
    if (any(not all(isfinite(v) for v in p) for p in sk.points.values())
            or any(not point(a) or not point(b) or a == b for a, b in sk.lines)
            or any(not point(p) or not isfinite(r) or r <= 0 for p, r in sk.circles)):
        return "sketch curve points or radii are invalid"
    return None


def append(features, base, summary):
    candidate = deepcopy(base)
    component = base["components"][0]["id"]
    next_id = base.get("next_id", 4)
    count = 0
    for i, f in enumerate(features):
        if f.kind != "sketch":
            continue
        sk = deepcopy(f.sketch)
        why = f.reason or (reason(sk) if sk else "sketch data not read")
        if not why:
            feature = design.sketch_feature(sk, next_id, True)
            existing = candidate.get("params", [])
            if sk.name != f.name:
                why = "sketch feature name does not match"
            elif sk.dims_skipped or sk.relations_skipped:
                why = "sketch constraints could not all be written"
            elif any(p["name"] == q["name"] for p in sk.params for q in existing):
                why = "sketch parameter names conflict"
            elif any(g.get("name") == feature["name"] for g in candidate["features"]):
                why = "sketch feature name conflicts"
            else:
                feature["component"] = component
                candidate["features"].append(feature)
                candidate.setdefault("params", []).extend(sk.params)
                next_id += 1
                candidate["next_id"] = next_id
                count += 1
        if why:
            summary[i].update(status="tbd", why=why)
    return candidate, count


def reject(summary):
    for entry in summary:
        if entry["kind"] == "sketch" and entry["status"] == "read":
            entry.update(status="tbd", why="the sketch could not be checked beside the imported body")
