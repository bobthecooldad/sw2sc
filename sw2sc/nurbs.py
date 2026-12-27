"""Small NURBS toolkit (pure Python): evaluation and interpolation.

Textbook algorithms (Cox-de Boor evaluation, chord-length cubic interpolation solved as a
banded linear system). Knots are full (expanded) vectors here; STEP output converts back
to distinct knots + multiplicities.
"""
from __future__ import annotations

import math
from bisect import bisect_right

Vec = tuple


def expand_knots(knots: list[float], mults: list[int]) -> list[float]:
    out: list[float] = []
    for k, m in zip(knots, mults):
        out.extend([k] * max(int(m), 0))
    return out


def knot_eps(full: list[float]) -> float:
    """Knots this close are one (a rounding error apart: written separately they don't increase,
    which a STEP reader rightly refuses)."""
    return 1e-12 * max([1.0] + [abs(k) for k in full])


def compress_knots(full: list[float], eps: float = 0.0) -> tuple[list[float], list[int]]:
    ks: list[float] = []
    ms: list[int] = []
    for k in full:
        if ks and abs(k - ks[-1]) <= eps:
            ms[-1] += 1
        else:
            ks.append(k)
            ms.append(1)
    return ks, ms


def find_span(n: int, p: int, u: float, U: list[float]) -> int:
    """Span index for parameter u; n = number of control points - 1."""
    if u >= U[n + 1]:
        return n
    if u <= U[p]:
        return p
    k = bisect_right(U, u) - 1
    return min(max(k, p), n)


def basis(span: int, u: float, p: int, U: list[float]) -> list[float]:
    N = [1.0] + [0.0] * p
    left = [0.0] * (p + 1)
    right = [0.0] * (p + 1)
    for j in range(1, p + 1):
        left[j] = u - U[span + 1 - j]
        right[j] = U[span + j] - u
        saved = 0.0
        for r in range(j):
            den = right[r + 1] + left[j - r]
            tmp = N[r] / den if den != 0 else 0.0
            N[r] = saved + right[r + 1] * tmp
            saved = left[j - r] * tmp
        N[j] = saved
    return N


def basis_slopes(span: int, u: float, p: int, U: list[float]) -> list[float]:
    """First derivatives of basis(span, u, p, U)."""
    low = basis(span, u, p - 1, U)   # the degree p - 1 functions from span - p + 1 on
    q = []
    for r in range(p):
        den = U[span + r + 1] - U[span + r + 1 - p]
        q.append(p * low[r] / den if den else 0.0)
    return [(q[r - 1] if r else 0.0) - (q[r] if r < p else 0.0) for r in range(p + 1)]


class Curve:
    """B-spline curve with homogeneous control points (dim = 2 or 3, plus weights)."""

    def __init__(self, degree: int, knots: list[float], pts: list[tuple], weights: list[float] | None = None):
        self.p = degree
        self.U = knots
        self.P = pts
        self.W = weights
        if len(knots) != len(pts) + degree + 1:
            raise ValueError(f"bad B-spline: {len(knots)} knots, {len(pts)} points, degree {degree}")

    @property
    def domain(self) -> tuple[float, float]:
        return self.U[self.p], self.U[len(self.P)]

    def __call__(self, u: float) -> tuple:
        n = len(self.P) - 1
        s = find_span(n, self.p, u, self.U)
        N = basis(s, u, self.p, self.U)
        dim = len(self.P[0])
        acc = [0.0] * dim
        wsum = 0.0
        for j in range(self.p + 1):
            i = s - self.p + j
            w = self.W[i] if self.W else 1.0
            c = N[j] * w
            wsum += c
            for d in range(dim):
                acc[d] += c * self.P[i][d]
        return tuple(a / wsum for a in acc) if wsum else tuple(acc)


    # -- trimming (Boehm knot insertion on homogeneous points) --
    def _insert(self, u: float) -> None:
        p, U = self.p, self.U
        n = len(self.P) - 1
        k = find_span(n, p, u, U)
        dim = len(self.P[0])
        H = [tuple(c * (self.W[i] if self.W else 1.0) for c in self.P[i]) + ((self.W[i],) if self.W else ())
             for i in range(len(self.P))]
        Q = []
        for i in range(len(H) + 1):
            if i <= k - p:
                Q.append(H[i])
            elif i > k:
                Q.append(H[i - 1])
            else:
                den = U[i + p] - U[i]
                a = (u - U[i]) / den if den else 0.0
                Q.append(tuple(a * x + (1 - a) * y for x, y in zip(H[i], H[i - 1])))
        self.U = U[:k + 1] + [u] + U[k + 1:]
        if self.W:
            self.W = [h[dim] for h in Q]
            self.P = [tuple(c / (h[dim] or 1.0) for c in h[:dim]) for h in Q]
        else:
            self.P = Q

    def sub(self, a: float, b: float) -> "Curve":
        """The piece of the curve between parameters a < b, as a clamped curve."""
        c = Curve(self.p, list(self.U), list(self.P), list(self.W) if self.W else None)
        lo, hi = c.domain
        eps = 1e-12 * max(1.0, abs(hi - lo))

        def snap(u):
            u = min(max(u, lo), hi)
            for k in c.U:
                if abs(k - u) <= eps:
                    return k
            return u
        a, b = snap(a), snap(b)
        if b - a <= eps:
            raise ValueError("empty curve piece")
        for u in (a, b):
            for _ in range(c.p - sum(1 for k in c.U if k == u)):
                c._insert(u)
        ia = c.U.index(a)
        ma = c.U.count(a)
        jb = len(c.U) - 1 - c.U[::-1].index(b)
        mb = c.U.count(b)
        K = [a] * max(0, c.p + 1 - ma) + c.U[ia:jb + 1] + [b] * max(0, c.p + 1 - mb)
        # drop surplus end knots (multiplicity above p+1 cannot occur after insertion)
        p0 = ia + ma - c.p - 1
        npts = len(K) - c.p - 1
        return Curve(c.p, K, c.P[p0:p0 + npts], c.W[p0:p0 + npts] if c.W else None)

    def closest(self, q: tuple, samples: int = 0) -> tuple[float, float]:
        """(parameter, distance) of the curve point nearest q."""
        lo, hi = self.domain
        n = samples or max(64, 4 * len(self.P))
        best = (lo, float("inf"))
        for i in range(n + 1):
            u = lo + (hi - lo) * i / n
            d = math.dist(self(u), q)
            if d < best[1]:
                best = (u, d)
        u, d = best
        h = (hi - lo) / n
        for _ in range(60):
            moved = False
            for uu in (u - h, u + h):
                uu = min(max(uu, lo), hi)
                dd = math.dist(self(uu), q)
                if dd < d:
                    u, d, moved = uu, dd, True
            if not moved:
                h /= 2
                if h < 1e-15 * max(1.0, abs(hi - lo)):
                    break
        return u, d


class Surface:
    def __init__(self, pu: int, pv: int, U: list[float], V: list[float], grid: list[list[tuple]],
                 weights: list[list[float]] | None = None):
        self.pu, self.pv, self.U, self.V, self.G, self.W = pu, pv, U, V, grid, weights
        self.periodic = (False, False)  # in u, in v: a parameter outside goes on round the period
        if len(U) != len(grid) + pu + 1 or len(V) != len(grid[0]) + pv + 1:
            raise ValueError("bad B-spline surface dimensions")

    @property
    def domain(self):
        return (self.U[self.pu], self.U[len(self.G)]), (self.V[self.pv], self.V[len(self.G[0])])

    def clamped(self) -> "Surface":
        """The same surface over the same domain with clamped knot vectors, as a periodic one's
        are not: knots are inserted at the domain's ends and the poles outside it dropped."""
        U, V, G, W = self.U, self.V, self.G, self.W

        def is_clamped(k, p):
            return len(set(k[:p + 1])) == 1 and len(set(k[-p - 1:])) == 1
        if not is_clamped(U, self.pu):   # each column (fixed v) as a curve along u
            cols = [Curve(self.pu, U, [r[j] for r in G], [r[j] for r in W] if W else None).sub(*self.domain[0])
                    for j in range(len(G[0]))]
            U, G = cols[0].U, [list(r) for r in zip(*(c.P for c in cols))]
            W = [list(r) for r in zip(*(c.W for c in cols))] if W else None
        if not is_clamped(V, self.pv):   # each row (fixed u) as a curve along v
            rows = [Curve(self.pv, V, r, W[i] if W else None).sub(*self.domain[1]) for i, r in enumerate(G)]
            V, G, W = rows[0].U, [c.P for c in rows], [c.W for c in rows] if W else None
        s = Surface(self.pu, self.pv, U, V, G, W)
        s.periodic = self.periodic
        return s

    def _within(self, u: float, v: float) -> tuple[float, float]:
        if self.periodic[0] or self.periodic[1]:
            (u0, u1), (v0, v1) = self.domain
            if self.periodic[0] and not u0 <= u <= u1:
                u = u0 + (u - u0) % (u1 - u0)
            if self.periodic[1] and not v0 <= v <= v1:
                v = v0 + (v - v0) % (v1 - v0)
        return u, v

    def slopes(self, u: float, v: float) -> tuple[tuple, tuple, tuple]:
        """The point at u, v and the surface's derivatives along u and v there."""
        u, v = self._within(u, v)
        su = find_span(len(self.G) - 1, self.pu, u, self.U)
        sv = find_span(len(self.G[0]) - 1, self.pv, v, self.V)
        Nu, Nv = basis(su, u, self.pu, self.U), basis(sv, v, self.pv, self.V)
        Du, Dv = basis_slopes(su, u, self.pu, self.U), basis_slopes(sv, v, self.pv, self.V)
        A, Au, Av = [0.0] * 4, [0.0] * 4, [0.0] * 4   # homogeneous
        for a in range(self.pu + 1):
            i = su - self.pu + a
            row, wrow = self.G[i], self.W[i] if self.W else None
            P, D = [0.0] * 4, [0.0] * 4
            for b in range(self.pv + 1):
                j = sv - self.pv + b
                w = wrow[j] if wrow else 1.0
                x, y, z = row[j]
                n, d = Nv[b] * w, Dv[b] * w
                P[0] += n * x; P[1] += n * y; P[2] += n * z; P[3] += n  # noqa: E702
                D[0] += d * x; D[1] += d * y; D[2] += d * z; D[3] += d  # noqa: E702
            for k in range(4):
                A[k] += Nu[a] * P[k]
                Au[k] += Du[a] * P[k]
                Av[k] += Nu[a] * D[k]
        w = A[3] or 1.0
        q = (A[0] / w, A[1] / w, A[2] / w)
        return (q, tuple((Au[k] - Au[3] * q[k]) / w for k in range(3)),
                tuple((Av[k] - Av[3] * q[k]) / w for k in range(3)))

    def __call__(self, u: float, v: float) -> tuple:
        u, v = self._within(u, v)
        nu, nv = len(self.G) - 1, len(self.G[0]) - 1
        su = find_span(nu, self.pu, u, self.U)
        sv = find_span(nv, self.pv, v, self.V)
        Nu = basis(su, u, self.pu, self.U)
        Nv = basis(sv, v, self.pv, self.V)
        acc = [0.0, 0.0, 0.0]
        wsum = 0.0
        for a in range(self.pu + 1):
            i = su - self.pu + a
            for b in range(self.pv + 1):
                j = sv - self.pv + b
                w = self.W[i][j] if self.W else 1.0
                c = Nu[a] * Nv[b] * w
                wsum += c
                q = self.G[i][j]
                acc[0] += c * q[0]
                acc[1] += c * q[1]
                acc[2] += c * q[2]
        return (acc[0] / wsum, acc[1] / wsum, acc[2] / wsum) if wsum else tuple(acc)


# --- interpolation ------------------------------------------------------------------------

def _solve(A: list[list[float]], B: list[list[float]]) -> list[list[float]]:
    """Gaussian elimination with partial pivoting (systems here are small and banded)."""
    n = len(A)
    M = [row[:] + b[:] for row, b in zip(A, B)]
    k = len(B[0])
    for c in range(n):
        piv = max(range(c, n), key=lambda r: abs(M[r][c]))
        if abs(M[piv][c]) < 1e-300:
            raise ValueError("singular interpolation system")
        M[c], M[piv] = M[piv], M[c]
        inv = 1.0 / M[c][c]
        for r in range(c + 1, min(n, c + 8)):
            f = M[r][c] * inv
            if f:
                Mr, Mc = M[r], M[c]
                for j in range(c, n + k):
                    Mr[j] -= f * Mc[j]
    X = [[0.0] * k for _ in range(n)]
    for r in range(n - 1, -1, -1):
        for j in range(k):
            s = M[r][n + j] - sum(M[r][c] * X[c][j] for c in range(r + 1, min(n, r + 8)))
            X[r][j] = s / M[r][r]
    return X


def chord_params(pts: list[tuple]) -> list[float]:
    d = [0.0]
    for a, b in zip(pts, pts[1:]):
        d.append(d[-1] + math.dist(a, b))
    total = d[-1] or 1.0
    return [x / total for x in d]


def interpolate(pts: list[tuple], degree: int = 3, params: list[float] | None = None,
                dedupe: bool = True, at_points: bool = False) -> Curve:
    """Curve through all points (clamped, averaged knots; at_points: a cubic's knots are at its
    points, so that it can be cut at one without leaving a sliver of a span beside the cut)."""
    q = [pts[0]]
    for x in pts[1:]:
        if not dedupe or math.dist(x, q[-1]) > 1e-12:
            q.append(x)
    if len(q) < 2:
        q = [pts[0], pts[-1]]
    n = len(q)
    p = min(degree, n - 1)
    t = params if params and len(params) == n else chord_params(q)
    U = [0.0] * (p + 1)
    for j in range(1, n - p):
        U.append(t[j + 1] if at_points and p == 3 else sum(t[j:j + p]) / p)
    U += [1.0] * (p + 1)
    if p == 1:
        return Curve(1, U, q)
    A = []
    for i in range(n):
        s = find_span(n - 1, p, t[i], U)
        row = [0.0] * n
        for j, b in enumerate(basis(s, t[i], p, U)):
            row[s - p + j] = b
        A.append(row)
    X = _solve(A, [list(x) for x in q])
    return Curve(p, U, [tuple(x) for x in X])


RING_LAP = 12  # points a ring is carried on past its seam at each end before it is fitted


def interpolate_ring(pts: list[tuple], degree: int = 3) -> Curve:
    """Curve through a smooth closed run of points (the last one is the first). It is fitted some
    points past the seam at both ends and cut back there, so that it runs through the seam as it
    does anywhere else; a curve that ends at the seam is a guess in the spans beside it."""
    lap = min(RING_LAP, len(pts) - 1)
    q = pts[-1 - lap:-1] + pts + pts[1:1 + lap]
    t = chord_params(q)
    c = interpolate(q, degree, t, dedupe=False, at_points=True).sub(t[lap], t[-1 - lap])
    c.P[-1] = c.P[0]
    return c


def interpolate_grid(grid: list[list[tuple]], degree: int = 3, ring: bool = False) -> Surface:
    """Surface through a rows x cols grid of points (rows -> u, cols -> v). ring: the last row is
    the first one again, and the surface runs smoothly through it (see interpolate_ring)."""
    lap = min(RING_LAP, len(grid) - 1) if ring else 0
    if ring:
        grid = grid[-1 - lap:-1] + grid + grid[1:1 + lap]
    rows, cols = len(grid), len(grid[0])
    tu = [sum(x) / cols for x in zip(*[chord_params([grid[i][j] for i in range(rows)]) for j in range(cols)])]
    tv = [sum(x) / rows for x in zip(*[chord_params(grid[i]) for i in range(rows)])]
    # make strictly increasing
    for t in (tu, tv):
        for i in range(1, len(t)):
            if t[i] <= t[i - 1]:
                t[i] = t[i - 1] + 1e-9
        span = t[-1] - t[0] or 1.0
        for i in range(len(t)):
            t[i] = (t[i] - t[0]) / span
    # interpolate along v for each row, then along u for each control column
    rows_c = [interpolate(grid[i], degree, tv, dedupe=False) for i in range(rows)]
    V = rows_c[0].U
    cols_c = [interpolate([rows_c[i].P[j] for i in range(rows)], degree, tu, dedupe=False, at_points=ring)
              for j in range(len(V) - rows_c[0].p - 1)]
    if ring:
        cols_c = [c.sub(tu[lap], tu[-1 - lap]) for c in cols_c]
        for c in cols_c:
            c.P[-1] = c.P[0]
    U = cols_c[0].U
    G = [[cols_c[j].P[i] for j in range(len(cols_c))] for i in range(len(cols_c[0].P))]
    return Surface(cols_c[0].p, rows_c[0].p, U, V, G)
