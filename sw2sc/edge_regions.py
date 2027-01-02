"""Picked sketch regions that end at edges of the body the sketch lies on.

SolidWorks closes a region of a sketch with the model edges in the sketch's plane too. The region's
record names such an edge by a number no curve record of the sketch has. A curve deleted and drawn
again after the region was picked leaves such a number too: the new one has another. The rebuild
looks for it among the curves of the sketch no region names, and among the edges the body has at
that point in the sketch's plane: one that meets each curve the record puts next to it. An edge is
then drawn in the sketch, and the region picked."""
from __future__ import annotations

import copy
import itertools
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


def _on(p, c) -> bool:
    """Whether a place is on a curve, between its ends."""
    kind, v = c
    if kind == "line":
        return _off_segment(p, v[:2], v[2:]) < NEAR
    m, r = _round(c)
    if abs(math.dist(p, m) - r) >= NEAR:
        return False
    if kind == "circle" or min(math.dist(p, v[:2]), math.dist(p, v[2:4])) < NEAR:
        return True
    turn = lambda q: (math.atan2(q[1] - m[1], q[0] - m[0]) - math.atan2(v[1] - m[1], v[0] - m[0])) % math.tau  # noqa: E731
    return turn(p) < turn(v[2:4])


def meet(a, b) -> bool:
    """Whether two curves meet, each between its ends. A curve is its kind and numbers in metres: a
    line's ends, an arc's ends (anticlockwise) and centre, a circle's centre and radius."""
    ra, rb = _round(a), _round(b)
    if not ra and not rb:
        p, q, u, v = a[1][:2], a[1][2:], b[1][:2], b[1][2:]
        side = lambda a, b, c: (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])  # noqa: E731
        return (side(p, q, u) * side(p, q, v) < 0 and side(u, v, p) * side(u, v, q) < 0
                or min(_off_segment(p, u, v), _off_segment(q, u, v), _off_segment(u, p, q), _off_segment(v, p, q)) < NEAR)
    at = [c[1][k:k + 2] for c in (a, b) if c[0] != "circle" for k in (0, 2)]
    if ra and rb:
        (m, r), (n, s) = ra, rb
        d = math.dist(m, n)
        if d > NEAR:
            ux, uy = (n[0] - m[0]) / d, (n[1] - m[1]) / d
            along = (d * d + r * r - s * s) / (2 * d)
            h = math.sqrt(max(0.0, r * r - along * along))
            at += [(m[0] + along * ux - k * uy, m[1] + along * uy + k * ux) for k in (h, -h)]
    else:
        (m, r), line = (ra, b) if ra else (rb, a)
        p, q = line[1][:2], line[1][2:]
        d = math.dist(p, q)
        if d > NEAR:
            ux, uy = (q[0] - p[0]) / d, (q[1] - p[1]) / d
            t, off = (m[0] - p[0]) * ux + (m[1] - p[1]) * uy, (m[0] - p[0]) * uy - (m[1] - p[1]) * ux
            h = math.sqrt(max(0.0, r * r - off * off))
            at += [(p[0] + k * ux, p[1] + k * uy) for k in (t + h, t - h)]
    return any(_on(p, a) and _on(p, b) for p in at)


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
    body's edges. Each meets the curves next to it in every region. An edge that is an arc may be
    what later features left of a circle, which is taken where the arc does not reach them all. A
    region with no such curve closes without them where its other curves meet (`_closed`)."""
    pool = [({"own": cid}, curve) for cid, curve in _own_curves(sk, regions)]
    drawn = [c for c in (_drawn(sk, cid) for r in regions for cid, _side in r if cid[0] != "?") if c]
    # (an edge under a curve of the sketch is that curve)
    pool += [({c[0]: list(c[1])}, c) for c in in_plane(edges, frame)
             if not any(_same(o, c) for o in [q for _v, q in pool] + drawn)]
    for whole in [("circle", (*m, r)) for m, r in (_round(c) for _v, c in pool if c[0] == "arc" and "arc" in _v)]:
        if not any(_same(o, whole) for o in [q for _v, q in pool] + drawn):
            pool.append(({"circle": list(whole[1])}, whole))
    size = len(pool)
    used_in: dict = {}
    beside: dict = {}       # (the curves next to it in any region)
    alone = set()           # (a whole region's outline)
    for k, region in enumerate(regions):
        for cid, _side in region:
            if cid[0] == "?":
                used_in.setdefault(cid, set()).add(k)
                around = beside.setdefault(cid, [])
                around += [o for n, (x, _s) in enumerate(region) if x == cid
                           for o in (region[(n + 1) % len(region)][0], region[n - 1][0]) if o != cid and o not in around]
                if all(x == cid for x, _s in region):
                    alone.add(cid)
    steps = [STEPS]
    found = [({}, frozenset())]     # (what each `?n` is so far, in the pool; the regions so far)
    for k, region in enumerate(regions):
        ring = [cid for cid, _side in region]
        unknown = sorted({cid for cid in ring if cid[0] == "?"})
        if not unknown:
            continue
        shared = {cid for cid in unknown if len(used_in[cid]) > 1}
        nxt: dict = {}
        for way, made in found:
            for full in _fill(way, unknown, beside, alone, pool, size, sk, steps):
                key = (made | {frozenset(str(full.get(cid, cid)) for cid in ring)},
                       tuple(sorted((cid, full[cid]) for x in (way, shared) for cid in x if len(used_in[cid]) > 1)))
                if key not in nxt and len(nxt) < KEPT:
                    nxt[key] = full
        gaps = _closed(sk, ring) if not nxt and not shared else None
        if gaps:
            names = sorted(set(gaps.values()))
            at = {cid: len(pool) + n for n, cid in enumerate(names)}
            pool += [({"own": cid}, _drawn(sk, cid)) for cid in names]
            nxt = {(made | {frozenset(ring)}, n): {**way, **{cid: at[o] for cid, o in gaps.items()}} for n, (way, made) in enumerate(found)}
        found = [(full, made) for (made, _s), full in nxt.items()]
    # (tried first: a number that stands for the line on both sides of it)
    split = _split_line(sk, regions)
    out, seen = [], []
    for full, made in found:
        if full and made not in seen:
            seen.append(made)
            out.append({cid: pool[n][0] for cid, n in sorted(full.items())})
    out = out[:WAYS]
    return [split] + [w for w in out if w != split] if split else out


def _split_line(sk, regions: list):
    """A line cut in two can leave one part under a number no curve record has: where every `?n` has
    the same line before and after it, each is that line."""
    out: dict = {}
    for region in regions:
        for n, (cid, _side) in enumerate(region):
            if cid[0] != "?":
                continue
            before, after = region[n - 1][0], region[(n + 1) % len(region)][0]
            curve = before == after and _drawn(sk, before)
            if not curve or curve[0] != "line" or out.setdefault(cid, {"own": before}) != {"own": before}:
                return None
    return out or None


def _closed(sk, ring: list):
    """The curve of the sketch to take for each `?n` of a region whose other curves meet across it:
    the one before it. An old curve drawn over with the same curve bounds nothing."""
    out = {}
    for n, cid in enumerate(ring):
        if cid[0] != "?":
            continue
        if ring.count(cid) > 1:
            return None
        a, b = (next((ring[(n + s * k) % len(ring)] for k in range(1, len(ring)) if ring[(n + s * k) % len(ring)][0] != "?"), None)
                for s in (-1, 1))
        ends = a and (_drawn(sk, a), _drawn(sk, b))
        if a is None or a == b or None in ends or not meet(*ends):
            return None
        out[cid] = a
    return out


def _fill(way: dict, unknown: list, beside: dict, alone: set, pool: list, size: int, sk, steps: list):
    """Every way to go on from `way` with the unknown curves of one region, each the place of its
    curve in the pool; the one next to the most curves already known goes first."""
    todo = [cid for cid in unknown if cid not in way]
    if not todo:
        yield way
        return
    known = lambda o: o[0] != "?" or o in way  # noqa: E731
    cid = max(todo, key=lambda c: len({o for o in beside[c] if known(o)}))      # (the first of the most)
    near = [c for c in (pool[way[o]][1] if o in way else _drawn(sk, o) for o in beside[cid] if known(o)) if c]
    for n, (_value, curve) in enumerate(pool[:size]):
        if steps[0] <= 0:
            return
        steps[0] -= 1
        # (a curve that is a whole region's outline closes by itself)
        if n in way.values() or cid in alone and curve[0] != "circle" or not all(meet(curve, o) for o in near):
            continue
        # (an edge's whole circle only where no edge on it does)
        if curve[0] == "circle" and cid not in alone and any(
                c[0] == "arc" and "arc" in v and _same(("circle", (*_round(c)[0], _round(c)[1])), curve)
                and all(meet(c, o) for o in near) for v, c in pool):
            continue
        yield from _fill({**way, cid: n}, unknown, beside, alone, pool, size, sk, steps)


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
    out = []
    for region in regions:
        run: list = []
        for cid, side in region:
            # (one drawn over, after the curve it is taken as, is no other part of the outline)
            if cid[0] != "?":
                run.append((cid, side))
            elif not run or run[-1][0] != names[cid]:
                run.append((names[cid], None))
        if len(run) > 1 and region[0][0][0] == "?" and run[0][0] == run[-1][0]:
            del run[0]
        out.append(run)
    return sk, _told_apart(sk, regions, out, names) or out


def _told_apart(sk, regions: list, taken: list, names: dict):
    """The regions with the side of each circle taken for a `?n`, where two of them have the same
    curves and only the sides tell which is which. The record's side of a `?n` is left or right of a
    curve whose direction is not known, the same in every region. Nothing lies outside both of two
    circles and is bounded by them alone, which rules a direction out. None where that leaves not
    just one."""
    sets = [frozenset(c for c, _side in r) for r in taken]
    if len(set(sets)) == len(sets):
        return None
    circles = {c: cid for cid, c in names.items() if c[0] == "c" and _drawn(sk, c)}
    # (one circle for two numbers has no one direction)
    if not 0 < len(circles) <= 4 or len(circles) != len(names):
        return None
    left = []       # (by region: whether it lies left of each)
    for region, run in zip(regions, taken):
        need = {c for c, side in run if side is None}
        if not need <= set(circles):
            return None
        of = {c: {side for cid, side in region if cid == circles[c]} for c in need}
        if any(len(x) != 1 or None in x for x in of.values()):
            return None
        left.append({c: x == {"left"} for c, x in of.items()})
    kept = []
    for turned in itertools.product((False, True), repeat=len(circles)):
        turn = dict(zip(sorted(circles), turned))
        out = [[(c, side or ("outside" if at[c] == turn[c] else "inside")) for c, side in run]
               for run, at in zip(taken, left)]
        if not any(len(s) <= 2 and all(side == "outside" for _c, side in r) for r, s in zip(out, sets)):
            kept.append(out)
    return kept[0] if len(kept) == 1 else None
