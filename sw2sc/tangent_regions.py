"""Alternative regions bounded by two tangent line chains and concentric circles.

The saved sketch retains full circles even when the feature takes only short
arcs. These alternatives are tried by the rebuild search and require its normal
solid comparison. All arc ends and centres are existing sketch points.
"""
from collections import defaultdict
import math


def tangent_regions(sk):
    """Return the outer circle index and two short CCW arcs, or None."""
    if (sk.arcs or sk.ellipses or sk.conics or sk.splines or sk.spatial_lines
            or len(sk.circles) != 2 or sk.construction_circles or len(sk.lines) > 32):
        return None
    (ca, ra), (cb, rb) = sk.circles
    if ca not in sk.points or cb not in sk.points or not all(math.isfinite(v) for v in (ra, rb)):
        return None
    if math.dist(sk.points[ca], sk.points[cb]) > 1e-9 or min(ra, rb) <= 0 or abs(ra - rb) <= 1e-9:
        return None
    outer = 0 if ra > rb else 1
    center, radius = sk.circles[outer]
    lines = [(i, a, b) for i, (a, b) in enumerate(sk.lines) if i not in sk.construction]
    if not 4 <= len(lines) <= 24:
        return None
    adj = defaultdict(list)
    for i, a, b in lines:
        if a == b or a not in sk.points or b not in sk.points:
            return None
        if any(n == b for n, _ in adj[a]):
            return None
        adj[a].append((b, i)); adj[b].append((a, i))
    if any(len(ns) not in (1, 2) for ns in adj.values()):
        return None
    components, seen = [], set()
    for p in adj:
        if p in seen:
            continue
        component, todo = set(), [p]
        while todo:
            q = todo.pop()
            if q not in component:
                component.add(q); todo.extend(n for n, _ in adj[q])
        seen.update(component)
        ends = sorted(q for q in component if len(adj[q]) == 1)
        if len(ends) != 2:
            return None
        components.append(ends)
    if len(components) != 2:
        return None
    origin = sk.points[center]
    angle = {}
    for p in (p for component in components for p in component):
        q = sk.points[p]; n = adj[p][0][0]; other = sk.points[n]
        radial = (q[0] - origin[0], q[1] - origin[1])
        edge = (other[0] - q[0], other[1] - q[1])
        length = math.hypot(*edge)
        if (not all(math.isfinite(x) for x in (*radial, *edge)) or length <= 1e-9
                or abs(math.hypot(*radial) - radius) > 1e-9
                or abs(sum(a*b for a, b in zip(radial, edge))) > 1e-6 * radius * length):
            return None
        angle[p] = math.atan2(radial[1], radial[0])
    def short(a, b):
        turn = (angle[b] - angle[a]) % math.tau
        return (turn, a, b) if turn <= math.pi else (math.tau - turn, b, a)
    a, b = components
    pairings = [[short(a[0], b[0]), short(a[1], b[1])],
                [short(a[0], b[1]), short(a[1], b[0])]]
    pairings.sort(key=lambda pair: sum(t for t, _, _ in pair))
    if abs(sum(t for t, _, _ in pairings[0]) - sum(t for t, _, _ in pairings[1])) < 1e-8:
        return None
    if any(t < 1e-8 or t >= math.pi - 1e-8 for t, _, _ in pairings[0]):
        return None
    return outer, center, sorted((a, b) for _, a, b in pairings[0]), [i for i, _, _ in lines]


def apply_tangent_region(feature, sk, mode):
    plan = tangent_regions(sk)
    if plan is None or mode not in ("outer", "annulus"):
        return None
    outer, center, arcs, lines = plan
    sketch = feature["sketch"]
    if mode == "annulus":
        for curve in sketch["curves"]:
            if curve["type"] == "line":
                curve["construction"] = True
        return {"type": "drawn_material"}
    points = {p["id"]: i for i, p in enumerate(sketch["points"])}
    def index(p):
        return points.get(f"p{p}", points.get("origin") if p == 0 else None)
    if index(center) is None or any(index(p) is None for ab in arcs for p in ab):
        return None
    for curve in sketch["curves"]:
        if curve["id"] == f"c{outer + 1}":
            curve["construction"] = True
    for n, (a, b) in enumerate(arcs, 1):
        sketch["curves"].append({"id": f"a{n}", "type": "arc", "a": index(a), "b": index(b),
                                 "c": index(center), "construction": False})
    sketch["counters"]["a"] = len(arcs)
    return {"type": "curves", "loops": [[*(f"l{i+1}" for i in lines), *(f"a{i+1}" for i in range(len(arcs)))]]}
