"""Whether a source sketch settles its profile without a dimension, so that the dimension shapes no solid.

Uses only the source's own records: every relation and every dimension is put as an equation between
the sketch's points. Two things have to hold. The other equations alone leave no profile point free
to move, and the dimension can take a new value while they all hold. The first is what makes this
safe: a profile that could still move may hang on a relation the reader lost. Anything that is not
read, not understood or doesn't hold in the sketch as it is means no.
"""
import math

POINTS, LINES, ROUNDS = "sgPointHandle", "sgLineHandle", "sgArcHandle"
KIND = {"point": POINTS, "line": LINES, "arc": ROUNDS}
HOLDS = 1e-7       # metres; the file's own coordinates are this exact at the least
SOLVED = 1e-12


class Unknown(Exception):
    """Something the sketch names that these equations don't cover."""


class Equations:
    """A sketch's relations and dimensions as functions of its points' places that are 0 where they hold."""

    def __init__(self, sketch):
        self.at = {p[0]: (p[1], p[2]) for p in sketch["points"]}
        self.raw, self.lines, self.rounds = (sketch.get(k) or [] for k in ("raw_points", "record_lines", "record_rounds"))
        self.arcs = sketch["arcs"]
        self.sketch = sketch
        self.curves = {(kind, h): cid for kind, h, cid in sketch.get("curve_of", [])}
        self.rows = []

    def names(self, kind, h):
        # Relation handles name sketch curves, while dimension handles use the
        # record list. Their numbering can differ.
        if kind == "line" and (cid := self.curves.get((kind, h))) is not None:
            if not cid.startswith("l") or not cid[1:].isdigit():
                raise Unknown(f"{kind} {h}")
            i = int(cid[1:]) - 1
            if not 0 <= i < len(self.sketch["lines"]):
                raise Unknown(f"{kind} {h}")
            a, b = self.sketch["lines"][i]
            matching = [r for r in self.lines if r and set(r[:2]) == {a, b}]
            return LINES, (a, b, any(r[2] for r in matching), i in self.sketch["construction"])
        rows = {POINTS: self.raw, LINES: self.lines, ROUNDS: self.rounds}.get(KIND.get(kind, kind))
        got = rows[h] if rows is not None and 0 <= h < len(rows) else None
        if got is None or KIND.get(kind, kind) == POINTS and got not in self.at:
            raise Unknown(f"{kind} {h}")
        return KIND.get(kind, kind), got if isinstance(got, int) else tuple(got)

    def ends_of(self, centre, on):
        """The two ends of the arc with this centre and this point on it; none of a whole circle."""
        return next(({a, b} for a, b, c in self.arcs if c == centre and on in (a, b)), set())

    def add(self, points, what, *more):
        """`what` of the places of these points, and of `more`, is 0."""
        self.rows.append((tuple(points), what, more))

    def first_that_holds(self, *options):
        """Add the one of several readings that holds now; none, or two that differ, is unknown."""
        fits = [o for o in options if abs(o[1](*(self.at[p] for p in o[0]))) < HOLDS]
        if len(fits) != 1:
            raise Unknown("no one reading")
        self.add(*fits[0])

    def relation(self, kind, group):
        ends = [self.names(*h) for h in group]
        of = lambda want: [e for k, e in ends if k == want]  # noqa: E731
        points, lines, rounds = of(POINTS), of(LINES), of(ROUNDS)
        shape = (len(points), len(lines), len(rounds))
        if kind in (4, 5) and shape[1] and not points and not rounds:
            for a, b, *_ in lines:
                self.add((a, b), level if kind == 4 else plumb)
        elif kind in (4, 5, 25, 26) and shape == (2, 0, 0):
            self.first_that_holds((points, level), (points, plumb))
        elif kind == 6 and shape == (0, 1, 1):
            (a, b, *_), (c, q, *_) = lines[0], rounds[0]
            touch = next((p for p in (a, b) if p in self.ends_of(c, q)), None)
            if touch is None:
                self.add((a, b, c, q), lambda a, b, c, q: abs(off(c, a, b)) - math.dist(c, q))
            else:       # where they meet at an end the distance alone would leave that end loose
                self.add((c, touch, a, b), along)
        elif kind == 6 and shape == (0, 0, 2):
            (c, q, *_), (d, r, *_) = rounds
            touch = next(iter(self.ends_of(c, q) & self.ends_of(d, r)), None)
            if touch is None:
                self.first_that_holds(((c, q, d, r), lambda c, q, d, r: math.dist(c, d) - math.dist(c, q) - math.dist(d, r)),
                                      ((c, q, d, r), lambda c, q, d, r: math.dist(c, d) - abs(math.dist(c, q) - math.dist(d, r))))
            else:
                self.add((touch, c, d), off)
        elif kind == 7 and shape[1] > 1 and not points and not rounds:
            for ln in lines[1:]:
                self.add((*lines[0][:2], *ln[:2]), across)
        elif kind == 8 and shape == (0, 2, 0):
            self.add((*lines[0][:2], *lines[1][:2]), along)
        elif kind == 9 and shape == (2, 0, 0):
            self.add(points, level)
            self.add(points, plumb)
        elif kind in (9, 13) and len(points) == 1 and lines + rounds and len(ends) == 2 + (kind == 13):
            for a, b, *_ in lines:
                self.add((points[0], a, b), off)
            for c, q, *_ in rounds:
                self.add((points[0], c, q), lambda p, c, q: math.dist(p, c) - math.dist(q, c))
        elif kind == 12 and shape == (1, 1, 0):
            for i in (0, 1):
                self.add((points[0], *lines[0][:2]), lambda p, a, b, i=i: p[i] - (a[i] + b[i]) / 2)
        elif kind == 12 and shape == (1, 0, 1):     # the middle of an arc, as far from one end as from the other
            c, q, *_ = rounds[0]
            a, b = self.ends_of(c, q)
            self.add((points[0], c, q), lambda p, c, q: math.dist(p, c) - math.dist(q, c))
            self.add((points[0], a, b), lambda p, a, b: math.dist(p, a) - math.dist(p, b))
        elif kind == 14 and shape[1] > 1 and not points and not rounds:
            for ln in lines[1:]:
                self.add((*lines[0][:2], *ln[:2]), lambda a, b, c, d: math.dist(a, b) - math.dist(c, d))
        elif kind == 14 and shape[2] > 1 and not points and not lines:
            for ring in rounds[1:]:
                self.add((*rounds[0][:2], *ring[:2]), lambda a, b, c, d: math.dist(a, b) - math.dist(c, d))
        elif kind == 27 and shape[1] > 1 and not points and not rounds:
            for ln in lines[1:]:
                for p in ln[:2]:
                    self.add((p, *lines[0][:2]), off)
        elif kind == 28 and shape[2] > 1 and not points and not lines:
            for ring in rounds[1:]:
                self.add((rounds[0][0], ring[0]), level)
                self.add((rounds[0][0], ring[0]), plumb)
        elif kind == 11 and shape == (2, 1, 0):
            self.mirrored(points[0], points[1], lines[0])
        elif kind == 11 and shape == (0, 1, 2):
            self.mirrored(rounds[0][0], rounds[1][0], lines[0])
            self.add((*rounds[0][:2], *rounds[1][:2]), lambda a, b, c, d: math.dist(a, b) - math.dist(c, d))
        elif kind == 17:
            pass        # held, which is seen to where the unknowns are chosen
        else:
            raise Unknown(f"relation {kind} of {shape}")

    def mirrored(self, p, q, line):
        self.add((p, q, *line[:2]), lambda p, q, a, b: off(((p[0] + q[0]) / 2, (p[1] + q[1]) / 2), a, b))
        self.add((p, q, *line[:2]), lambda p, q, a, b: along(p, q, a, b))

    def dimension(self, cls, value, handles):
        """Add a dimension by what it measures; its value is the last argument of the equation."""
        ends = sorted((self.names(*h) for h in dict.fromkeys(tuple(h) for h in handles)), key=lambda e: e[0] == LINES)
        kinds, value = [k for k, _e in ends], abs(value)
        if cls == "sgCircleDim" and kinds == [ROUNDS]:
            options = [(ends[0][1][:2], lambda c, q, v=value, k=k: k * math.dist(c, q) - v, k) for k in (1, 2)]
        elif cls == "sgAnglDim" and kinds == [LINES] * 2:
            def turn(a, b, c, d, v, sign):
                one, two = (math.atan2(q[1] - p[1], q[0] - p[0]) for p, q in ((a, b), (c, d)))
                return math.remainder(sign * (two - one) - v, math.pi)
            options = [((*ends[0][1][:2], *ends[1][1][:2]), lambda a, b, c, d, v=value, s=s: turn(a, b, c, d, v, s), s) for s in (1, -1)]
        elif len(ends) == 2 and cls in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist", "sgPntLineDist", "sgLLDist"):
            if kinds == [ROUNDS] * 2 and math.dist(self.at[ends[0][1][0]], self.at[ends[1][1][0]]) < HOLDS:
                raise Unknown("a gap between circles")
            if kinds == [LINES] * 2:
                (a, b, *_), (c, d, *_) = ends[0][1], ends[1][1]
                self.add((a, b, c, d), across)
                options = [((a, c, d), lambda p, a, b, v=value: abs(off(p, a, b)) - v, 0)]
            else:
                first, second = (e if k == POINTS else e[0] for k, e in ends)
                if kinds[1] == LINES:
                    options = [((first, *ends[1][1][:2]), lambda p, a, b, v=value, k=k: k * abs(off(p, a, b)) - v, k) for k in (1, 2)]
                else:
                    how = {"sgPntPntHorDist": [plumb], "sgPntPntVertDist": [level]}.get(cls, [math.dist, plumb, level])
                    options = [((first, second), lambda p, q, v=value, f=f: abs(f(p, q)) - v, 0) for f in how]
        else:
            raise Unknown(f"{cls} of {kinds}")
        for points, what, _k in options:
            if abs(what(*(self.at[p] for p in points))) < HOLDS:
                self.add(points, what)
                return
        raise Unknown(f"{cls} measures something else")



class RecordRelations(Equations):
    """Read relation handles in record order when the sketch establishes that numbering."""
    def names(self, kind, h):
        return super().names({"line": LINES, "arc": ROUNDS}.get(kind, kind), h)


def relation_equations(sketch):
    """Choose record numbering only when every relation holds and the other reading contradicts it."""
    def evidence(cls):
        eq = cls(sketch)
        bad = unknown = 0
        for kind, groups in sketch["relations"]:
            for group in groups:
                eq.rows.clear()
                try:
                    eq.relation(kind, group)
                    if any(abs(f(*(eq.at[p] for p in points))) > HOLDS for points, f, _ in eq.rows):
                        bad += 1
                except (Unknown, KeyError, IndexError, TypeError, ValueError, StopIteration):
                    unknown += 1
        return bad, unknown

    bad, unknown = evidence(RecordRelations)
    if bad == 0 and unknown == 0 and evidence(Equations)[0] > 0:
        return RecordRelations(sketch)
    return Equations(sketch)


def level(p, q):
    return p[1] - q[1]


def plumb(p, q):
    return p[0] - q[0]


def off(p, a, b):
    """How far p is off the line through a and b, on which side."""
    return ((p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0])) / (math.dist(a, b) or 1e-30)


def across(a, b, c, d):
    return ((b[0] - a[0]) * (d[1] - c[1]) - (b[1] - a[1]) * (d[0] - c[0])) / (math.dist(a, b) * math.dist(c, d) or 1e-30) * 0.01


def along(a, b, c, d):
    return ((b[0] - a[0]) * (d[0] - c[0]) + (b[1] - a[1]) * (d[1] - c[1])) / (math.dist(a, b) * math.dist(c, d) or 1e-30) * 0.01


def solve(rows, wanted):
    """One solution x (a dict; what is free stays 0) of rows . x = wanted, or None where there is none."""
    rows, done = [(dict(r), w) for r, w in zip(rows, wanted)], {}

    def without(pivot, row, w, r, u):
        k = r.get(pivot)
        if not k:
            return r, u
        new = {key: r.get(key, 0.0) - k * row.get(key, 0.0) for key in {**r, **row} if key != pivot}
        return {key: v for key, v in new.items() if abs(v) > 1e-14}, u - k * w
    while rows:
        n = max(range(len(rows)), key=lambda i: max((abs(v) for v in rows[i][0].values()), default=0.0))
        row, w = rows.pop(n)
        pivot = max(row, key=lambda k: abs(row[k]), default=None)
        if pivot is None or abs(row[pivot]) < 1e-7:
            if any(abs(u) > 1e-9 for u in [w, *(u for _r, u in rows)]):
                return None
            break
        row, w = {k: v / row[pivot] for k, v in row.items() if k != pivot}, w / row[pivot]
        rows = [without(pivot, row, w, r, u) for r, u in rows]
        done = {p: without(pivot, row, w, r, u) for p, (r, u) in done.items()}
        done[pivot] = row, w
    return {p: w for p, (_r, w) in done.items()}


def profile(sketch):
    """(points, circles) of every curve that is no construction: any of them may bound a solid."""
    own = lambda key, refs: [c for i, c in enumerate(sketch[key]) if i not in sketch[refs]]  # noqa: E731
    points = {p for ends in own("lines", "construction") + own("arcs", "arc_construction") for p in ends}
    return points, own("circles", "construction_circles")


def non_profile_point_distance(sketch, name):
    """Return (placed point, other point) for a distance to a point outside all sketch curves."""
    if any(sketch.get(key) for key in ("splines", "ellipses", "conics", "spatial_lines",
                                      "spatial_points", "problems", "dropped", "texts")):
        return None
    try:
        eq = Equations(sketch)
        dim, = (d for d in sketch["dims"] if d[0] == name)
        if dim[1] != "sgPntPntDist" or len(dim[3]) != 2 or any(k != POINTS for k, _ in dim[3]):
            return None
        ends = tuple(eq.names(k, h)[1] for k, h in dim[3])
        if dim[2] <= HOLDS or abs(math.dist(*(eq.at[p] for p in ends)) - dim[2]) > HOLDS:
            return None
        used = {p for key in ("lines", "arcs") for curve in sketch[key] for p in curve}
        used.update(p for p, _ in sketch["circles"])
        used.update(p for refs in (eq.lines, eq.rounds) for row in refs if row for p in row[:2])
        def names_point(handle, pid):
            k, h = handle
            return k in (POINTS, "point") and 0 <= h < len(eq.raw) and eq.raw[h] == pid

        candidates = [p for p in ends if p in sketch["placed_points"] and p not in used]
        if len(candidates) != 1:
            return None
        moving, = candidates
        anchor = ends[1] if moving == ends[0] else ends[0]
        if any(names_point(h, moving) for d in sketch["dims"] if d is not dim for h in d[3]):
            return None
        for kind, groups in sketch["relations"]:
            for group in groups:
                if not any(names_point(h, moving) for h in group):
                    continue
                guides = [eq.names(k, h)[1] for k, h in group if k in (LINES, "line")]
                # It can slide on a construction line from the same anchor.
                # A coincidence or midpoint would tie it to another point.
                if (kind != 9 or len(group) != 2 or len(guides) != 1
                        or not guides[0][3] or anchor not in guides[0][:2]):
                    return None
        return moving, anchor
    except (Unknown, KeyError, IndexError, TypeError, ValueError):
        pass
    return None


def auxiliary_distance(sketch, name, change=0.01):
    """Return the endpoints of a distance that can vary with all curves held fixed.

    The endpoints must be auxiliary points or belong only to construction lines.
    Relations involving them are solved with every other source point held. This
    also covers points sliding on a circle or fixed at the middle of an arc.
    """
    if any(sketch.get(k) for k in ("splines", "ellipses", "conics", "spatial_lines",
                                   "spatial_points", "problems", "dropped", "texts")):
        return None
    try:
        eq = relation_equations(sketch)
        dim, = (d for d in sketch["dims"] if d[0] == name)
        if dim[1] != "sgPntPntDist" or len(dim[3]) != 2 or any(k != POINTS for k, _h in dim[3]):
            return None
        ends = tuple(eq.names(*h)[1] for h in dim[3])
        if len(set(ends)) != 2 or dim[2] <= HOLDS or abs(math.dist(*(eq.at[p] for p in ends)) - dim[2]) > HOLDS:
            return None
        moving = set(ends)
        # A point defining a round or a non-construction line can move the profile.
        # Construction lines may move with the points, subject to their relations.
        if (moving.intersection(sketch.get("fixed_points") or [])
                or any(math.hypot(*eq.at[p]) < 1e-12 for p in moving)
                or any(moving.intersection(a) for a in sketch["arcs"])
                or any(moving.intersection(line) for i, line in enumerate(sketch["lines"])
                       if i not in sketch["construction"])
                or any(c in moving for c, _r in sketch["circles"])):
            return None
        if any(r and moving.intersection(r[:2]) for r in eq.rounds):
            return None
        if any(r and r[2] and moving.intersection(r[:2]) for r in eq.lines):
            return None

        def touches(handles):
            for kind, h in handles:
                try:
                    k, obj = eq.names(kind, h)
                except Unknown:
                    continue  # An unrelated missing record is never used as an equation.
                if k == POINTS and obj in moving or k in (LINES, ROUNDS) and moving.intersection(obj[:2]):
                    return True
            return False

        for kind, groups in sketch["relations"]:
            for group in groups:
                if touches(group):
                    if kind == 17:
                        return None
                    eq.relation(kind, group)
        for other, cls, value, handles in sketch["dims"]:
            if other != name and touches(handles):
                eq.dimension(cls, value, handles)
        at = len(eq.rows)
        eq.dimension(dim[1], dim[2], dim[3])
        if len(eq.rows) != at + 1 or any(abs(f(*(eq.at[p] for p in pts))) > HOLDS for pts, f, _ in eq.rows):
            return None
        fixed = set(eq.at) - moving
        step = max(abs(dim[2]) * change, 0.00005)
        if any(_solves(eq, fixed, at, s) for s in (step, -step)):
            return ends
    except (Unknown, KeyError, IndexError, TypeError, ValueError, StopIteration):
        pass
    return None


def internal_circle(sketch, name, feature):
    """Find an inner circle whose two adjacent regions the source selected.

    Its diameter or radius can change while their union stays the same. Require
    concentric circles, a clear annulus, and explicit selections on both sides.
    """
    if any(sketch.get(k) for k in ("splines", "ellipses", "conics", "spatial_lines", "problems", "dropped", "texts")):
        return None
    try:
        dim, = (d for d in sketch["dims"] if d[0] == name)
        if dim[1] != "sgCircleDim" or len(dim[3]) != 1 or dim[3][0][0] != ROUNDS:
            return None
        curve_of = {(kind, h): cid for kind, h, cid in sketch["curve_of"]}
        inner = curve_of.get(("arc", dim[3][0][1]))
        if not inner or not inner.startswith("c"):
            return None
        circles = {f"c{i + 1}": (c, r) for i, (c, r) in enumerate(sketch["circles"])
                   if i not in sketch["construction_circles"]}
        center, radius = circles[inner]
        at = {p[0]: p[1:3] for p in sketch["points"]}
        if radius <= HOLDS or min(abs(abs(dim[2]) - radius), abs(abs(dim[2]) - 2 * radius)) > HOLDS:
            return None
        outer = [(r, cid) for cid, (c, r) in circles.items() if cid != inner and c == center and r > radius + HOLDS]
        if not outer:
            return None
        r, outer = min(outer)

        def line_distance(a, b):
            a, b, c = at[a], at[b], at[center]
            v = [b[i] - a[i] for i in (0, 1)]
            vv = sum(x * x for x in v)
            t = max(0, min(1, sum((c[i] - a[i]) * v[i] for i in (0, 1)) / vv)) if vv else 0
            return math.dist(c, [a[i] + t * v[i] for i in (0, 1)])

        # Other drawn curves must stay outside the enclosing disk. Full-circle
        # bounds on arcs are conservative and avoid guessing about their trims.
        if any(abs(math.dist(at[c], at[center]) - rr) < r - HOLDS
               for cid, (c, rr) in circles.items() if cid not in (inner, outer)):
            return None
        if any(line_distance(a, b) < r - HOLDS for i, (a, b) in enumerate(sketch["lines"])
               if i not in sketch["construction"]):
            return None
        if any(abs(math.dist(at[c], at[center]) - math.dist(at[c], at[a])) < r - HOLDS
               for i, (a, _b, c) in enumerate(sketch["arcs"]) if i not in sketch["arc_construction"]):
            return None
        regions = feature.get("regions") or feature.get("edge_regions") or []
        inside = [[[inner, "inside"]], [[outer, "inside"]]]
        if any(region not in regions for region in inside):
            return None
        if any(region not in inside and [outer, "outside"] not in region for region in regions):
            return None
        return inner, outer
    except (KeyError, IndexError, TypeError, ValueError, StopIteration):
        return None


def shapes_nothing(sketch, name, change=0.01):
    """Whether dimension `name` can change by that share, up or down, while every relation and the other
    dimensions settle the sketch's whole profile."""
    try:
        held, circles = profile(sketch)
        if not held and not circles:
            return False        # the sketch only places points, and any of them may be a hole
        eq = relation_equations(sketch)
        fixed = {p for p, at in eq.at.items() if math.hypot(*at) < 1e-12}
        for a, b, edge, _axis in (ln for ln in eq.lines if ln):
            fixed |= {a, b} if edge else set()
        for c, q, edge in (r for r in eq.rounds if r):
            fixed |= {c, q} if edge else set()
        if any(sketch.get(k) for k in ("ellipses", "conics", "splines", "spatial_lines", "counts", "problems")):
            return False
        for kind, groups in sketch["relations"]:
            for group in groups:
                eq.relation(kind, group)
                if kind == 17:
                    for h in group:
                        got = eq.names(*h)[1]
                        fixed |= {got} if isinstance(got, int) else set(got[:2])
        for a, c, middle in sketch["arcs"]:
            eq.add((middle, a, c), lambda m, a, c: math.dist(m, a) - math.dist(m, c))
        rings = []
        for c, r in circles:        # the circle's own record has a point on it, which holds its size
            rings.append(next((k[0], k[1]) for k in eq.rounds if k and k[0] == c and abs(math.dist(eq.at[c], eq.at[k[1]]) - r) < HOLDS))
        held = set(held) | {c for c, _r in circles}
        mine = None
        for dim, cls, value, handles in sketch["dims"]:
            eq.dimension(cls, value, handles)
            if dim == name:
                mine = len(eq.rows) - 1, abs(value) * change
    except (Unknown, KeyError, IndexError, TypeError, ValueError, StopIteration):
        return False
    if mine is None or any(p not in eq.at for points, _f, _m in eq.rows for p in points) \
            or any(abs(f(*(eq.at[p] for p in points))) > HOLDS for points, f, _m in eq.rows):
        return False
    if not settled(eq, fixed, mine[0], held, rings):
        return False
    for ring in rings:
        eq.add(ring, lambda c, q, r=math.dist(*(eq.at[p] for p in ring)): math.dist(c, q) - r)
    return any(_solves(eq, fixed | set(held), mine[0], step) for step in (mine[1], -mine[1]))


def slopes(points, f, at, fixed):
    """How `f` changes with each coordinate that is not fixed."""
    here, slope = [at[p] for p in points], {}
    for n, p in enumerate(points):
        if p in fixed:
            continue
        for axis in (0, 1):
            h = 1e-7
            moved = [tuple(v + s * h if i == axis else v for i, v in enumerate(here[n])) for s in (1, -1)]
            d = (f(*here[:n], moved[0], *here[n + 1:]) - f(*here[:n], moved[1], *here[n + 1:])) / (2 * h)
            if abs(d) > 1e-9:
                slope[p, axis] = slope.get((p, axis), 0.0) + d
    return slope


def settled(eq, fixed, dim, held, rings):
    """Whether the equations without row `dim` leave none of the points `held` free to move, nor the
    radius of any of `rings`, each a centre and a point on the circle."""
    rows, done = [slopes(points, f, eq.at, fixed) for n, (points, f, _m) in enumerate(eq.rows) if n != dim], {}

    def without(r, pivot, row):
        k = r.get(pivot)
        new = {key: r.get(key, 0.0) - k * row.get(key, 0.0) for key in {**r, **row} if key != pivot} if k else r
        return {key: v for key, v in new.items() if abs(v) > 1e-9}
    while rows:
        row = rows.pop(max(range(len(rows)), key=lambda i: max(map(abs, rows[i].values()), default=0.0)))
        pivot = max(row, key=lambda k: abs(row[k]), default=None)
        if pivot is None or abs(row[pivot]) < 1e-6:
            break
        row = {k: v / row[pivot] for k, v in row.items() if k != pivot}
        rows, done = [without(r, pivot, row) for r in rows], {p: without(r, pivot, row) for p, r in done.items()}
        done[pivot] = row
    asked = [{(p, axis): 1.0} for p in held if p not in fixed for axis in (0, 1)]
    asked += [slopes(ring, math.dist, eq.at, fixed) for ring in rings]
    for want in asked:
        for pivot, row in done.items():
            want = without(want, pivot, row)
        if any(abs(v) > 1e-6 for v in want.values()):
            return False
    return True


def _solves(eq, fixed, dim, step):
    at = dict(eq.at)
    # as exact as the file has them: what each is off now stays allowed
    allowed = [f(*(at[p] for p in points)) for points, f, _m in eq.rows]
    allowed[dim] += step
    for _round in range(12):
        rows, wanted = [], []
        for (points, f, _m), rest in zip(eq.rows, allowed):
            now = f(*(at[p] for p in points))
            slope = slopes(points, f, at, fixed)
            rows.append(slope)
            wanted.append(rest - now)
        if max(map(abs, wanted), default=0.0) < SOLVED * 1e3:
            return True
        x = solve(rows, wanted)
        if x is None or max(map(abs, x.values()), default=0.0) > 0.1:
            return False
        for (p, axis), d in x.items():
            at[p] = tuple(v + d if i == axis else v for i, v in enumerate(at[p]))
    return False
