"""Bounded profile alternatives for the reference-solid rebuild check."""
from collections import Counter
import math

from .sketchread import _arc_ends, _inside, _loops, profile_loops


def recoverable_profile_lines(sk):
    """Find isolated straight cycles with conflicting construction flags."""
    if (sk.arcs or sk.circles or sk.ellipses or sk.conics or getattr(sk, "splines", ())
            or len(sk.lines) > 128):
        return []
    key = lambda p: tuple(round(v, 9) for v in p)
    occupied = set()
    for ids, _ in _loops(sk):
        for curve in ids:
            if curve.startswith("l") and curve[1:].isdigit():
                a, b = sk.lines[int(curve[1:]) - 1]
                occupied.update((key(sk.points[a]), key(sk.points[b])))
    edges, seen = [], set()
    for i, (a, b) in enumerate(sk.lines):
        if a not in sk.points or b not in sk.points:
            return []
        pa, pb = sk.points[a], sk.points[b]
        if not all(math.isfinite(v) for v in (*pa, *pb)):
            return []
        a, b = key(pa), key(pb)
        if a == b or a in occupied or b in occupied:
            continue
        pair = tuple(sorted((a, b)))
        if pair in seen:
            return []
        seen.add(pair)
        edges.append((i, a, b))
    while True:
        degree = Counter(v for _, a, b in edges for v in (a, b))
        kept = [e for e in edges if degree[e[1]] >= 2 and degree[e[2]] >= 2]
        if len(kept) == len(edges):
            break
        edges = kept
    remaining = {i for i, _, _ in edges}
    promoted = []
    while remaining:
        _, a, b = next(e for e in edges if e[0] == min(remaining))
        vertices, component = {a, b}, []
        while True:
            before = len(component)
            for i, a, b in edges:
                if i in remaining and (a in vertices or b in vertices):
                    remaining.remove(i)
                    vertices.update((a, b))
                    component.append((i, a, b))
            if len(component) == before:
                break
        degree = Counter(v for _, a, b in component for v in (a, b))
        drawn = sum(i not in sk.construction for i, _, _ in component)
        if (len(component) >= 3 and all(n == 2 for n in degree.values())
                and drawn >= 2 and drawn * 2 >= len(component)):
            promoted.extend(i for i, _, _ in component if i in sk.construction)
    return sorted(promoted)


def nested_loop_drops(sk):
    """Offer individual boundaries of a sketch with nested closed contours."""
    loops = _loops(sk)
    if not 2 <= len(loops) <= 4:
        return []
    if not any(i != j and p and _inside(p[0], q)
               for i, (_, p) in enumerate(loops) for j, (_, q) in enumerate(loops)):
        return []
    ids = [c for curves, _ in loops for c in curves]
    if len(set(ids)) != len(ids):
        return []
    return [[c for j, (curves, _) in enumerate(loops) if j != i for c in curves]
            for i in range(len(loops))]


def revolve_closures(sk):
    """Find a unique open profile that closes along a construction axis."""
    if len(sk.lines) + len(sk.arcs) > 128 or profile_loops(sk):
        return []
    key = lambda p: tuple(round(v, 9) for v in p)  # noqa: E731
    out = []
    for line in sorted(sk.construction):
        if line >= len(sk.lines):
            continue
        a, b = (sk.points.get(p) for p in sk.lines[line])
        if a is None or b is None or key(a) == key(b):
            continue
        for axis, coord in (("x", 1), ("y", 0)):
            if abs(a[coord]) > 1e-9 or abs(b[coord]) > 1e-9:
                continue
            edges = []

            def add_edge(name, p, q, samples):
                side = (1 if all(v[coord] >= -1e-9 for v in samples) and any(v[coord] > 1e-9 for v in samples)
                        else -1 if all(v[coord] <= 1e-9 for v in samples) and any(v[coord] < -1e-9 for v in samples) else 0)
                if side and key(p) != key(q):
                    edges.append((name, key(p), key(q), side))

            for i, (p, q) in enumerate(sk.lines):
                if i not in sk.construction and p in sk.points and q in sk.points:
                    add_edge(f"l{i + 1}", sk.points[p], sk.points[q], [sk.points[p], sk.points[q]])
            for i, (p, q, c) in enumerate(sk.arcs):
                if i in sk.arc_construction or i in sk.construction_arcs or any(v not in sk.points for v in (p, q, c)):
                    continue
                p0, q0 = _arc_ends(sk, p, q, c, i)
                cx, cy = sk.points[c]
                r = math.dist(sk.points[p], sk.points[c])
                t0 = math.atan2(sk.points[p0][1] - cy, sk.points[p0][0] - cx)
                t1 = math.atan2(sk.points[q0][1] - cy, sk.points[q0][0] - cx)
                if t1 <= t0:
                    t1 += 2 * math.pi
                k = max(2, math.ceil((t1 - t0) / (math.pi / 8)))
                samples = [(cx + r * math.cos(t0 + (t1 - t0) * j / k),
                            cy + r * math.sin(t0 + (t1 - t0) * j / k)) for j in range(k + 1)]
                add_edge(f"a{i + 1}", sk.points[p], sk.points[q], samples)
            found, budget = [], [512]

            def paths(at, end, side, visited, path):
                if len(found) >= 2 or not budget[0] or len(path) > 64:
                    return
                budget[0] -= 1
                if at == end:
                    if len(path) >= 2:
                        found.append(path)
                    return
                for name, p, q, s in edges:
                    if s != side or at not in (p, q):
                        continue
                    nxt = q if at == p else p
                    if nxt not in visited:
                        paths(nxt, end, side, visited | {nxt}, path + [name])

            for side in (-1, 1):
                paths(key(a), key(b), side, {key(a)}, [])
            if budget[0] and len(found) == 1:
                out.append((line, axis, found[0] + [f"l{line + 1}"]))
    return out
