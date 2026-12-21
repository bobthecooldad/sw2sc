"""Read checked spline handles and construct chord-length cubic interpolants."""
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


def read(b, tags, sk, s, e):
    from .sketchread import _entities
    e = min(e, len(b))
    inline = b.find(b'\x04\x00\xff\xff\x01\x00\x11\x00modifSplineList_c', s, e) >= 0
    spline_tags = {tag for tag, name in tags.items() if name == 'modifSplineList_c'}
    tagged = any(0 <= tag <= 0xffff and b.find(struct.pack('<HH', 4, tag), s, e) >= 0 for tag in spline_tags)
    if not inline and not tagged:
        return
    ents = _entities(b, s, e)
    points = [x for x in ents if x[0] == 'P']
    result, end = [], None
    for ent in ents:
        if ent[0] != 'S':
            continue
        _, cid, a, c, flag, tail = ent
        if cid == 0xffffffff or flag != 1 or c < a or c >= len(points) or not 4 <= c-a+1 <= 256 or tail[0] != 4:
            continue
        count = c-a+1
        is_inline = tail[1:4] == (0xffff, 1, 17) and inline
        valid = False
        if is_inline:
            sig = b'\x04\x00\xff\xff\x01\x00\x11\x00modifSplineList_c'
            pos = s
            while True:
                k = b.find(sig, pos, e)
                if k < 0:
                    break
                p = k+len(sig)
                if p+2+count*12 <= e and struct.unpack_from('<H', b, p)[0] == count:
                    tag = struct.unpack_from('<H', b, p+2)[0]
                    if all(struct.unpack_from('<HHII', b, p+2+i*12) == (tag, a+i, 0xffffffff, 0)
                           for i in range(count)):
                        valid = True
                        break
                pos = k+1
        if not is_inline and tail[1] >= 0x8000 and tail[2] == count and tail[4] == a and tail[5] == 0xffff:
            prefix = struct.pack('<4H', 4, tail[1], tail[2], tail[3])
            pos = s
            while True:
                k = b.find(prefix, pos, e)
                if k < 0:
                    break
                if k+6+count*12 <= e and all(
                    struct.unpack_from('<HHII', b, k+6+i*12) == (tail[3], a+i, 0xffffffff, 0)
                    for i in range(count)
                ):
                    valid = tail[1] in spline_tags or (inline and end == a)
                    if valid:
                        spline_tags.add(tail[1])
                    break
                pos = k+1
        if not valid:
            continue
        group = points[a:c+1]
        if any(not located or pid == 0xffffffff or pid not in sk.points or
               math.dist(sk.points[pid], (x, y)) >= 1e-12 for _, pid, x, y, located in group):
            continue
        ids = [p[1] for p in group]
        if cubic([sk.points[pid] for pid in ids]) is None:
            continue
        end = c
        result.append(ids)
    sk.splines = result
