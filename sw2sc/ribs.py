"""Ribs: a wall grown from an open sketch contour to the body, read from the rib's own record.

The record keeps the wall's thickness as its dimension D1 and, 31 or 29 bytes past that value, the
dimension's two ends in the model (6 doubles, m): one on each face of the wall. Where they lie
against the sketch says on which side of it the thickness goes. The same two ends follow an
extrude's depth. See docs/clean-room.md, "Rib records"."""
from __future__ import annotations

import math
import re
import struct

_D1 = b"\xff\xfe\xff\x02D\x001\x00"
_ENDS = (31, 29)     # from the thickness to the dimension's two ends; the second in files saved by 2016 or earlier
_PROFILE = 163       # from the end of the feature's name to its sketch's id
_NESTED = 24         # from the end of the feature's name to its sketch, where the record holds that itself
_CHOSEN = re.compile(rb"(?=\x01\x00\x00\x00\xff\xff\xff\xff(.{4})(.{4})\x01\x00\x00\x00\x05\x00\x00\x00\xff\xfe\xff)", re.S)
_NO_THICKNESS = "rib: its thickness isn't read"
WRITES_WALLS = True   # whether design.py writes a rib's `rib_walls`; without it such a rib is left out
TOL = 1e-4           # mm


def read_wall(b: bytes, start: int, end: int):
    """A rib's (thickness mm, the two ends of its dimension mm or None); None when unread."""
    from .sketchread import _param_value
    at = b.find(_D1, start, end)
    t = _param_value(b, at) if at >= 0 else None
    if t is None or not math.isfinite(t) or not 1e-7 < abs(t) < 10:
        return None
    t = abs(t)
    for sign in (1, -1):
        v = b.find(struct.pack("<d", sign * t), at, min(at + 80, end))
        for skip in _ENDS if v >= 0 else ():
            if v + skip + 48 > min(end, len(b)):
                continue
            p = struct.unpack_from("<6d", b, v + skip)
            if all(math.isfinite(c) and abs(c) < 1e4 for c in p) and abs(math.dist(p[:3], p[3:]) - t) * 1000 < TOL:
                return t * 1000, [[c * 1000 for c in p[:3]], [c * 1000 for c in p[3:]]]
    return t * 1000, None


def chosen_curves(sk, b: bytes, start: int, end: int) -> set | None:
    """The curves a sketch's record says its feature uses, as ("line" or "arc", index): each
    selection holds the ids of the curve's two end points. None where there are no selections or
    one names no curve."""
    ends = {frozenset(c): ("line", n) for n, c in enumerate(sk.lines)}
    ends.update({frozenset(a[:2]): ("arc", n) for n, a in enumerate(sk.arcs)})
    out = {ends.get(frozenset(struct.unpack("<2I", m[1] + m[2]))) for m in _CHOSEN.finditer(b, start, min(end, len(b)))}
    return out if out and None not in out else None


def separate_lines(sk, chosen: set | None) -> list[str] | None:
    """The ids of the lines a rib uses when no two of them meet: one wall each. `chosen`: the
    curves its sketch's record selects (see chosen_curves)."""
    from .design import _construction_arc
    if sk.spatial_lines or any(n not in sk.construction_circles for n in range(len(sk.circles))) or \
            sk.ellipses or sk.conics or sk.splines:
        return None
    if any(k == "arc" for k, _n in chosen) if chosen else any(not _construction_arc(sk, n) for n in range(len(sk.arcs))):
        return None
    use = [n for n in range(len(sk.lines)) if (("line", n) in chosen if chosen else n not in sk.construction)]
    if len(use) < 2 or any(p not in sk.points for n in use for p in sk.lines[n]):
        return None
    ends = [tuple(round(v * 1e7) for v in sk.points[p]) for n in use for p in sk.lines[n]]
    return [f"l{n + 1}" for n in use] if len(set(ends)) == len(ends) else None


def read_nested(f, b: bytes, feats: list) -> None:
    """A rib whose record holds its sketch: a second feature on a sketch gets a copy of it, written
    inside the feature's own record, and the rest of the rib's data follows the copy."""
    i = b.find(b"\xff\xfe\xff", f.offset, f.offset + 40)
    after = sorted((g for g in feats if g.offset > f.offset), key=lambda g: g.offset)
    if i < 0 or not after or after[0].kind != "sketch" or after[0].offset != i + 4 + 2 * b[i + 3] + _NESTED:
        return
    prof, end = after[0], after[1].offset if len(after) > 1 else len(b)
    walls, at = [], b.find(_D1, prof.offset, end)
    while at >= 0:
        wall = read_wall(b, at, end)
        if wall and wall[1]:
            walls.append(wall)
        at = b.find(_D1, at + 1, end)
    if len(walls) != 1:
        return
    sk = prof.sketch
    chosen = chosen_curves(sk, b, prof.offset, end)
    if chosen:
        # the copy keeps the sketch's other curves, which this rib doesn't use
        sk.construction |= {n for n in range(len(sk.lines)) if ("line", n) not in chosen}
        sk.construction_arcs |= {n for n in range(len(sk.arcs)) if ("arc", n) not in chosen}
    if open_chain(sk) is None:
        f.reason = "rib: its sketch isn't one open chain of curves"
        return
    sk.used = True
    f.kind, f.reason, f.profile, f.thin_mm, f.rib, f.rib_unnamed = "rib", "", prof.name, walls[0][0], {"sides": walls[0][1]}, False
    feats.remove(prof)
    feats.insert(feats.index(f), prof)


def profile_id(b: bytes, start: int, end: int) -> int | None:
    """The id of the sketch a rib's record names."""
    i = b.find(b"\xff\xfe\xff", start, min(start + 40, end))
    if i < 0 or i + 4 > len(b):
        return None
    at = i + 4 + 2 * b[i + 3] + _PROFILE
    return struct.unpack_from("<I", b, at)[0] if at + 4 <= min(end, len(b)) else None


def chain_ends(sk) -> list[tuple] | None:
    """The sketch's drawn curves end to end, each as (its id, the point it starts at, the point it
    ends at), when they make one open chain."""
    from .design import _construction_arc
    if sk.spatial_lines or any(n not in sk.construction_circles for n in range(len(sk.circles))) or \
            getattr(sk, "ellipses", None) or getattr(sk, "conics", None):
        return None
    curves = [(f"l{n + 1}", a, c) for n, (a, c) in enumerate(sk.lines) if n not in sk.construction]
    curves += [(f"a{n + 1}", a[0], a[1]) for n, a in enumerate(sk.arcs) if not _construction_arc(sk, n)]
    curves += [(f"s{n + 1}", s[0], s[-1]) for n, s in enumerate(sk.splines) if s and n not in sk.construction_splines]
    if not curves or any(p not in sk.points for _id, a, c in curves for p in (a, c)):
        return None
    at = {p: tuple(round(v * 1e7) for v in sk.points[p]) for _id, a, c in curves for p in (a, c)}
    ends: dict = {}
    for n, (_id, a, c) in enumerate(curves):
        for p in (at[a], at[c]):
            ends.setdefault(p, []).append(n)
    if sum(len(ns) == 1 for ns in ends.values()) != 2 or any(len(ns) > 2 for ns in ends.values()):
        return None
    here, left, out = next(p for p, ns in ends.items() if len(ns) == 1), set(range(len(curves))), []
    while left:
        n = next((n for n in ends[here] if n in left), None)
        if n is None:
            return None
        left.remove(n)
        cid, a, c = curves[n]
        if at[a] != here:
            a, c = c, a
        out.append((cid, a, c))
        here = at[c]
    return out


def open_chain(sk) -> list[str] | None:
    """The ids of the sketch's drawn curves, end to end, when they make one open chain."""
    chain = chain_ends(sk)
    return chain and [cid for cid, _a, _c in chain]


def _on_curve(sk, u: float, v: float) -> bool:
    """Whether a point of the sketch plane (m) lies on one of its drawn lines or arcs' circles."""
    from .design import _construction_arc
    for n, (a, c) in enumerate(sk.lines):
        if n not in sk.construction and a in sk.points and c in sk.points:
            p, q = sk.points[a], sk.points[c]
            d = (q[0] - p[0], q[1] - p[1])
            ll = d[0] * d[0] + d[1] * d[1]
            k = max(0.0, min(1.0, ((u - p[0]) * d[0] + (v - p[1]) * d[1]) / ll)) if ll else 0.0
            if math.dist((u, v), (p[0] + k * d[0], p[1] + k * d[1])) * 1000 < TOL:
                return True
    for n, (a, _c, m) in enumerate(sk.arcs):
        if not _construction_arc(sk, n) and a in sk.points and m in sk.points and \
                abs(math.dist((u, v), sk.points[m]) - math.dist(sk.points[a], sk.points[m])) * 1000 < TOL:
            return True
    return False


def _beside(sk, p, q, t: float) -> int | None:
    """Which side of its contour a wall in the sketch plane lies on, one end of its thickness (m)
    on a line of the contour and the other square to it: 1 to the left of the contour's run from
    its first curve, -1 to the right."""
    for cid, a, c in chain_ends(sk) or []:
        if cid[0] != "l":
            continue
        (ax, ay), (cx, cy) = sk.points[a], sk.points[c]
        ln = math.dist((ax, ay), (cx, cy))
        if not ln:
            continue
        ux, uy = (cx - ax) / ln, (cy - ay) / ln
        for (u, v), (fu, fv) in ((p, q), (q, p)):
            run, off = (u - ax) * ux + (v - ay) * uy, ux * (v - ay) - uy * (u - ax)
            far = ux * (fv - ay) - uy * (fu - ax)
            if abs(off) * 1000 < TOL and -TOL < run * 1000 < ln * 1000 + TOL and abs(abs(far) * 1000 - t) < TOL:
                return 1 if far > 0 else -1
    return None


def wall_side(sides, thickness: float, plane, sk) -> tuple[str, int] | None:
    """How the wall lies against its sketch, from its dimension's two ends: "across" the sketch
    plane or, grown along its normal, "along" it; and 0 midway, or 1 or -1 on one side: along or
    against the normal (x cross y), or of the contour (see _beside). None where they don't fit."""
    if not sides or plane is None:
        return None
    (x, y, _n), o = plane[0], plane[1]
    n = (x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0])
    a, c = (sum((p[k] - o[k] * 1000) * n[k] for k in range(3)) for p in sides)
    if abs(abs(a - c) - thickness) < TOL:
        for side in (0, 1, -1):
            if abs((a + c) / 2 - side * thickness / 2) < TOL:
                return "across", side
    elif abs(a) < TOL and abs(c) < TOL:
        p, q = (tuple(sum((e[k] / 1000 - o[k]) * v[k] for k in range(3)) for v in (x, y)) for e in sides)
        side = 0 if _on_curve(sk, (p[0] + q[0]) / 2, (p[1] + q[1]) / 2) else _beside(sk, p, q, thickness)
        return None if side is None else ("along", side)
    return None


def rise(sketch: dict, chain: list[str]) -> float:
    """How far a written contour stands from the line through its two ends, at its furthest point."""
    curves = {c["id"]: c for c in sketch["curves"]}
    pos = [p["pos"] for p in sketch["points"]]
    pts = [pos[curves[cid][k]] for cid in chain if cid in curves for k in ("a", "b")]
    ends = [p for p in pts if sum(math.dist(p, q) < TOL for q in pts) == 1]
    if len(ends) != 2 or (length := math.dist(*ends)) < TOL:
        return 0.0
    (ax, ay), (bx, by) = ends
    return max(abs((bx - ax) * (p[1] - ay) - (by - ay) * (p[0] - ax)) for p in pts) / length


def write_beside(sketch: dict, chain: list[str], side: int, half: float, param: str, tag: str) -> list[str] | None:
    """Adds to a written sketch its contour's lines set over to one side by half the wall
    (`param`, `half` mm), which SolidCraft's wall is midway on; the new lines' ids. The contour
    itself stays as construction. None where it isn't all lines."""
    curves, points, cons = sketch["curves"], sketch["points"], sketch["constraints"]
    at = {c["id"]: n for n, c in enumerate(curves)}
    if any(cid not in at or curves[at[cid]]["type"] != "line" for cid in chain):
        return None
    where = lambda n: points[n]["pos"]  # noqa: E731
    run = [(curves[at[cid]]["a"], curves[at[cid]]["b"]) for cid in chain]
    near = lambda a, c: math.dist(where(a), where(c)) < TOL  # noqa: E731
    if len(run) > 1 and (near(run[0][0], run[1][0]) or near(run[0][0], run[1][1])):
        run[0] = run[0][::-1]
    for k in range(1, len(run)):
        if near(run[k][1], run[k - 1][1]):
            run[k] = run[k][::-1]
    normals = []
    for a, c in run:
        ln = math.dist(where(a), where(c))
        if ln < TOL:
            return None
        normals.append((-side * (where(c)[1] - where(a)[1]) / ln, side * (where(c)[0] - where(a)[0]) / ln))
    first = len(points)
    for k in range(len(run) + 1):
        p, q = normals[max(k - 1, 0)], normals[min(k, len(run) - 1)]
        turn = 1 + p[0] * q[0] + p[1] * q[1]
        if turn < 1e-6:          # it doubles back on itself
            del points[first:]
            return None
        o = where(run[k][0] if k < len(run) else run[-1][1])
        points.append({"fixed": False, "id": f"{tag}{k}",
                       "pos": [round(o[i] + half * (p[i] + q[i]) / turn, 9) for i in (0, 1)]})
    if not any("param" in con for con in cons):
        # no dimension holds the contour: it stays put when the thickness changes
        for n in {n for pair in run for n in pair}:
            points[n]["fixed"] = True
    out = []
    for k, cid in enumerate(chain):
        sketch["counters"]["l"] += 1
        out.append(f"l{sketch['counters']['l']}")
        curves.append({"a": first + k, "b": first + k + 1, "construction": False, "id": out[-1], "type": "line"})
        for con in ({"type": "parallel", "a": len(curves) - 1, "b": at[cid]},
                    {"type": "point_line_distance", "p": first + k, "l": at[cid], "param": param, "value": round(half, 9)}):
            sketch["counters"]["k"] += 1
            cons.append({**con, "id": f"k{sketch['counters']['k']}"})
        curves[at[cid]]["construction"] = True
    return out


def settle(f, sk) -> str | None:
    """Puts the sketch planes the rib's dimension fits first; the reason where none does, or
    where the wall isn't one the design can hold."""
    if not f.rib:
        return None
    mid = [(a + c) / 2000 for a, c in zip(*f.rib["sides"])]

    def score(plane):
        how = wall_side(f.rib["sides"], f.thin_mm, plane, sk)
        if how is None:
            return 0
        (x, y, _n), o = plane[0], plane[1]
        d = [mid[k] - o[k] for k in range(3)]
        on = _on_curve(sk, sum(p * q for p, q in zip(d, x)), sum(p * q for p, q in zip(d, y)))
        return 2 if on or how[0] == "along" else 1

    if f.rib_walls:
        # each wall midway on its line: one set over to a side isn't written
        fits = lambda p: wall_side(f.rib["sides"], f.thin_mm, p, sk) in (("across", 0), ("along", 0))  # noqa: E731
        if not any(fits(p) for p in sk.planes):
            return "rib: separate walls beside their lines aren't written"
        sk.planes = sorted(sk.planes, key=lambda p: not fits(p))
        return None
    scores = [score(p) for p in sk.planes]
    if not any(scores):
        return "rib: its thickness doesn't fit its sketch's plane"
    sk.planes = [p for _s, p in sorted(zip(scores, sk.planes), key=lambda sp: -sp[0])]
    return None


def read_rib(f, b: bytes, start: int, end: int, dims: list, feats: list, last) -> None:
    """Fills a rib's thickness, sides and profile, or makes it a TBD that says what is missing."""
    fid = profile_id(b, start, end)
    named = [g for g in feats if g.kind == "sketch" and g.sketch and fid and g.fid == fid]
    prof = named[0] if len(named) == 1 else last
    wall = read_wall(b, start, end)
    # where the sketch's own record ends
    stop = min([g.offset for g in feats if prof and g.offset > prof.offset] + [start])
    why = None
    if any(k != "D1" and not (k == "D3" and f.draft_deg) for k, _v in dims):
        why = "rib: a dimension besides its thickness (a draft) isn't decoded"
    elif wall is None:
        why = _NO_THICKNESS
    elif prof is not None and open_chain(prof.sketch) is None and wall[1] and \
            (walls := separate_lines(prof.sketch, chosen_curves(prof.sketch, b, prof.offset, stop))):
        f.rib_walls = walls
        if not WRITES_WALLS:
            why = "rib: its sketch has separate lines, one wall each, which aren't written yet"
    elif prof is None or open_chain(prof.sketch) is None:
        why = "rib: its sketch isn't one open chain of curves"
    if why:
        f.kind, f.reason = "tbd", why
        return
    prof.sketch.used = True
    f.profile, f.thin_mm = prof.name, wall[0]
    f.rib = {"sides": wall[1]} if wall[1] else {}
    f.rib_unnamed = len(named) != 1


def finish(feats: list, b: bytes = b"") -> None:
    """Once every sketch is read and has its planes: reads the ribs that hold their own sketch, and
    sets each rib against its sketch's planes."""
    for f in [f for f in feats if f.kind == "tbd" and f.reason == _NO_THICKNESS]:
        read_nested(f, b, feats)
    for f in feats:
        if f.kind == "rib":
            sk = next(g.sketch for g in feats if g.kind == "sketch" and g.name == f.profile)
            why = settle(f, sk)
            if why:
                f.kind, f.reason = "tbd", why
