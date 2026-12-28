"""SolidWorks part file -> STEP text, via its embedded Parasolid data.

Bodies are found in either place a part keeps them:
* ``Contents/Config-N-Partition`` - a Parasolid partition (root WORLD) with every body;
* ``Config-N-FeatureBodies/LocalBodies`` - newer files: one Parasolid part (root BODY) per
  body, each preceded by the body's name.
"""
from __future__ import annotations

import re
import struct

from . import nurbs, parasolid, step, xtgeom
from .swfile import ZLB_GUID, SwFile, unzlb, zlb_sections

_CONFIG = re.compile(r"Config-(\d+)-", re.I)


def _config_of(name: str) -> int:
    m = _CONFIG.search(name)
    return int(m.group(1)) if m else 1 << 30


def _sw_string_before(blob: bytes, end: int) -> str:
    """The last length-prefixed UTF-16 string (ff fe ff <len> chars) before `end`."""
    i = blob.rfind(b"\xff\xfe\xff", max(0, end - 600), end)
    if i < 0:
        return ""
    n = blob[i + 3]
    raw = blob[i + 4:i + 4 + 2 * n]
    return raw.decode("utf-16-le", "replace") if len(raw) == 2 * n else ""


def parasolid_sources(sw: SwFile) -> list[tuple[str, bytes]]:
    """[(body name or '', transmit bytes)] for the first configuration that has geometry."""
    found = _solids(sw)
    return found[min(found)] if found else []


def configurations_with_solid(sw: SwFile) -> list[int]:
    """The configurations the part file holds a solid of, by SolidWorks' ids."""
    return sorted(_solids(sw))


def _solids(sw: SwFile) -> dict[int, list[tuple[str, bytes]]]:
    """The solids of the configurations that have one, by configuration."""
    by_config: dict[int, list[tuple[str, bytes]]] = {}
    for n, blob in sw.streams.items():
        cfg = _config_of(n)
        if n.startswith("Contents/") and n.lower().endswith("-partition"):
            for sec in zlb_sections(blob):
                if sec[:4] == b"PS\x00\x00" and b"(partition)" in sec[:80]:
                    by_config.setdefault(cfg, []).append(("", sec))
        elif n.endswith("FeatureBodies/LocalBodies"):
            i = blob.find(ZLB_GUID)
            while i >= 0:
                try:
                    sec = unzlb(blob[i:])
                except Exception:
                    sec = b""
                if sec[:4] == b"PS\x00\x00" and b"(deltas)" not in sec[:80]:
                    name = re.sub(r"_\d+$", "", _sw_string_before(blob, i))
                    by_config.setdefault(cfg, []).append((name, sec))
                i = blob.find(ZLB_GUID, i + 16)
    out: dict = {}
    for cfg in sorted(by_config):
        found = [(nm, sec) for nm, sec in by_config[cfg] if _has_body(sec)]
        # where the partition holds the part's solid, the named local bodies beside it are bodies
        # as they were imported (an import feature's own, before the features after it)
        if any(not nm for nm, _sec in found):
            found = [(nm, sec) for nm, sec in found if not nm]
        if found:
            out[cfg] = found
    return out


def local_bodies(sw: SwFile) -> dict:
    """The named bodies of `FeatureBodies/LocalBodies` (first configuration first): name -> the
    Parasolid transmit bytes. An imported body is kept here under its feature's name."""
    out: dict = {}
    for n in sorted(sw.streams, key=_config_of):
        if not n.endswith("FeatureBodies/LocalBodies"):
            continue
        blob = sw.streams[n]
        i = blob.find(ZLB_GUID)
        while i >= 0:
            try:
                sec = unzlb(blob[i:])
            except Exception:
                sec = b""
            if sec[:4] == b"PS\x00\x00" and b"(deltas)" not in sec[:80]:
                name = re.sub(r"_\d+$", "", _sw_string_before(blob, i))
                if name and name not in out:
                    out[name] = sec
            i = blob.find(ZLB_GUID, i + 16)
    return out


def record_body(records: bytes) -> bytes | None:
    """The one body a feature's own records hold (an imported body as it was imported, where the
    local bodies don't keep it). None if they hold none, or more than one."""
    found = []
    i = records.find(ZLB_GUID)
    while i >= 0:
        try:
            sec = unzlb(records[i:])
        except Exception:
            sec = b""
        if sec[:4] == b"PS\x00\x00" and b"(deltas)" not in sec[:80] and b"(partition)" not in sec[:80]:
            found.append(sec)
        i = records.find(ZLB_GUID, i + 16)
    return found[0] if len(found) == 1 else None


def body_step(data: bytes, name: str) -> str | None:
    """One Parasolid body as STEP text (None if it doesn't convert)."""
    try:
        part = parasolid.read(data)
    except parasolid.XtError:
        return None
    bodies = xtgeom.Converter(part).bodies()
    for b in bodies:
        b.name = name
    return step.write(bodies, name) if bodies else None


def _merge_two_sheets(f1: "xtgeom.Face", f2: "xtgeom.Face") -> "xtgeom.Face | None":
    """Two faces whose B-spline surfaces are patches of one surface — same degrees and u-knots,
    one v pole row shared exactly — as a single face: the surfaces joined (the shared row kept
    once, the join knot at multiplicity = degree, so the geometry is unchanged), the outer loop
    the two loops' edges less the shared one, chained. None when they aren't such a pair."""
    if f1.surface[0] != "bspline" or f2.surface[0] != "bspline":
        return None
    s1, s2 = f1.surface[1], f2.surface[1]
    if s1.pu != s2.pu or s1.pv != s2.pv or s1.U != s2.U or (s1.W is None) != (s2.W is None):
        return None
    if len(f1.loops) != 1 or len(f2.loops) != 1 or f1.loops[0].vertex or f2.loops[0].vertex:
        return None
    import math

    def rows(s, k):
        return [s.G[i][k] for i in range(len(s.G))]

    def same_row(a, b):
        return len(a) == len(b) and all(math.dist(p, q) < 1e-9 for p, q in zip(a, b))

    # s2 must continue s1 in v (else swap them)
    if not same_row(rows(s1, -1), rows(s2, 0)):
        if same_row(rows(s2, -1), rows(s1, 0)):
            f1, f2, s1, s2 = f2, f1, s2, s1
        else:
            return None
    pv = s1.pv
    grid = [list(r1[:-1]) + list(r2) for r1, r2 in zip(s1.G, s2.G)]
    V = s1.V[:-(pv + 1)] + [s1.V[-1]] * pv + s2.V[pv + 1:]
    W = None
    if s1.W is not None:
        if any(abs(a - b) > 1e-12 for a, b in zip([w for r in s1.W for w in r][-len(s1.G):],
                                                  [w for r in s2.W for w in r][:len(s2.G)])):
            return None
        W = [list(r1[:-1]) + list(r2) for r1, r2 in zip(s1.W, s2.W)]
    try:
        merged = xtgeom.nurbs.Surface(s1.pu, pv, list(s1.U), V, grid, W)
    except ValueError:
        return None
    # the shared edge: same endpoints (either way round) in both loops; drop it, chain the rest
    e1, e2 = list(f1.loops[0].edges), list(f2.loops[0].edges)

    def ends(item):
        e, orient = item
        if e.start is None or e.end is None:
            return None
        return (e.start.point, e.end.point) if orient else (e.end.point, e.start.point)

    shared = None
    for k1, i1 in enumerate(e1):
        for k2, i2 in enumerate(e2):
            a, b = ends(i1), ends(i2)
            if a and b and math.dist(a[0], b[1]) < 1e-9 and math.dist(a[1], b[0]) < 1e-9:
                shared = (k1, k2)
                break
        if shared:
            break
    if shared is None:
        return None
    drop = {shared[0], len(e1) + shared[1]}
    segs = [ends(i) + (i,) for k, i in enumerate(e1 + e2) if k not in drop and ends(i)]
    if len(segs) != len(e1) + len(e2) - 2 or not segs:
        return None
    # greedy directed chaining: each boundary vertex has one segment out
    loop_edges = [segs.pop(0)]
    while segs:
        nxt = next((k for k, s in enumerate(segs) if math.dist(s[0], loop_edges[-1][1]) < 1e-9), None)
        if nxt is None:
            return None
        loop_edges.append(segs.pop(nxt))
    if math.dist(loop_edges[-1][1], loop_edges[0][0]) >= 1e-9:
        return None
    return xtgeom.Face(("bspline", merged), f1.same_sense, [xtgeom.Loop([s[2] for s in loop_edges])], True,
                       f1.source, f1.colour)


def _blossom(poles: list, a: float, b: float, ts: list) -> tuple:
    """The blossom of the polynomial segment with control points `poles` on [a, b], at the
    arguments `ts` (de Casteljau with one parameter per level)."""
    n = len(poles) - 1
    cur = [tuple(p) for p in poles]
    for k in range(n):
        lam = (ts[k] - a) / (b - a)
        cur = [tuple((1 - lam) * x + lam * y for x, y in zip(cur[i], cur[i + 1])) for i in range(n - k)]
    return cur[0]


def _insert_knot(line: list, knots: list, deg: int, u: float) -> tuple:
    """The pole line and knot vector with knot `u` inserted once (the curve unchanged)."""
    n = len(line) - 1
    k = max(i for i in range(deg, n + 1) if knots[i] <= u < knots[i + 1] or (i == n and knots[i] == u))
    out = list(line[:k - deg + 1])
    for i in range(k - deg + 1, k + 1):
        a = (u - knots[i]) / (knots[i + deg] - knots[i])
        out.append(tuple(a * x + (1 - a) * y for x, y in zip(line[i], line[i - 1])))
    out += line[k:]
    return out, knots[:k + 1] + [u] + knots[k + 1:]


def _extend_bsurface(s: "nurbs.Surface", mm: float) -> "nurbs.Surface":
    """The surface with its parameter box grown by about `mm` on all four sides, the surface
    itself unchanged where it was: every span is first made a standalone Bezier (interior knots
    raised to full multiplicity), then the end spans' clamped knots shift outward and their
    poles are re-blossomed, continuing the end polynomials past the boundary (the imprint a
    surface cut leaves ends exactly on the body's faces, and a split's tool must reach past
    them)."""
    import math
    G = [list(r) for r in s.G]   # G[u-index][v-index]
    U, V = list(s.U), list(s.V)
    pu, pv = s.pu, s.pv
    want = mm / 1000   # the geometry is in metres

    # v first: every interior knot to full multiplicity, so each span is its own Bezier
    for u in sorted({k for k in V[pv + 1:len(V) - pv - 1]}):
        while V.count(u) < pv:
            n = len(G[0]) - 1
            k = max(i for i in range(pv, n + 1) if V[i] <= u < V[i + 1] or (i == n and V[i] == u))
            alphas = {i: (u - V[i]) / (V[i + pv] - V[i]) for i in range(k - pv + 1, k + 1)}
            for r in range(len(G)):
                line = G[r]
                G[r] = line[:k - pv + 1] + [tuple(alphas[i] * x + (1 - alphas[i]) * y for x, y in zip(line[i], line[i - 1]))
                                            for i in range(k - pv + 1, k + 1)] + line[k:]
            V = V[:k + 1] + [u] + V[k + 1:]

    def grow_end(lines, knots, deg, start):
        if start:
            span = (knots[deg], knots[deg + 1])
            phys = max(math.dist(l[0], l[deg]) for l in lines)
            d = min(want / max(phys, 1e-9), 0.5) * (span[1] - span[0])
            for line in lines:
                poles = line[:deg + 1]
                for i in range(deg + 1):
                    line[i] = _blossom(poles, span[0], span[1], [span[0] - d] * (deg - i) + [span[1]] * i)
            for k in range(deg + 1):
                knots[k] = span[0] - d
        else:
            n = len(knots)
            span = (knots[n - deg - 2], knots[n - deg - 1])
            phys = max(math.dist(l[-1], l[-1 - deg]) for l in lines)
            d = min(want / max(phys, 1e-9), 0.5) * (span[1] - span[0])
            for line in lines:
                poles = line[len(line) - deg - 1:]
                for i in range(deg + 1):
                    line[len(line) - deg - 1 + i] = _blossom(poles, span[0], span[1], [span[0]] * (deg - i) + [span[1] + d] * i)
            for k in range(deg + 1):
                knots[n - 1 - k] = span[1] + d

    grow_end(G, V, pv, True)
    grow_end(G, V, pv, False)
    cols = [[G[i][c] for i in range(len(G))] for c in range(len(G[0]))]
    grow_end(cols, U, pu, True)
    grow_end(cols, U, pu, False)
    for c, line in enumerate(cols):
        for i in range(len(G)):
            G[i][c] = line[i]
    return nurbs.Surface(pu, pv, U, V, G, None)


def _extended_sheet_face(f: "xtgeom.Face", mm: float) -> "xtgeom.Face | None":
    """A bspline face with its surface grown by `mm` and its natural boundary as the loop (the
    original boundary curves are lost, which is fine: a split tool only needs the surface)."""
    if f.surface[0] != "bspline":
        return None
    s = _extend_bsurface(f.surface[1], mm)
    nu, nv = len(s.G), len(s.G[0])
    u0, u1 = s.U[s.pu], s.U[nu]
    v0, v1 = s.V[s.pv], s.V[nv]
    c0 = nurbs.Curve(s.pv, list(s.V), [tuple(s.G[0][j]) for j in range(nv)])
    c1 = nurbs.Curve(s.pu, list(s.U), [tuple(s.G[i][nv - 1]) for i in range(nu)])
    c2 = nurbs.Curve(s.pv, list(s.V), [tuple(s.G[nu - 1][j]) for j in range(nv)])
    c3 = nurbs.Curve(s.pu, list(s.U), [tuple(s.G[i][0]) for i in range(nu)])
    v00, v01 = xtgeom.Vertex(tuple(s.G[0][0])), xtgeom.Vertex(tuple(s.G[0][nv - 1]))
    v11, v10 = xtgeom.Vertex(tuple(s.G[nu - 1][nv - 1])), xtgeom.Vertex(tuple(s.G[nu - 1][0]))
    # counterclockwise about the normal (du x dv): v-start +u, u-end +v, v-end -u, u-start -v
    loop = [(xtgeom.Edge(v00, v10, ("bspline", c3), True), True),
            (xtgeom.Edge(v10, v11, ("bspline", c2), True), True),
            (xtgeom.Edge(v01, v11, ("bspline", c1), True), False),
            (xtgeom.Edge(v00, v01, ("bspline", c0), True), False)]
    return xtgeom.Face(("bspline", s), f.same_sense, [xtgeom.Loop(loop)], True, f.source, f.colour)


def cut_sheets(part: "parasolid.Partition", face_ids: list, name: str) -> list:
    """A surface cut's cutting sheet as one extended one-face sheet STEP per face, with a point
    on each (mm): the imprint ends exactly on the body's faces and a split's tool must reach
    past them, so each face's surface is grown (the first by 3 mm, the rest by 0.5 — the first
    split's tool must span the body alone, later ones re-cut little of what is already cut).
    A merged single face would carry the patches' crease, which a split's boolean refuses."""
    conv = xtgeom.Converter(part)
    out = []
    for k, i in enumerate(face_ids):
        try:
            f = conv.face(i)
            ext = _extended_sheet_face(f, 3.0 if k == 0 else 0.5)
            txt = step.write([xtgeom.Body("sheet", [xtgeom.Shell([ext], closed=False)], name=name)], name)
            s = f.surface[1]
            dom = s.domain
            pt = tuple(c * 1000 for c in s((dom[0][0] + dom[0][1]) / 2, (dom[1][0] + dom[1][1]) / 2))
            out.append((txt, pt))
        except Exception:  # noqa: BLE001
            return []
    return out


def _has_body(sec: bytes) -> bool:
    # cheap test: a partition with only its WORLD node is a few hundred bytes
    return len(sec) > 400 or b"(partition)" not in sec[:80]


def part_to_step(sw: SwFile, name: str) -> tuple[str | None, list[str], dict]:
    """(STEP text or None, warnings, stats)."""
    sources = parasolid_sources(sw)
    if not sources:
        return None, ["no Parasolid geometry found in the part"], {}
    bodies: list[xtgeom.Body] = []
    warnings: list[str] = []
    for body_name, data in sources:
        try:
            part = parasolid.read(data)
        except parasolid.XtError as e:
            warnings.append(f"geometry unreadable: {e}")
            continue
        conv = xtgeom.Converter(part)
        got = conv.bodies()
        for b in got:
            b.name = body_name
        bodies.extend(got)
        warnings.extend(conv.warnings)
    faces = [f for b in bodies for sh in b.outer + b.voids for f in sh.faces]
    stats = {
        "bodies": len(bodies),
        "faces": len(faces),
        "approx_faces": sum(1 for f in faces if f.approx),
        "faces_left_out": sum(1 for w in warnings if w.startswith("face ")),
    }
    if not bodies:
        return None, warnings + ["no bodies converted"], stats
    return step.write(bodies, name), warnings, stats
