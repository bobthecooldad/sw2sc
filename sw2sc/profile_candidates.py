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
    if not occupied:
        on = _continued_chain(sk, key)
        if on:
            return on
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


def _continued_chain(sk, key):
    """Where a sketch draws one open chain and a single construction line runs on from an end of it
    to a point of no other drawn line: that line may be the chain's last side, its flag misleading."""
    if any(a not in sk.points or b not in sk.points for a, b in sk.lines):
        return []
    ends = [(key(sk.points[a]), key(sk.points[b])) for a, b in sk.lines]
    drawn = [i for i in range(len(ends)) if i not in sk.construction]
    degree = Counter(v for i in drawn for v in ends[i])
    open_ends = [v for v, n in degree.items() if n == 1]
    if len(open_ends) != 2 or max(degree.values()) > 2:
        return []
    reached = set(ends[drawn[0]])
    for _ in drawn:
        for i in drawn:
            if reached.intersection(ends[i]):
                reached.update(ends[i])
    if len(reached) != len(degree):
        return []
    found = []
    for end in open_ends:
        on = [i for i in sk.construction if i < len(ends) and end in ends[i]
              and ends[i][ends[i][0] == end] not in degree]
        if len(on) == 1:
            found += on
    return sorted(found)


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


def overlapping_circle_drops(sk):
    """Isolated disks whose boundary crosses a separate straight-line contour.

    A point-in-polygon test alone cannot establish containment for crossing
    contours. Return alternatives for ordering only, since the sketch does not
    identify which region was selected.
    """
    if (not getattr(sk, "circles", ()) or not getattr(sk, "lines", ())
            or len(sk.circles) > 4 or len(sk.lines) > 128):
        return []
    loops = _loops(sk)
    if not 2 <= len(loops) <= 4:
        return []
    out = []
    for i, (curves, _poly) in enumerate(loops):
        if len(curves) != 1 or not curves[0].startswith("c") or not curves[0][1:].isdigit():
            continue
        c = int(curves[0][1:]) - 1
        if not 0 <= c < len(sk.circles):
            continue
        center_id, radius = sk.circles[c]
        center = sk.points.get(center_id)
        others = [loop for j, (loop, _) in enumerate(loops) if j != i]
        if center is None or not math.isfinite(radius) or radius <= 0:
            continue
        if not all(loop and all(s.startswith("l") and s[1:].isdigit() for s in loop) for loop in others):
            continue
        def crosses(line):
            n = int(line[1:]) - 1
            if not 0 <= n < len(sk.lines):
                return False
            a, b = (sk.points.get(p) for p in sk.lines[n])
            if a is None or b is None:
                return False
            dx, dy = b[0] - a[0], b[1] - a[1]
            length2 = dx * dx + dy * dy
            if not length2:
                return False
            t = max(0.0, min(1.0, ((center[0] - a[0]) * dx + (center[1] - a[1]) * dy) / length2))
            nearest = math.hypot(a[0] + t * dx - center[0], a[1] + t * dy - center[1])
            farthest = max(math.dist(center, a), math.dist(center, b))
            return nearest < radius - 1e-9 and farthest > radius + 1e-9
        if any(crosses(line) for loop in others for line in loop):
            out.append((c, [s for loop in others for s in loop]))
    return out


def supported_circle_drop(sk, frame, edges):
    """Prefer a crossing disk only when reference edges support its axis and radius."""
    if not edges:
        return None
    (x, y, normal), origin = frame
    if abs(sum(v * v for v in normal) - 1.0) > 1e-6:
        return None
    supported = []
    for c, drop in overlapping_circle_drops(sk):
        pid, radius = sk.circles[c]
        u, v = sk.points[pid]
        center = [(origin[j] + u * x[j] + v * y[j]) * 1000 for j in range(3)]
        radius *= 1000
        for edge in edges:
            a, b, mid = edge[:3]
            if not all(math.isfinite(v) for p in (a, b, mid) for v in p):
                continue
            if math.dist(a, b) < 0.01:
                # A closed circular rim has the same start and end. The
                # midpoint must be antipodal about the sketch's axis, and
                # the recorded edge length must agree with its circumference.
                length = edge[3] if len(edge) > 3 else None
                if (not isinstance(length, (int, float)) or not math.isfinite(length)
                        or abs(length - 2 * math.pi * radius) > max(0.001, radius * 1e-6)):
                    continue
                va = [a[j] - center[j] for j in range(3)]
                vm = [mid[j] - center[j] for j in range(3)]
                ha = sum(va[j] * normal[j] for j in range(3))
                hm = sum(vm[j] * normal[j] for j in range(3))
                if (abs(ha - hm) >= 0.001
                        or math.dist([va[j] + vm[j] for j in range(3)],
                                     [2 * ha * normal[j] for j in range(3)]) >= 0.001):
                    continue
            elif math.dist(mid, [(a[j] + b[j]) / 2 for j in range(3)]) < 0.001:
                continue
            vectors = [[p[j] - center[j] for j in range(3)] for p in (a, b, mid)]
            axial = [sum(w[j] * normal[j] for j in range(3)) for w in vectors]
            radial = [math.sqrt(max(0.0, sum(q * q for q in w) - h * h)) for w, h in zip(vectors, axial)]
            if max(axial) - min(axial) < 0.001 and max(abs(r - radius) for r in radial) < 0.001:
                supported.append(drop)
                break
    return supported[0] if len(supported) == 1 else None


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
