"""A round or chamfer SolidCraft can't build: the tree is kept with that feature suppressed, but
only where nothing else tells the rebuild from the part's own solid (Rust: `left_out.rs`).

The two solids are cut from each other both ways. Every piece left over has to lie at the
feature's edges, and all of them together have to be no more than such a round can add or take,
so a hole, slot or boss that is missing or elsewhere still rejects the rebuild."""
from __future__ import annotations

import math
import re

SHAPE_REL = 1e-5   # as verify.SHAPE_REL
# How much smaller (mm) a fillet is made that is exactly as wide as a round or bore beside its
# edge. SolidCraft builds none at the very radius (the ball's centre stays put there) and none
# 0.00001 mm smaller; at 0.0001 mm it builds from radius 0.2 to 400 mm (0.68.0 and 0.69.1).
EASE_MM = "0.0001"
# How many rounds and chamfers a tree may leave out.
MAX_LEFT_OUT = 3


def refusal(message: str) -> bool:
    """Whether SolidCraft's error says it can't build a round, rather than that its edges are wrong."""
    return "not supported yet" in message or message.startswith("SMLib ")


def as_wide_as_a_face(errors) -> bool:
    """Whether SolidCraft refused a fillet only because it is as wide as a face beside its edge."""
    return bool(errors) and all("not supported yet" in m and "as wide as a face" in m for m in errors)


def whole_edge_at(message: str):
    """Where the edge is that SolidCraft says a round takes the whole of."""
    m = re.search(r"at the edge at \(([^)]*)\): its corners take the whole of the edge", message)
    if not m:
        return None
    try:
        v = [float(x) for x in m.group(1).split(",")]
    except ValueError:
        return None
    return v if len(v) == 3 else None


def _point(v):
    if not isinstance(v, (list, tuple)) or len(v) != 3 or any(isinstance(x, bool) or not isinstance(x, (int, float)) for x in v):
        return None
    return [float(x) for x in v]


def edge_box(edge: dict):
    """A box round an edge (`model.edges`: its start, middle, end and length): exact for a
    straight one and for an open arc, a little wide for any other."""
    s, m, e, length = _point(edge.get("start")), _point(edge.get("mid")), _point(edge.get("end")), edge.get("length")
    if s is None or m is None or e is None or not isinstance(length, (int, float)):
        return None

    def around(c, half):
        return [c[k] - half[k] for k in range(3)] + [c[k] + half[k] for k in range(3)]
    if abs(math.dist(s, e) - length) <= 1e-6 * max(length, 1.0):
        return [min(s[k], e[k]) for k in range(3)] + [max(s[k], e[k]) for k in range(3)]
    if math.dist(s, e) <= 1e-6 * max(length, 1.0):
        # closed: a circle has its middle across from its start; its plane isn't given
        r = math.dist(s, m) / 2
        if abs(2 * math.pi * r - length) <= 1e-4 * length:
            return around([(s[k] + m[k]) / 2 for k in range(3)], [r] * 3)
        return around(s, [length / 2] * 3)
    # the circle through the three points, where the edge is as long as its arc
    def cross(a, b):
        return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]

    def dot(a, b):
        return sum(x * y for x, y in zip(a, b))
    u, v = [m[k] - s[k] for k in range(3)], [e[k] - s[k] for k in range(3)]
    n = cross(u, v)
    nn = dot(n, n)
    if nn > 1e-18:
        a, b = cross(v, n), cross(n, u)
        c = [s[k] + (dot(u, u) * a[k] + dot(v, v) * b[k]) / (2 * nn) for k in range(3)]
        r = math.dist(c, s)
        half = 2 * math.asin(min(max(math.dist(s, m) / (2 * r), 0.0), 1.0))
        if abs(2 * half * r - length) <= 1e-4 * length:
            return around(c, [r * math.sqrt(max(1 - n[k] * n[k] / nn, 0.0)) for k in range(3)])
    return around(m, [length / 2] * 3)


def whole(edges, size) -> tuple:
    """What a round or chamfer left out whole may tell two solids apart by: its edges
    (`model.edges`), its size and how much a millimetre of edge can make at most (mm3). A fillet
    takes 0.21 of the square on its radius off a square corner, a chamfer half of it."""
    return edges, size, 0.55 * size * size


def smaller(edges, size, less) -> tuple:
    """The same of one made `less` smaller than it is."""
    return edges, size, 0.55 * (size * size - (size - less) ** 2)


def most(rounds) -> float:
    """The most these rounds can change a volume by (mm3), as `explains` allows."""
    return sum(e["length"] * per_mm for edges, _size, per_mm in rounds for e in edges)


def compare_less(size: float) -> float:
    """How much smaller an eased fillet is made to be compared: cutting two solids from each other
    that are 0.0001 mm apart fails in SolidCraft."""
    return min(max(0.002 * size, 0.01), 0.5 * size)


def explains(pieces, rounds, volume) -> bool:
    """Whether the pieces two solids leave of each other (each its volume and box) are what these
    rounds make, and nothing else. `volume`: the part's own."""
    if not rounds or not volume or not math.isfinite(volume) or volume <= 0:
        return False
    runs, most = [], 0.0
    for edges, size, per_mm in rounds:
        if not edges or not size or not math.isfinite(size) or size <= 0 or not math.isfinite(per_mm):
            return False
        own = []   # edges that meet make one round: the box round each such run
        for e in edges:
            b = edge_box(e)
            if b is None:
                return False
            s, m, t = (_point(e[k]) for k in ("start", "mid", "end"))
            most += e["length"] * per_mm
            points, apart = [s, m, t], []
            for r in own:
                if any(math.dist(p, q) < 1e-3 for p in r[0] for q in (s, t)):
                    points += r[0]
                    b = [min(b[k], r[1][k]) for k in range(3)] + [max(b[k], r[1][k]) for k in range(3, 6)]
                else:
                    apart.append(r)
            own = apart + [(points, b)]
        # (a round reaches further than its radius from an edge sharper than square)
        runs += [(points, b, 2.0 * size) for points, b in own]
    tolerance = SHAPE_REL * max(volume, 1.0)
    there = elsewhere = 0.0
    for v, b in pieces:
        if not math.isfinite(v) or not all(math.isfinite(x) for x in b):
            return False
        fits = any(all(b[k] >= r[k] - reach and b[k + 3] <= r[k + 3] + reach for k in range(3))
                   and any(all(b[k] - reach <= p[k] <= b[k + 3] + reach for k in range(3)) for p in points)
                   for points, r, reach in runs)
        if fits:
            there += abs(v)
        else:
            elsewhere += abs(v)
    return elsewhere <= tolerance and there <= most + tolerance
