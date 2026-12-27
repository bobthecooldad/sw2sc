"""Read sketch splines with the curve their record stores, or as chord-length cubic interpolants."""
import math
import struct


def cubic(q):
    n = len(q)
    if not 4 <= n <= 256 or any(not math.isfinite(v) for p in q for v in p):
        return None
    t = [0.0]
    for a, b in zip(q, q[1:]):
        d = math.hypot(b[0] - a[0], b[1] - a[1])
        if not math.isfinite(d) or d <= 1e-14:
            return None
        t.append(t[-1] + d)
    if not math.isfinite(t[-1]):
        return None
    total = t[-1]
    t = [v / total for v in t]
    if any(b - a <= 1e-14 for a, b in zip(t, t[1:])):
        return None
    knots = [0.0] * 4 + t[2:n-2] + [1.0] * 4
    mat = [[0.0] * n for _ in range(n)]
    for i, u in enumerate(t):
        span = n-1 if i == n-1 else next((k for k in range(3, n) if knots[k] <= u < knots[k+1]), None)
        if span is None:
            return None
        basis, left, right = [0.0] * 4, [0.0] * 4, [0.0] * 4
        basis[0] = 1.0
        for j in range(1, 4):
            left[j], right[j] = u-knots[span+1-j], knots[span+j]-u
            saved = 0.0
            for r in range(j):
                den = right[r+1]+left[j-r]
                if den == 0.0:
                    return None
                tmp = basis[r]/den
                basis[r], saved = saved+right[r+1]*tmp, left[j-r]*tmp
            basis[j] = saved
        mat[i][span-3:span+1] = basis
    rhs = [list(p) for p in q]
    for i in range(n):
        pivot = mat[i][i]
        if not math.isfinite(pivot) or abs(pivot) < 1e-14:
            return None
        for k in range(i+1, min(n, i+4)):
            f = mat[k][i]/pivot
            if f == 0.0:
                continue
            for j in range(i+1, min(n, i+4)):
                mat[k][j] -= f*mat[i][j]
            mat[k][i] = 0.0
            for d in range(2):
                rhs[k][d] -= f*rhs[i][d]
    for i in reversed(range(n)):
        for j in range(i+1, min(n, i+4)):
            for d in range(2):
                rhs[i][d] -= mat[i][j]*rhs[j][d]
        rhs[i] = [v/mat[i][i] for v in rhs[i]]
    if any(not math.isfinite(v) for p in rhs for v in p):
        return None
    rhs[0], rhs[-1] = list(q[0]), list(q[-1])
    return [tuple(p) for p in rhs], knots


_NAMED = b"\xff\xff\x01\x00\x11\x00modifSplineList_c"
NEAR = 1e-9     # how far (m) a stored curve's ends can be from the points it is drawn through


def is_record(tail) -> bool:
    """Whether a curve record's six u16 (`sketchread._entities`) are a spline's: where an arc has its
    centre, a spline has its order and the class of its list, declared or by number."""
    return tail[1:4] == (0xFFFF, 1, 17) or 0x8000 <= tail[1] < 0xFFFE and tail[3] >= 0x8000 and tail[5] == 0xFFFF


def _lists(b, s, e, tags) -> list:
    """(order, the places of its points, the offset after it) of each spline list between s and e."""
    def places(p, n):
        if not 2 <= n <= 256 or p + 12 * n > len(b):
            return None
        refs = [struct.unpack_from("<HHII", b, p + 12 * i) for i in range(n)]
        return [r[1] for r in refs] if all(r[0] == refs[0][0] >= 0x8000 and r[2:] == (0xFFFFFFFF, 0) for r in refs) else None
    out, known = [], {t for t, name in tags.items() if name == "modifSplineList_c"}
    k = b.find(_NAMED, s, e)
    named = k >= 0
    while k >= 0:
        p = k + len(_NAMED)
        if k >= 2 and p + 2 <= len(b):
            n = struct.unpack_from("<H", b, p)[0]
            refs = places(p + 2, n)
            if refs:
                out.append((struct.unpack_from("<H", b, k - 2)[0], refs, p + 2 + 12 * n, None))
        k = b.find(_NAMED, k + 1, e)
    for k in range(s + 2, min(e, len(b) - 6)):
        if b[k + 1] < 0x80 or b[k - 1] or not 2 <= b[k - 2] <= 6 or b[k + 5] < 0x80:
            continue
        tag, n = struct.unpack_from("<HH", b, k)
        refs = places(k + 4, n) if tag < 0xFFFE else None
        if refs:
            out.append((b[k - 2], refs, k + 4 + 12 * n, tag))
    # (a class number the file does not give is taken only for a list whose own curve reads)
    return [(order, refs, end, tag is None or tag in known or named) for order, refs, end, tag in out]


def stored(b, p, order, first, last):
    """(degree, knots from 0 to 1, poles) of the curve stored after a spline's list that ends at p, where
    it runs from `first` to `last`: 86 bytes on, a u32 count of knots, the knots, a u32 count of poles
    and x, y, z of each in the sketch, in metres. A closed curve's knots run past both ends."""
    p += 86
    if not 2 <= order <= 6 or p + 4 > len(b):
        return None
    count = struct.unpack_from("<I", b, p)[0]
    n = count - order
    if not order <= n <= 1024 or p + 8 + 8 * count + 24 * n > len(b):
        return None
    knots = struct.unpack_from(f"<{count}d", b, p + 4)
    p += 4 + 8 * count
    if struct.unpack_from("<I", b, p)[0] != n:
        return None
    poles = [struct.unpack_from("<3d", b, p + 4 + 24 * i) for i in range(n)]
    if any(not math.isfinite(v) for v in (*knots, *(v for q in poles for v in q))) or any(abs(q[2]) > NEAR for q in poles) \
            or any(v > w for v, w in zip(knots, knots[1:])) or knots[n] - knots[order - 1] < 1e-9:
        return None
    degree, knots, poles = clamped(order - 1, knots, [q[:2] for q in poles])
    if math.dist(poles[0], first) > NEAR or math.dist(poles[-1], last) > NEAR:
        return None
    return degree, knots, [tuple(first), *poles[1:-1], tuple(last)]


def clamped(degree, knots, poles):
    """The same curve with its knots from 0 to 1 and `degree` + 1 of them at each end."""
    n, (lo, hi) = len(poles), (knots[degree], knots[len(poles)])
    at = [lo] * (degree + 1) + [k for k in knots if lo < k < hi] + [hi] * (degree + 1)
    out = []
    for i in range(len(at) - degree - 1):
        # a pole is the curve's polar form at the knots inside its support, on any piece there
        j = next(j for j in range(i, i + degree + 1) if at[j] < at[j + 1])
        m = next(m for m in range(degree, n) if knots[m] <= at[j] < knots[m + 1])
        d = [list(q) for q in poles[m - degree:m + 1]]
        for r in range(1, degree + 1):
            for k in range(degree, r - 1, -1):
                u, v = knots[k + m - degree], knots[k + 1 + m - r]
                a = (at[i + r] - u) / (v - u)
                d[k] = [(1 - a) * x + a * y for x, y in zip(d[k - 1], d[k])]
        out.append(tuple(d[degree]))
    return degree, [(k - lo) / (hi - lo) for k in at], out


def curve(sk, n: int):
    """(degree, knots, poles) of the sketch's spline n, or None."""
    fit = sk.splines[n]
    if n < len(sk.spline_curves) and sk.spline_curves[n]:
        return sk.spline_curves[n]
    got = cubic([sk.points[pid] for pid in fit])
    return got and (3, got[1], got[0])


def outline(sk, n: int, steps: int = 32) -> list:
    """Places along spline n from its first end to its last, or [] where it is not known."""
    if any(pid not in sk.points for pid in sk.splines[n]):
        return []
    if n >= len(sk.spline_curves) or not sk.spline_curves[n]:
        return [sk.points[pid] for pid in sk.splines[n]] if len(sk.splines[n]) >= 4 else []
    degree, knots, poles = sk.spline_curves[n]
    out = []
    for i in range(steps + 1):
        u = i / steps
        m = next((m for m in range(degree, len(poles)) if knots[m] <= u < knots[m + 1]), None)
        if m is None:
            out.append(poles[-1])
            continue
        d = [list(q) for q in poles[m - degree:m + 1]]
        for r in range(1, degree + 1):
            for k in range(degree, r - 1, -1):
                a, z = knots[k + m - degree], knots[k + 1 + m - r]
                w = (u - a) / (z - a)
                d[k] = [(1 - w) * x + w * y for x, y in zip(d[k - 1], d[k])]
        out.append(tuple(d[degree]))
    return out


def read(b, tags, sk, s, e):
    from .sketchread import _entities
    e = min(e, len(b))
    result, curves, construction = [], [], set()
    lists = _lists(b, s, e, tags) if b.find(b"\xff\xff\xff\xff\0\0\0\0", s, e) >= 0 else []
    if not lists:
        return
    ents = _entities(b, s, e, edges=True)
    points = [x for x in ents if x[0] == "P"]
    used = set()
    for ent in ents:
        if ent[0] != "S":
            continue
        _, cid, a, c, flag, tail = ent
        if cid == 0xFFFFFFFF or flag > 1 or not is_record(tail):
            continue
        for k, (order, refs, end, sure) in enumerate(lists):
            if k in used or order != tail[0] or (refs[0], refs[-1]) != (a, c) or max(refs) >= len(points) or \
                    tail[1] != 0xFFFF and tail[2] != len(refs):
                continue
            group = [points[n] for n in refs]
            if any(not located or pid == 0xFFFFFFFF or pid not in sk.points or
                   math.dist(sk.points[pid], (x, y)) >= 1e-12 for _, pid, x, y, located in group):
                continue
            ids = [p[1] for p in group]
            got = stored(b, end, order, sk.points[ids[0]], sk.points[ids[-1]])
            if got is None and not (sure and order == 4 and refs == list(range(a, a + len(refs))) and
                                    cubic([sk.points[pid] for pid in ids])):
                continue
            used.add(k)
            if flag == 0:
                construction.add(len(result))
            result.append(ids)
            curves.append(got)
            break
    sk.splines, sk.spline_curves, sk.construction_splines = result, curves, construction
    if result:
        _not_round(sk, ents, points)


def _not_round(sk, ents, points):
    """Leave out what a spline's own points were read as where their class was not known: a circle
    through one end of it, or an arc or a line between its ends, that no curve record draws."""
    near = lambda p, q: math.dist(p, q) < 1e-7  # noqa: E731
    P, at = sk.points, lambda n: points[n][2:4] if n < len(points) and points[n][4] else None
    drawn = [(at(x[2]), at(x[3]), at(x[5][0]) if x[5][1] == 0xFFFE else None, x[5][1] == 0xFFFE)
             for x in ents if x[0] != "P" and not is_record(x[5])]
    ends = [(P[fit[0]], P[fit[-1]]) for fit in sk.splines]
    joins = lambda p, q: any(near(p, u) and near(q, v) or near(p, v) and near(q, u) for u, v in ends)  # noqa: E731
    same = lambda d, p, q: d[0] and d[1] and (near(d[0], p) and near(d[1], q) or near(d[0], q) and near(d[1], p))  # noqa: E731
    gone = [f"c{n + 1}" for n, (m, r) in enumerate(sk.circles)
            if any(abs(math.dist(P[m], p) - r) < 1e-7 for pair in ends for p in pair)
            and not any(d[3] and d[0] and d[2] and near(d[2], P[m]) and abs(math.dist(d[0], d[2]) - r) < 1e-7 for d in drawn)]
    gone += [f"a{n + 1}" for n, (a, c, m) in enumerate(sk.arcs)
             if joins(P[a], P[c]) and not any(d[3] and d[2] and near(d[2], P[m]) and same(d, P[a], P[c]) for d in drawn)]
    gone += [f"l{n + 1}" for n, (a, c) in enumerate(sk.lines)
             if joins(P[a], P[c]) and not any(not d[3] and same(d, P[a], P[c]) for d in drawn)]
    drop(sk, gone)


def drop(sk, gone):
    """The sketch without these curves, the others numbered on."""
    if not gone:
        return
    left, name = {}, {}
    for kind, curves in (("l", sk.lines), ("a", sk.arcs), ("c", sk.circles)):
        left[kind] = [n for n in range(len(curves)) if f"{kind}{n + 1}" not in gone]
        name.update({f"{kind}{n + 1}": f"{kind}{new + 1}" for new, n in enumerate(left[kind])})
    sk.lines, sk.arcs, sk.circles = ([sk.lines[n] for n in left["l"]], [sk.arcs[n] for n in left["a"]],
                                     [sk.circles[n] for n in left["c"]])
    for kind, sets, maps in (("l", ("construction",), ()), ("a", ("construction_arcs", "arc_construction"), ("arc_starts", "alt_centres")),
                             ("c", ("construction_circles",), ())):
        new = {n: i for i, n in enumerate(left[kind])}
        for x in sets:
            setattr(sk, x, {new[n] for n in getattr(sk, x) if n in new})
        for x in maps:
            setattr(sk, x, {new[n]: v for n, v in getattr(sk, x).items() if n in new})
    flips = getattr(sk, "_sweep_flips", None)
    if flips:
        sk._sweep_flips = {i for i, n in enumerate(left["a"]) if n in flips}
    sk.curve_of = {k: name[v] for k, v in sk.curve_of.items() if v in name}
