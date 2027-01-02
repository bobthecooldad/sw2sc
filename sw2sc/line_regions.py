"""Bounded alternatives for straight sketch regions meeting at recorded endpoints.

The sketch remains the source of points and dimensions. Split curves are only
used in a rebuild candidate, which must pass the usual full solid comparison.
"""
from collections import defaultdict
import math


def line_regions(sk):
    """Return (split source lines, candidate outlines), or None if unsupported.

    A split line is represented by its source index and ordered source point
    ids. No new intersection points are inferred. Curves in outlines refer to
    the ids that apply_line_regions will append to the sketch.
    """
    if (sk.arcs or sk.circles or sk.ellipses or sk.conics or sk.splines or sk.spatial_lines
            or len(sk.lines) > 48):
        return None
    lines = [(i, a, b) for i, (a, b) in enumerate(sk.lines) if i not in sk.construction]
    if not 4 <= len(lines) <= 32:
        return None
    ids = sorted({p for _, a, b in lines for p in (a, b)})
    if any(p not in sk.points or not all(math.isfinite(x) for x in sk.points[p]) for p in ids):
        return None
    # Coincident records can have different constraints. Do not choose between them.
    coords = {p: sk.points[p] for p in ids}
    if len({tuple(round(x, 9) for x in coords[p]) for p in ids}) != len(ids):
        return None
    tol = 1e-9
    splits = []
    pieces = []
    for i, a, b in lines:
        u, v = coords[a], coords[b]
        dx, dy = v[0] - u[0], v[1] - u[1]
        length = math.hypot(dx, dy)
        if length <= tol:
            return None
        on = []
        for p in ids:
            x, y = coords[p][0] - u[0], coords[p][1] - u[1]
            t = (x * dx + y * dy) / (length * length)
            if -tol / length <= t <= 1 + tol / length and abs(x * dy - y * dx) <= tol * length:
                if p not in (a, b) and (t <= tol / length or t >= 1 - tol / length):
                    return None
                on.append((t, p))
        on.sort()
        points = [p for _, p in on]
        if len(points) < 2 or points[0] != a or points[-1] != b:
            return None
        if len(points) > 2:
            splits.append((i, points))
        pieces.extend((i, p, q) for p, q in zip(points, points[1:]))
    if not splits or len(pieces) > 64:
        return None

    def cross(a, b):
        return a[0] * b[1] - a[1] * b[0]

    def sub(a, b):
        return a[0] - b[0], a[1] - b[1]

    # Reject overlaps and crossings without a recorded endpoint.
    for n, (_, a, b) in enumerate(lines):
        u, d = coords[a], sub(coords[b], coords[a])
        ld = math.hypot(*d)
        for _, c, e in lines[n + 1:]:
            v, f = coords[c], sub(coords[e], coords[c])
            lf = math.hypot(*f)
            den = cross(d, f)
            if abs(den) <= tol * min(ld, lf):
                if abs(cross(sub(v, u), d)) <= tol * ld:
                    dd = ld * ld
                    t0 = sum(x * y for x, y in zip(sub(v, u), d)) / dd
                    t1 = sum(x * y for x, y in zip(sub(coords[e], u), d)) / dd
                    if min(1, max(t0, t1)) - max(0, min(t0, t1)) > tol / ld:
                        return None
                continue
            t, s = cross(sub(v, u), f) / den, cross(sub(v, u), d) / den
            if tol / ld < t < 1 - tol / ld and tol / lf < s < 1 - tol / lf:
                return None

    split_indices = {i for i, _ in splits}
    ids_by_edge = {}
    next_line = len(sk.lines) + 1
    for i, a, b in pieces:
        cid = f"l{next_line}" if i in split_indices else f"l{i + 1}"
        if i in split_indices:
            next_line += 1
        if (a, b) in ids_by_edge or (b, a) in ids_by_edge:
            return None
        ids_by_edge[a, b] = ids_by_edge[b, a] = (cid, i)
    adj = defaultdict(list)
    for a, b in ids_by_edge:
        adj[a].append(b)
    # Open branches and separate lines cannot bound a region. Remove them
    # before walking the remaining closed component.
    pending = [a for a, v in adj.items() if len(v) < 2]
    while pending:
        a = pending.pop()
        for b in adj.pop(a, ()):
            ids_by_edge.pop((a, b), None)
            ids_by_edge.pop((b, a), None)
            if b in adj:
                adj[b].remove(a)
                if len(adj[b]) < 2:
                    pending.append(b)
    if not adj:
        return None
    seen = set()
    todo = [min(adj)]
    while todo:
        a = todo.pop()
        if a not in seen:
            seen.add(a)
            todo.extend(adj[a])
    if len(seen) != len(adj):
        return None
    for a in adj:
        adj[a].sort(key=lambda b: math.atan2(coords[b][1] - coords[a][1], coords[b][0] - coords[a][0]))
    used, faces = set(), []
    for start in sorted(ids_by_edge):
        if start in used:
            continue
        a, b = start
        ring = []
        while (a, b) not in used:
            used.add((a, b))
            ring.append((a, b))
            nbr = adj[b]
            a, b = b, nbr[(nbr.index(a) - 1) % len(nbr)]
        if (a, b) != start:
            return None
        area = sum(cross(coords[u], coords[v]) for u, v in ring)
        if area > tol * tol:
            if len({u for u, _ in ring}) != len(ring):
                return None
            faces.append(ring)
    if not 2 <= len(faces) <= 6:
        return None

    candidates = {}
    for mask in range(1, 1 << len(faces)):
        boundary = set()
        for i, face in enumerate(faces):
            if mask & (1 << i):
                for a, b in face:
                    if (b, a) in boundary:
                        boundary.remove((b, a))
                    else:
                        boundary.add((a, b))
        successors = dict(boundary)
        if not successors or len(successors) != len(boundary):
            continue
        start = min(successors)
        a, ring = start, []
        while a in successors and a not in ring:
            ring.append(a)
            a = successors[a]
        if a != start or len(ring) != len(boundary):
            continue
        edges = [(ring[i], ring[(i + 1) % len(ring)]) for i in range(len(ring))]
        curves = tuple(ids_by_edge[e][0] for e in edges)
        source_count = len({ids_by_edge[e][1] for e in edges})
        candidates[curves] = source_count
    ordered = sorted(candidates, key=lambda c: (-candidates[c], -len(c), c))[:4]
    return (splits, [list(c) for c in ordered]) if ordered else None


def apply_line_regions(sketch, source, splits, constraints_enabled=True):
    """Append source-linked pieces without replacing original dimension targets."""
    data = sketch["sketch"]
    curves, constraints = data["curves"], data["constraints"]
    next_line = data["counters"]["l"] + 1
    # Original lines are written first, in source order. An interior split point
    # is always an endpoint of another source line.
    point_index = {}
    for j, (p, q) in enumerate(source.lines):
        point_index[p], point_index[q] = curves[j]["a"], curves[j]["b"]
    for i, points in splits:
        curves[i]["construction"] = True
        if constraints_enabled:
            for p in points[1:-1]:
                pi = point_index[p]
                if not any(c.get("type") == "point_on_curve" and c.get("p") == pi and c.get("c") == i
                           for c in constraints):
                    constraints.append({"type": "point_on_curve", "p": pi, "c": i, "id": f"k{len(constraints) + 1}"})
        for p, q in zip(points, points[1:]):
            curves.append({"a": point_index[p], "b": point_index[q], "construction": False,
                           "id": f"l{next_line}", "type": "line"})
            next_line += 1
    data["counters"]["l"] = next_line - 1
    data["counters"]["k"] = len(constraints)
