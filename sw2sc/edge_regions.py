"""Picked sketch regions that end at edges of the body the sketch lies on.

SolidWorks closes a region of a sketch with the model edges in the sketch's plane too. The region's
record names such an edge by a number no curve record of the sketch has. A curve deleted and drawn
again after the region was picked leaves such a number too: the new one has another. The rebuild
looks for it among the curves of the sketch no region names, and among the edges the body has at
that point in the sketch's plane: one that meets each curve the record puts next to it. An edge is
then drawn in the sketch, and the region picked."""
from __future__ import annotations

import copy
import math

NEAR = 1e-6     # how far (m) a curve can be from the edge it ends at
WAYS = 8        # the most ways to take the edges that are tried
KEPT = 64       # the most ways kept from one region to the next
STEPS = 200000  # the most curves looked at


def _off_segment(p, a, b) -> float:
    dx, dy = b[0] - a[0], b[1] - a[1]
    l2 = dx * dx + dy * dy
    t = min(1.0, max(0.0, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2)) if l2 > 0 else 0.0
    return math.dist(p, (a[0] + t * dx, a[1] + t * dy))


def _round(c):
    kind, v = c
    return (v[4:6], math.dist(v[:2], v[4:6])) if kind == "arc" else (v[:2], v[2]) if kind == "circle" else None


def meet(a, b) -> bool:
    """Whether two curves meet, an arc taken as its whole circle. A curve is its kind and numbers in
    metres: a line's ends, an arc's ends (anticlockwise) and centre, a circle's centre and radius."""
    ra, rb = _round(a), _round(b)
    if ra and rb:
        d = math.dist(ra[0], rb[0])
        return abs(ra[1] - rb[1]) - NEAR < d < ra[1] + rb[1] + NEAR
    if ra or rb:
        (m, r), line = (ra, b) if ra else (rb, a)
        p, q = line[1][:2], line[1][2:]
        return _off_segment(m, p, q) < r + NEAR and max(math.dist(m, p), math.dist(m, q)) > r - NEAR
    p, q, u, v = a[1][:2], a[1][2:], b[1][:2], b[1][2:]
    side = lambda a, b, c: (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])  # noqa: E731
    return (side(p, q, u) * side(p, q, v) < 0 and side(u, v, p) * side(u, v, q) < 0
            or min(_off_segment(p, u, v), _off_segment(q, u, v), _off_segment(u, p, q), _off_segment(v, p, q)) < NEAR)


def _drawn(sk, cid: str):
    n = int(cid[1:]) - 1
    curves = {"l": sk.lines, "a": sk.arcs, "c": sk.circles}.get(cid[0])
    if curves is None or not 0 <= n < len(curves):
        return None
    ids = curves[n][:1] if cid[0] == "c" else curves[n]
    if any(pid not in sk.points for pid in ids):
        return None
    v = tuple(x for pid in ids for x in sk.points[pid])
    return ("line", v) if cid[0] == "l" else ("arc", v) if cid[0] == "a" else ("circle", (*v, curves[n][1]))


def _same(a, b) -> bool:
    if a[0] != b[0]:
        return False
    if a[0] == "line":
        return any(max(math.dist(a[1][:2], x), math.dist(a[1][2:], y)) < NEAR for x, y in
                   ((b[1][:2], b[1][2:]), (b[1][2:], b[1][:2])))
    return max(abs(x - y) for x, y in zip(a[1], b[1])) < NEAR


def in_plane(edges: list, frame) -> list:
    """The edges (`model.edges`) that lie in the sketch's plane, as curves there, each once."""
    (x, y, n), t = frame
    out: list = []
    for e in edges:
        at = []
        for k in ("start", "end", "mid"):
            p = e.get(k)
            if not p or len(p) != 3:
                break
            d = [p[i] / 1000.0 - t[i] for i in range(3)]
            at.append(tuple(sum(d[i] * v[i] for i in range(3)) for v in (x, y, n)))
        if len(at) < 3 or max(abs(p[2]) for p in at) > NEAR:
            continue
        a, b, m = (p[:2] for p in at)
        length = (e.get("length") or 0.0) / 1000.0
        if math.dist(a, b) < NEAR:
            r = math.dist(a, m) / 2
            if r < NEAR or abs(length - math.tau * r) > 1e-3 * r:       # (a spline's loop)
                continue
            curve = ("circle", ((a[0] + m[0]) / 2, (a[1] + m[1]) / 2, r))
        elif abs(length - math.dist(a, b)) < NEAR:
            curve = ("line", (*a, *b))
        else:
            d = 2 * (a[0] * (m[1] - b[1]) + m[0] * (b[1] - a[1]) + b[0] * (a[1] - m[1]))
            if abs(d) < 1e-15:
                continue
            qa, qm, qb = (p[0] * p[0] + p[1] * p[1] for p in (a, m, b))
            c = ((qa * (m[1] - b[1]) + qm * (b[1] - a[1]) + qb * (a[1] - m[1])) / d,
                 (qa * (b[0] - m[0]) + qm * (a[0] - b[0]) + qb * (m[0] - a[0])) / d)
            r = math.dist(a, c)
            turn = lambda p, q: (math.atan2(q[1] - c[1], q[0] - c[0]) - math.atan2(p[1] - c[1], p[0] - c[0])) % math.tau  # noqa: E731,B023
            u, v = (a, b) if turn(a, m) < turn(a, b) else (b, a)
            if abs(length - turn(u, v) * r) > 1e-3 * r:     # (no arc)
                continue
            curve = ("arc", (*u, *v, *c))
        if not any(_same(o, curve) for o in out):
            out.append(curve)
    return out


def _own_curves(sk, regions: list) -> list:
    """The curves of the sketch, construction aside, that the regions name nowhere."""
    named = {cid for region in regions for cid, _side in region}
    left_out = {"l": set(sk.construction), "a": set(sk.construction_arcs) | set(sk.arc_construction),
                "c": set(sk.construction_circles)}
    out = []
    for kind, curves in (("l", sk.lines), ("a", sk.arcs), ("c", sk.circles)):
        for n in range(len(curves)):
            cid = f"{kind}{n + 1}"
            curve = None if n in left_out[kind] or cid in named else _drawn(sk, cid)
            if curve:
                out.append((cid, curve))
    return out


def ways(sk, regions: list, edges: list, frame) -> list:
    """The ways to take each curve the regions name that the sketch has no record of (`?n`): for a
    curve of the sketch they name nowhere (one drawn again has a new number), or for one of the
    body's edges. Each meets the curves next to it in its region."""
    pool = [({"own": cid}, curve) for cid, curve in _own_curves(sk, regions)]
    drawn = [c for c in (_drawn(sk, cid) for r in regions for cid, _side in r if cid[0] != "?") if c]
    # (an edge under a curve of the sketch is that curve)
    pool += [({c[0]: list(c[1])}, c) for c in in_plane(edges, frame)
             if not any(_same(o, c) for o in [q for _v, q in pool] + drawn)]
    used_in: dict = {}
    for k, region in enumerate(regions):
        for cid, _side in region:
            if cid[0] == "?":
                used_in.setdefault(cid, set()).add(k)
    steps = [STEPS]
    found = [({}, frozenset())]     # (what each `?n` is so far, in the pool; the regions so far)
    for k, region in enumerate(regions):
        ring = [cid for cid, _side in region]
        beside = {cid: [o for n, x in enumerate(ring) if x == cid for o in (ring[(n + 1) % len(ring)], ring[n - 1]) if o != cid]
                  for cid in ring if cid[0] == "?"}
        if not beside:
            continue
        shared = {cid for cid in beside if len(used_in[cid]) > 1}
        nxt: dict = {}
        for way, made in found:
            for full in _fill(way, beside, pool, sk, steps):
                key = (made | {frozenset(str(full.get(cid, cid)) for cid in ring)},
                       tuple(sorted((cid, full[cid]) for x in (way, shared) for cid in x if len(used_in[cid]) > 1)))
                if key not in nxt and len(nxt) < KEPT:
                    nxt[key] = full
        found = [(full, made) for (made, _s), full in nxt.items()]
    out, seen = [], []
    for full, made in found:
        if full and made not in seen:
            seen.append(made)
            out.append({cid: pool[n][0] for cid, n in sorted(full.items())})
    return out[:WAYS]


def _fill(way: dict, beside: dict, pool: list, sk, steps: list):
    """Every way to go on from `way` with the unknown curves of one region, each the place of its
    curve in the pool; the one next to the most curves already known goes first."""
    todo = [cid for cid in sorted(beside) if cid not in way]
    if not todo:
        yield way
        return
    known = lambda o: o[0] != "?" or o in way  # noqa: E731
    cid = max(todo, key=lambda c: len({o for o in beside[c] if known(o)}))      # (the first of the most)
    near = [c for c in (pool[way[o]][1] if o in way else _drawn(sk, o) for o in beside[cid] if known(o)) if c]
    for n, (_value, curve) in enumerate(pool):
        if steps[0] <= 0:
            return
        steps[0] -= 1
        # (a curve that is a whole region's outline closes by itself)
        if n in way.values() or not beside[cid] and curve[0] != "circle" or not all(meet(curve, o) for o in near):
            continue
        yield from _fill({**way, cid: n}, beside, pool, sk, steps)


def apply(sk, regions: list, way: dict):
    """The sketch with those edges drawn, and the regions by its curves."""
    sk = copy.deepcopy(sk)
    names = {}

    def point(x, y):
        for pid, p in sk.points.items():
            if math.dist(p, (x, y)) < 1e-9:
                return pid
        pid = max(sk.points, default=0) + 1
        sk.points[pid] = (x, y)
        return pid
    for cid, curve in way.items():
        (kind, v), = curve.items()
        if kind == "own":
            names[cid] = v
        elif kind == "circle":
            sk.circles.append((point(*v[:2]), v[2]))
            names[cid] = f"c{len(sk.circles)}"
        elif kind == "arc":
            ends = point(*v[:2]), point(*v[2:4]), point(*v[4:])
            sk.arcs.append(ends)
            sk.arc_starts = {**sk.arc_starts, len(sk.arcs) - 1: ends[0]}
            names[cid] = f"a{len(sk.arcs)}"
        else:
            sk.lines.append((point(*v[:2]), point(*v[2:])))
            names[cid] = f"l{len(sk.lines)}"
    if any(cid[0] == "?" and cid not in names for r in regions for cid, _side in r):
        return None
    return sk, [[(names[cid], None) if cid[0] == "?" else (cid, side) for cid, side in r] for r in regions]
