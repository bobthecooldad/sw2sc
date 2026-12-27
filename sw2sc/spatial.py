"""Read unambiguous straight segments of a SolidWorks 3D sketch from point handles.

The sketch's point records carry the line handle and its curve number.  Each
line must occur at exactly two distinct model-space points. Arc and other handles
remain unresolved, and the caller keeps the sketch marked partial.
"""
from __future__ import annotations

import itertools
import math
import re
import struct
from dataclasses import dataclass, field

_POINT = re.compile(rb"\xff\xff[\x07\x1f]\x00")
_ONE = struct.pack("<d", 1.0)


def _line_flags(b: bytes, start: int, end: int, line_pairs: set) -> dict:
    """Match segment construction flags to their recorded model-space endpoints.

    Point-handle ids and segment ids have separate numbering. Keep an endpoint
    pair only when its segment records agree on the flag.
    """
    points, segments, by_id = [], [], {}
    for m in _POINT.finditer(b, max(0, start), end):
        h = m.start()
        if h < 4 or h + 35 > end or b[h + 13:h + 17] != b"\0\0\x80\xbf" or b[h + 33:h + 35] != b"\x80\xbf":
            continue
        j = b.find(b"\xf0\x3f", h, min(end, h + 80)) - 6
        if j < h or b[j:j + 8] != _ONE:
            continue
        t = j + (16 if j + 16 <= end and b[j + 8:j + 16] == bytes(8) else 8)
        if t + 2 <= end and b[t:t + 2] == b"\x0e\0":
            p = struct.unpack_from("<3d", b, t + 2) if t + 26 <= end else None
            p = p if p and all(math.isfinite(v) and abs(v) < 10 for v in p) else None
            points.append(p)
            pid = struct.unpack_from("<I", b, h - 4)[0]
            if pid <= 0xffff:
                # A repeated id with different coordinates cannot identify a point.
                by_id[pid] = p if pid not in by_id or by_id[pid] == p else None
        elif t + 32 <= end:
            a, c, flag = struct.unpack_from("<3H", b, t)
            if flag in (0, 1) and b[t + 28:t + 32] == b"\xff\xff\x1f\0":
                segments.append((a, c, flag))
    def flags_for(resolve):
        flags = {}
        for a, c, flag in segments:
            pa, pc = resolve(a), resolve(c)
            if pa is None or pc is None or pa == pc:
                continue
            key = tuple(sorted((pa, pc)))
            flags.setdefault(key, set()).add(flag)
        return flags

    positions = flags_for(lambda i: points[i] if i < len(points) else None)
    ids = flags_for(lambda i: by_id.get(i + 1))
    # Some streams number segment endpoints by point id, others by record
    # position. Switch only when at least two normal segments corroborate
    # complete line handles and the id interpretation has more support.
    score = lambda flags: sum(flags.get(pair) == {1} for pair in line_pairs)  # noqa: E731
    if score(ids) >= 2 and score(ids) > score(positions):
        # Preserve positional evidence for lines absent from the selected id
        # mapping. An explicit id flag takes precedence, including conflicts.
        positions.update(ids)
    return positions


def read_spatial_lines(b: bytes, start: int, end: int, tags: dict) -> list:
    """Return (curve id, start, end) in metres for each complete line handle."""
    end = min(end, len(b))
    groups, bad = {}, set()
    for m in _POINT.finditer(b, max(0, start), end):
        h = m.start()
        if h < 4 or h + 35 > end or b[h + 13:h + 17] != b"\0\0\x80\xbf" or b[h + 33:h + 35] != b"\x80\xbf":
            continue
        pid = struct.unpack_from("<I", b, h - 4)[0]
        if pid > 0xffff:
            continue
        j = b.find(b"\xf0\x3f", h, min(end, h + 80)) - 6
        if j < h or b[j:j + 8] != _ONE:
            continue
        k = j + (18 if b[j + 8:j + 16] == bytes(8) else 10)
        if k + 28 > end:
            continue
        xyz = struct.unpack_from("<3d", b, k)
        kind = struct.unpack_from("<H", b, k + 24)[0]
        if not all(math.isfinite(v) and abs(v) < 10 for v in xyz):
            continue
        x = k + 28
        handles = []
        complete = False
        for _ in range(16):
            if x + 10 > end:
                break
            if b[x:x + 2] == b"\xff\xff":
                size = struct.unpack_from("<H", b, x + 4)[0]
                if x + 6 + size > end:
                    break
                name = b[x + 6:x + 6 + size].decode("latin1")
                x += 6 + size
            else:
                tag = struct.unpack_from("<H", b, x)[0]
                if not tag & 0x8000 or tag == 0xffff:
                    complete = True
                    break
                name = tags.get(tag)
                x += 2
            if x + 10 > end or b[x + 2:x + 6] != b"\xff" * 4:
                break
            cid = struct.unpack_from("<H", b, x)[0]
            x += 10
            if name == "sgLineHandle":
                handles.append(cid)
        # A damaged point cannot invalidate independently corroborated segments.
        # Any line named before the damage remains unresolved.
        for cid in handles:
            if not complete or kind not in (0, 1, 8):
                bad.add(cid)
            else:
                pts = groups.setdefault(cid, [])
                if xyz not in pts:
                    pts.append(xyz)
    pairs = {tuple(sorted(ps)) for cid, ps in groups.items()
             if cid not in bad and len(ps) == 2 and math.dist(*ps) >= 1e-9}
    flags = _line_flags(b, start, end, pairs)
    return [(cid, *groups[cid]) for cid in sorted(groups)
            if cid not in bad and len(groups[cid]) == 2 and math.dist(*groups[cid]) >= 1e-9
            and flags.get(tuple(sorted(groups[cid]))) == {1}]


# --- a whole 3D sketch ------------------------------------------------------------------------
_HEADER = re.compile(rb"\xff\xff[\x07\x1f]\x00")
_MINUS_ONE = struct.pack("<d", -1.0)
_NO_ID = 0xffffffff
_RELATION = re.compile(rb"([\x00-\xff])\x00\x00\x00\x02\x00\x00\x00(?:\x00\x00){1,2}\xfe\xff\x00\x00", re.S)
_AXIS_RELATIONS = {64: 0, 65: 1, 50: 2}   # a line along the model's X, Y or Z
_ROLES = ("point", "line", "arc", "plane")
_ROLE_OF = {"sgPointHandle": "point", "sgLineHandle": "line", "sgArcHandle": "arc", "sg3DPlaneHandle": "plane"}
_FIT = 1e-9   # metres


@dataclass
class SpatialPoint:
    id: int            # the record's id, or _NO_ID for a point SolidWorks keeps for itself
    kind: int          # 1 a sketch point, 0 a curve's end, 8 a point of referenced geometry
    shared: bool       # its header says another entity or relation uses it
    xyz: tuple         # metres, model space
    handles: list      # (class tag, curve number) of the curves it lies on


@dataclass
class SpatialCurve:
    id: int
    a: int             # its ends (and an arc's centre), as positions among the point records
    c: int
    centre: "int | None"
    construction: bool
    external: bool     # geometry of the model the sketch refers to, not drawn in it


@dataclass
class SpatialPlane:
    origin: tuple
    x: tuple
    y: tuple


@dataclass
class SpatialSketch:
    points: list = field(default_factory=list)
    lines: list = field(default_factory=list)
    arcs: list = field(default_factory=list)
    planes: list = field(default_factory=list)
    relations: list = field(default_factory=list)   # (type, [(role, position), ...]) that hold
    dims: list = field(default_factory=list)        # (name, value, [(role, position), ...]) that hold
    straight: set = field(default_factory=set)      # positions of the lines known to be straight
    unread: list = field(default_factory=list)      # names of dimensions whose operands don't measure their value


def _sub(a, b):
    return tuple(p - q for p, q in zip(a, b))


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def _norm(a):
    return math.sqrt(_dot(a, a))


def _raw_handle(b: bytes, k: int, end: int):
    """The handle at k, `<class tag or new class> <u16 number> FF FF FF FF 00 00 00 00`, as
    (tag or class name, number, the byte after it), or None."""
    if k + 12 > end:
        return None
    if b[k:k + 2] == b"\xff\xff":
        size = struct.unpack_from("<H", b, k + 4)[0]
        if not 0 < size < 64 or k + 6 + size + 10 > end:
            return None
        tag = b[k + 6:k + 6 + size].decode("latin1")
        if not tag.isalnum():
            return None
        k += 6 + size
    else:
        tag = struct.unpack_from("<H", b, k)[0]
        if not tag & 0x8000:
            return None
        k += 2
    if b[k + 2:k + 6] != b"\xff" * 4 or b[k + 6:k + 10] != bytes(4):
        return None
    return tag, struct.unpack_from("<H", b, k)[0], k + 10


def _handles_at(b: bytes, k: int, end: int) -> list:
    out = []
    while len(out) < 16:
        got = _raw_handle(b, k, end)
        if got is None:
            break
        out.append(got[:2])
        k = got[2]
    return out


def _entity_records(b: bytes, s: int, e: int) -> SpatialSketch:
    """The sketch's points, lines, arcs and reference planes, each kind in record order. That
    order is the number the sketch's handles use. An entity's body follows the double 1.0 (from
    2018, then 8 zero bytes); a reference to the model (an edge, a face, a plane) keeps the
    reference and its name before it."""
    out = SpatialSketch()
    heads = [m.start() for m in _HEADER.finditer(b, max(4, s), e)
             if b[m.start() + 13:m.start() + 17] == b"\0\0\x80\xbf"]
    for n, h in enumerate(heads):
        end = min(heads[n + 1] - 4 if n + 1 < len(heads) else e, h + 1200)
        eid = struct.unpack_from("<I", b, h - 4)[0]
        external = h + 37 <= end and b[h + 33:h + 35] == b"\x80\xbf" and b[h + 35:h + 37] != b"\0\0"
        j = b.find(_ONE, h + 17, end)
        while j >= 0:
            t = j + (16 if b[j + 8:j + 16] == bytes(8) else 8)
            if t + 16 <= end and b[t + 8:t + 16] == _MINUS_ONE:
                a, c, flag = struct.unpack_from("<3H", b, t)
                if flag in (0, 1):
                    arc = t + 30 <= end and b[t + 16:t + 20] == b"\1\0\0\0" and b[t + 26:t + 30] == b"\xfe\xff\xff\xff"
                    centre = struct.unpack_from("<H", b, t + 20)[0] if arc else None
                    (out.arcs if arc else out.lines).append(SpatialCurve(eid, a, c, centre, flag == 0, external))
                    break
            if t + 28 <= end and b[t:t + 2] == b"\x0e\0":
                p = struct.unpack_from("<3d", b, t + 2)
                if all(math.isfinite(v) and abs(v) < 10 for v in p):
                    kind = struct.unpack_from("<H", b, t + 26)[0]
                    out.points.append(SpatialPoint(eid, kind, b[h + 25:h + 27] == b"\2\0", p, _handles_at(b, t + 30, end)))
                    break
            if t + 72 <= end:
                v = struct.unpack_from("<9d", b, t)
                o, x, y = v[:3], v[3:6], v[6:9]
                if (all(math.isfinite(w) and abs(w) < 1e3 for w in v) and abs(_norm(x) - 1) < 1e-9
                        and abs(_norm(y) - 1) < 1e-9 and abs(_dot(x, y)) < 1e-9):
                    out.planes.append(SpatialPlane(o, x, y))
                    break
            j = b.find(_ONE, j + 1, end)
    return out


def _entity(sk: SpatialSketch, role: str, n: int):
    """An operand's geometry: a point; a line's ends; a plane's origin and normal; an arc's
    centre and radius. None where the number names no complete entity."""
    def at(i):
        return sk.points[i].xyz if 0 <= i < len(sk.points) else None

    if role == "point":
        return at(n)
    if role == "plane":
        p = sk.planes[n] if n < len(sk.planes) else None
        return (p.origin, _cross(p.x, p.y)) if p else None
    curves = sk.lines if role == "line" else sk.arcs
    if n >= len(curves):
        return None
    c = curves[n]
    a, d = at(c.a), at(c.c)
    if a is None or d is None:
        return None
    if role == "line":
        return (a, d) if math.dist(a, d) > _FIT else None
    o = at(c.centre)
    return (o, math.dist(o, a)) if o is not None and abs(math.dist(o, a) - math.dist(o, d)) < _FIT else None


def _apart(role: str, g, p) -> float:
    """How far a point is from an operand (a line and a plane unbounded)."""
    if role == "point":
        return math.dist(g, p)
    if role == "line":
        u = _sub(g[1], g[0])
        return _norm(_cross(_sub(p, g[0]), u)) / _norm(u)
    if role == "plane":
        return abs(_dot(_sub(p, g[0]), g[1]))
    return abs(math.dist(g[0], p) - g[1])


def _relation_holds(sk: SpatialSketch, kind: int, ops: list) -> bool:
    if len(set(ops)) < len(ops):
        return False   # an entity is not related to itself
    geom = [(role, _entity(sk, role, n)) for role, n in ops]
    if any(g is None for _r, g in geom):
        return False
    points = [g for r, g in geom if r == "point"]
    others = [(r, g) for r, g in geom if r != "point"]
    if kind in _AXIS_RELATIONS:
        if len(geom) != 1 or geom[0][0] != "line":
            return False
        u = _sub(geom[0][1][1], geom[0][1][0])
        return all(abs(u[i]) < _FIT for i in range(3) if i != _AXIS_RELATIONS[kind])
    if kind == 9 and len(geom) == 2 and points:
        p = points[-1]
        r, g = others[0] if others else geom[0]
        return _apart(r, g, p) < _FIT
    if kind == 10 and len(geom) == 2 and len(points) == 1 and others[0][0] == "arc":
        return math.dist(others[0][1][0], points[0]) < _FIT
    if kind == 13 and len(geom) == 3 and len(points) == 1 and all(r != "plane" for r, _g in others):
        return all(_apart(r, g, points[0]) < _FIT for r, g in others)
    return False


def _dimension_holds(sk: SpatialSketch, value: float, ops: list) -> bool:
    if len(set(ops)) < len(ops):
        return False
    geom = [(role, _entity(sk, role, n)) for role, n in ops]
    if any(g is None for _r, g in geom):
        return False
    points = [g for r, g in geom if r == "point"]
    others = [(r, g) for r, g in geom if r != "point"]
    if len(geom) == 1 and geom[0][0] == "line":
        return abs(math.dist(*geom[0][1]) - value) < _FIT
    if len(geom) != 2:
        return False
    if points:
        r, g = others[0] if others else geom[0]
        return r != "arc" and abs(_apart(r, g, points[-1]) - value) < _FIT
    if [r for r, _g in others] == ["line", "line"]:
        (_r1, g), (_r2, k) = others
        u, v = _sub(g[1], g[0]), _sub(k[1], k[0])
        return _norm(_cross(u, v)) < _FIT * _norm(u) and abs(_apart("line", g, k[0]) - value) < _FIT
    return False


def _handle_roles(sk: SpatialSketch, tags: dict, relations: list, dims: list, learned: dict) -> dict:
    """What each handle class tag names. The class numbering can drift, so a tag's declared
    class is not enough: the roles kept are those under which most of the sketch's own relations,
    dimensions and curve ends agree with its geometry. A class has one tag, so no two tags share
    a role. A tag the evidence leaves open takes the role an earlier sketch of the file settled
    (`learned`), then its declared class, where that is among the best; else it stays unread."""
    ends = [(i, tag, n) for i, p in enumerate(sk.points) for tag, n in p.handles]
    seen = list(dict.fromkeys([t for _i, t, _n in ends] + [t for _k, ops in relations for t, _n in ops]
                              + [t for _nm, _v, ops in dims for t, _n in ops]))
    fixed = {t: _ROLE_OF.get(t) for t in seen if isinstance(t, str)}
    free = [t for t in seen if not isinstance(t, str)]
    if not free or len(free) > 5:
        return {**fixed, **{t: _ROLE_OF.get(tags.get(t)) for t in free}}

    def score(roles):
        n = 0
        for i, tag, k in ends:
            curves = {"line": sk.lines, "arc": sk.arcs}.get(roles[tag], [])
            n += k < len(curves) and i in (curves[k].a, curves[k].c)
        for kind, ops in relations:
            n += all(roles[t] for t, _k in ops) and _relation_holds(sk, kind, [(roles[t], k) for t, k in ops])
        for _nm, value, ops in dims:
            n += all(roles[t] for t, _k in ops) and _dimension_holds(sk, value, [(roles[t], k) for t, k in ops])
        return n

    best, top = [], 0
    for choice in itertools.product((*_ROLES, None), repeat=len(free)):
        used = [r for r in choice if r]
        if len(set(used)) < len(used):
            continue
        roles = {**fixed, **dict(zip(free, choice))}
        n = score(roles)
        if n > top:
            best, top = [roles], n
        elif n == top and n:
            best.append(roles)
    out = dict(fixed)
    for t in free:
        found = {r[t] for r in best}
        if len(found) == 1:
            out[t] = found.pop()
            if out[t]:
                learned[t] = out[t]
            continue
        out[t] = next((r for r in (learned.get(t), _ROLE_OF.get(tags.get(t))) if r and r in found), None)
    return out


def read_spatial_sketch(b: bytes, s: int, e: int, tags: dict, learned: dict | None = None) -> SpatialSketch:
    """A 3D sketch's entities, and the relations and dimensions that its geometry confirms.
    `learned` carries the handle tags' roles from one sketch of the file to the next."""
    from .sketchread import _param_value, _parameter_records
    e = min(e, len(b))
    sk = _entity_records(b, s, e)
    if not sk.points:
        return sk
    relations = []
    for m in _RELATION.finditer(b, s, e):
        ops = _handles_at(b, m.end(), e)
        if ops:
            relations.append((m.group(1)[0], ops))
    # a dimension's parameter is written again at each change: the last value is the current one,
    # and the last record with handles names what it measures
    params = _parameter_records(b, s, e)
    current = {}
    for n, (j, name) in enumerate(params):
        end = min(params[n + 1][0] if n + 1 < len(params) else e, j + 160)
        value = _param_value(b, j)
        ops = next((x for x in (_handles_at(b, k, end) for k in range(j + 4, max(j + 4, end - 11))) if x), [])
        if value is not None and b[j - 1] & 0x80:
            current[name] = (abs(value), ops or current.get(name, (0, []))[1])
    dims = [(name, value, ops) for name, (value, ops) in current.items() if ops]
    learned = {} if learned is None else learned
    roles = _handle_roles(sk, tags, relations, dims, learned)

    def named(ops):
        return [(roles.get(t), n) for t, n in ops]

    sk.relations = [(kind, named(ops)) for kind, ops in relations
                    if all(r for r, _n in named(ops)) and _relation_holds(sk, kind, named(ops))]
    # A curve of a kind not read can look like a line's record. A line is one whose ends both name
    # it by a tag that is the line class, or that a relation or dimension only a straight line
    # can meet has used.
    straight = learned.setdefault("straight", set())
    straight |= {t for t in roles if tags.get(t) == "sgLineHandle" or t == "sgLineHandle"}
    for kind, ops in relations:
        if kind in _AXIS_RELATIONS and _relation_holds(sk, kind, named(ops)):
            straight.add(ops[0][0])
    for _name, value, ops in dims:
        if [r for r, _n in named(ops)] == ["line", "line"] and _dimension_holds(sk, value, named(ops)):
            straight |= {t for t, _n in ops}
    sk.straight = {k for k, c in enumerate(sk.lines) if _entity(sk, "line", k)
                   and all(any(t in straight and roles.get(t) == "line" and n == k for t, n in sk.points[i].handles)
                           for i in (c.a, c.c))}
    sk.unread = [name for name, (_value, ops) in current.items() if not ops]
    for name, value, ops in dims:
        if all(r for r, _n in named(ops)) and _dimension_holds(sk, value, named(ops)):
            sk.dims.append((name, value, named(ops)))
        else:
            sk.unread.append(name)
    return sk


def is_spatial(b: bytes, s: int, e: int) -> bool:
    """Whether a sketch's records are a 3D sketch's: its points hold x, y, z (`0E 00`), and none
    is a point of a plane sketch (`1E 00`)."""
    e = min(e, len(b))
    return (any(p.id != _NO_ID for p in _entity_records(b, s, e).points)
            and b.find(b"\xf0\x3f\x1e\x00", s, e) < 0 and b.find(b"\xf0\x3f" + bytes(8) + b"\x1e\x00", s, e) < 0)


def hole_placement(name: str, offset: int, sk3: SpatialSketch, frame=None):
    """A Hole Wizard's 3D placement sketch as a sketch on the plane its points are held on.

    SolidCraft drills at the points of a plane sketch. The plane is the recorded one all the hole
    points lie on (a face or a plane of the model), its origin the foot of the model's origin, so
    a dimension to a model plane through that origin is one from the sketch's origin. The lines
    drawn to place the points, and the model edges dimensions are taken from, are construction
    lines. None where the points or their plane aren't recorded. `frame`: the plane's x and y axes
    and a point on it, where something else records them; the points must lie on it."""
    from .features import Sketch
    real = [i for i, p in enumerate(sk3.points) if p.id != _NO_ID]
    drill = [i for i in real if sk3.points[i].kind == 1]
    if not drill:
        return None
    held = [] if frame else [{n for kind, ops in sk3.relations if kind == 9 and ("point", i) in ops for r, n in ops if r == "plane"}
            for i in drill]
    if frame:
        x, y, origin = frame
    else:
        common = sorted(set.intersection(*held))
        if not common:
            return None
        pl = sk3.planes[common[0]]
        x, y, origin = pl.x, pl.y, pl.origin
    n = _cross(x, y)
    d = _dot(origin, n)
    o = (n[0] * d, n[1] * d, n[2] * d)
    flat = lambda p: (_dot(_sub(p, o), x), _dot(_sub(p, o), y))  # noqa: E731
    on = lambda i: abs(_dot(_sub(sk3.points[i].xyz, o), n)) < (1e-7 if frame else _FIT)  # noqa: E731
    if frame and not all(on(i) for i in drill):
        return None

    # the model's edges only where a dimension or relation is taken from them
    named = {k for _kind, ops in sk3.relations for r, k in ops if r == "line"}
    named |= {k for _nm, _v, ops in sk3.dims for r, k in ops if r == "line"}
    keep = [k for k, c in enumerate(sk3.lines) if (k in named if c.external else c.id != _NO_ID)
            and _entity(sk3, "line", k) and on(c.a) and on(c.c)]
    ends = {i for k in keep for i in (sk3.lines[k].a, sk3.lines[k].c)}

    # a referenced point that something else in the sketch uses may be a hole's too: a second choice
    at = [sk3.points[i].xyz for i in drill]
    extra = [i for i in real if sk3.points[i].kind == 8 and sk3.points[i].shared and i not in ends and on(i)
             and all(math.dist(sk3.points[i].xyz, p) >= _FIT for p in at)]
    sk = Sketch(name, offset)
    sk.points[1], sk.point_flags[1] = (0.0, 0.0), 0
    for i in sorted({*drill, *extra, *ends}):
        sk.points[i + 2] = flat(sk3.points[i].xyz)
        sk.point_flags[i + 2] = 2 if i in drill else 1 if i in extra else 0
    sk.placed_points = [i + 2 for i in drill]
    for k in keep:
        c = sk3.lines[k]
        sk.lines.append((c.a + 2, c.c + 2))
        sk.curve_of[("line", k)] = f"l{len(sk.lines)}"
        if c.construction or c.external:
            sk.construction.add(len(sk.lines) - 1)
        if c.external:
            sk.fixed_points |= {c.a + 2, c.c + 2}

    def has(role, i):
        return i + 2 in sk.points if role == "point" else role == "line" and i in keep

    for kind, ops in sk3.relations:
        if not all(has(r, i) for r, i in ops):
            continue
        if kind in _AXIS_RELATIONS:
            a, c = sk.lines[keep.index(ops[0][1])]
            u = [abs(p - q) for p, q in zip(sk.points[a], sk.points[c])]
            if min(u) < _FIT:
                sk.relations.append((4 if u[1] < _FIT else 5, [[ops[0]]]))
        elif kind in (9, 13):
            sk.relations.append((kind, [[(r, i + 1 if r == "point" else i) for r, i in ops]]))
    for nm, value, ops in sk3.dims:
        roles = [r for r, _i in ops]
        cls = {("point", "point"): "sgPntPntDist", ("line", "point"): "sgPntLineDist", ("line", "line"): "sgLLDist"}.get(tuple(sorted(roles)))
        handles = [("sgPointHandle", i + 1) if r == "point" else ("sgLineHandle", i) for r, i in ops]
        if sorted(roles) == ["plane", "point"]:
            # a model plane square to this one, through its origin: a run along the sketch's x or y
            i, k = (next(i for r, i in ops if r == want) for want in ("point", "plane"))
            po, pn = _entity(sk3, "plane", k)
            if has("point", i) and abs(_dot(_sub(po, o), pn)) < _FIT:
                along = next((c for c, a in (("sgPntPntHorDist", x), ("sgPntPntVertDist", y))
                              if abs(abs(_dot(a, pn)) - 1) < 1e-9), None)
                if along:
                    cls, handles = along, [("sgPointHandle", 0), ("sgPointHandle", i + 1)]
            ops = []
        if cls and all(has(r, i) for r, i in ops):
            sk.dims.append((nm, cls, value, handles))
        else:
            sk.problems.append(f"3D sketch: dimension {nm} is not carried over")
    sk.problems += [f"3D sketch: dimension {nm} not read" for nm in sk3.unread]
    sk.add_plane(((x, y, n), o), "the plane its 3D sketch's points are held on")
    return sk


def drawn_sketch(name: str, offset: int, sk3: SpatialSketch, lines: list):
    """A 3D sketch that isn't a hole's placement, in model space: its lines and its own points.
    `lines`: those read from the declared line handles alone (read_spatial_lines). None where it
    has neither."""
    from .features import STANDARD_PLANES, Sketch
    drawn = {k: c for k, c in enumerate(sk3.lines) if c.id != _NO_ID and not (c.construction or c.external)}
    found = {cid: (a, c) for cid, a, c in lines}
    for k in sk3.straight & drawn.keys():
        found.setdefault(k, _entity(sk3, "line", k))
    points = [(i, p.xyz) for i, p in enumerate(sk3.points) if p.id != _NO_ID and p.kind == 1]
    if not (found or points):
        return None
    sk = Sketch(name, offset)
    sk.spatial_lines = [(cid, *found[cid]) for cid in sorted(found)]
    sk.spatial_points = points
    if drawn.keys() - found.keys() or any(c.id != _NO_ID and not (c.construction or c.external) for c in sk3.arcs):
        sk.problems.append("3D sketch: straight handles read; remaining entities and path selection unresolved")

    # what a dimension measures, in what is written: a point, a line's end, an origin plane of the
    # model with the point in front of it (`plane`) or `behind` it
    at = {i: ("point", i) for i, _p in points}
    for k in found:
        if k < len(sk3.lines) and _entity(sk3, "line", k) == found[k]:
            at.setdefault(sk3.lines[k].a, ("start", k))
            at.setdefault(sk3.lines[k].c, ("end", k))
    for nm, value, ops in sk3.dims:
        out = []
        for role, n in ops:
            if role == "point":
                out.append(at.get(n))
            elif role == "line" and len(ops) == 1:
                out += [at.get(sk3.lines[n].a), at.get(sk3.lines[n].c)]
            elif role == "plane":
                o, u = _entity(sk3, "plane", n)
                axis = next((i for i in range(3) if abs(abs(u[i]) - 1) < 1e-9), None)
                p = next((sk3.points[i].xyz for r, i in ops if r == "point"), None)
                side = "plane" if p and axis is not None and p[axis] >= 0 else "behind"
                out.append((side, axis) if p and axis is not None and abs(o[axis]) < _FIT else None)
            else:
                out.append(None)
        if len(out) == 2 and None not in out:
            sk.spatial_dims.append((nm, value, sorted(out, key=lambda op: op[0] in ("plane", "behind"))))
        else:
            sk.problems.append(f"3D sketch: dimension {nm} is not carried over")
    sk.problems += [f"3D sketch: dimension {nm} not read" for nm in sk3.unread]
    sk.add_plane((STANDARD_PLANES[0], (0.0, 0.0, 0.0)), "3D sketch in model coordinates")
    return sk
