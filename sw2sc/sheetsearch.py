"""Bounded sheet feature candidates on an independently rebuilt prefix.

Candidates contain the same picks consumed by the design writer. The caller must
evaluate every candidate and retain only successful, geometrically distinct builds.
"""
from __future__ import annotations

import itertools
import math
import re

from . import fillets


def _point(p):
    return isinstance(p, (tuple, list)) and len(p) == 3 and all(isinstance(x, (int, float)) and math.isfinite(x) for x in p)


def _dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def _sub(a, b):
    return [x - y for x, y in zip(a, b)]


def _ends(e):
    a, b = e.get("start"), e.get("end")
    return (a, b) if _point(a) and _point(b) else None


def _straight(e):
    ab = _ends(e)
    length = e.get("length")
    return bool(ab and isinstance(length, (int, float)) and length > 0 and
                abs(math.dist(*ab) - length) <= 1e-6 * max(length, 1.0))


def _edge_value(e):
    if e.get("name") and _point(e.get("mid")):
        return [e["mid"], e["name"]]
    return None


def _unique_sets(sets):
    out = []
    for s in sets:
        if s and s not in out:
            out.append(s)
    return out


def _products(per, cap):
    sets = [[]]
    for options in per:
        sets = list(itertools.islice((s + [e] for s in sets for e in options if all(x[1] != e[1] for x in s)), cap))
        if not sets:
            break
    return sets if per else []


def _outline(part):
    m = re.fullmatch(r"F(\d+):(top|bottom|end0|end1|far|near|face|side)(?::([^#|]+))?(?:#\[[^\]]*\])?(?:#\d+)?", part)
    return (int(m[1]), m[2], m[3] or "") if m else None


def _base_setbacks(bases, a, b):
    """Distances from a flange edge's ends to a collinear profile base."""
    for base in bases or []:
        if len(base) != 2 or not all(_point(p) for p in base):
            continue
        p, q = base
        v = _sub(q, p)
        width = math.sqrt(_dot(v, v))
        if width < 1e-6:
            continue
        d = [x / width for x in v]
        def along(x):
            v = _sub(x, p)
            t = _dot(v, d)
            return t, math.sqrt(max(0.0, _dot(v, v) - t * t))
        (s, ds), (t, dt) = along(a), along(b)
        if ds > 0.05 or dt > 0.05 or abs(t - s) < 1e-6:
            continue
        left, right = (-s, t - width) if s < t else (s - width, -t)
        if left >= -0.05 and right >= -0.05:
            return [max(0.0, left), max(0.0, right)]
    return None


def _converted_edges(edges, faces, thickness, want, count, own=None):
    if not thickness or thickness <= 0:
        return []
    flat = {f.get("name"): f for f in faces if _point(f.get("plane_normal"))}
    found = []
    for e in edges:
        parts = fillets._split(e.get("name") or "")
        if len(parts) != 2 or any(p not in flat for p in parts) or not _straight(e) or not _edge_value(e):
            continue
        length = e["length"]
        f, g = (flat[p] for p in parts)
        if length <= thickness or abs(_dot(f["plane_normal"], g["plane_normal"])) > 1e-6:
            continue
        a, b = f.get("area", 0), g.get("area", 0)
        strip = lambda x: abs(x - thickness * length) <= 0.01 * thickness * length
        if (strip(a) and b > a * (1 + 1e-6)) or (strip(b) and a > b * (1 + 1e-6)):
            found.append((_edge_value(e), length))
    found.sort(key=lambda x: -x[1])
    if own:
        found.sort(key=lambda x: not any(p.startswith(own) for p in fillets._split(x[0][1])))
    per = []
    for i in range(max(1, count, len(want))):
        matches = [v for v, length in found if i < len(want) and abs(length - want[i]) <= max(0.5, want[i] * 1e-3)]
        per.append(matches or [v for v, _ in found])
    return _products(per, 12)


def edge_sets(f, feats, prefix, edges, faces):
    """Find named sheet edges or straight edges on a converted sheet."""
    rule = next((g for g in feats if g.kind == "sheetrule"), None)
    thickness = rule.thin_mm if rule else None
    want = f.hole.get("edge_lengths") or []
    if not f.edges:
        return []
    fid = f.edges[0][0][1]
    source = next((g for g in feats if g.fid == fid), None)
    design_source = next((g for g in prefix.get("features", []) if source and g.get("name") == source.name), None)
    if not source or not design_source:
        return []
    if source.kind == "sheetconvert":
        return _converted_edges(edges, faces, thickness, want, len(f.edges))
    sid = design_source["id"]
    at = f.hole.get("edge_at", "closing")
    kinds = {"end": ("end0", "end1"), "side": ("side",), "any": ("far", "near", "end0", "end1", "side")}.get(at, ("far", "near"))
    available = []
    for e in edges:
        parts = fillets._split(e.get("name") or "")
        if len(parts) != 2 or not _edge_value(e):
            continue
        p, q = map(_outline, parts)
        if not p or not q or p[0] != sid or q[0] != sid:
            continue
        for s, other in ((p, q), (q, p)):
            if s[1] in ("top", "bottom") and other[1] in (*kinds, "face"):
                available.append((s[1], other[1], other[2], _edge_value(e), e.get("length", 0)))
    out = []
    for turn in (False, True):
        per = []
        for k, pair in enumerate(f.edges):
            side = "bottom" if (pair[0][2] == 0) != turn else "top"
            here = [x for x in available if x[0] == side and x[1] in kinds]
            here.sort(key=lambda x: at == "side" and x[2] != f"l{pair[1][2]}")
            if not here:
                here = [x for x in available if x[0] == side and x[1] == "face"]
            if k < len(want):
                fit = [x for x in here if abs(x[4] - want[k]) <= max(0.5, want[k] * 1e-3)]
                here = fit or here
            per.append([x[3] for x in here])
        walls = 0
        at_f = next((i for i, g in enumerate(feats) if g is f), len(feats))
        for g in feats[at_f + 1:]:
            if g.kind != "absorbed":
                break
            walls += g.cls == "moOneBend_c"
        sets = []
        if walls > 0 and walls + 1 == len(per):
            for k in range(len(per)):
                sets.extend(_products(per[:k] + per[k + 1:], 2))
        sets.extend(_products(per, 24))
        out = _unique_sets(out + sets)
    return out or _converted_edges(edges, faces, thickness, want, len(f.edges), f"F{sid}:")


def corner_sets(edges, prefix, thickness):
    if not thickness or thickness <= 0:
        return []
    sheets = {g["id"] for g in prefix.get("features", []) if g.get("type", "").startswith("sheet_") and "id" in g}
    corners, inner = [], []
    for e in edges:
        parts = fillets._split(e.get("name") or "")
        parsed = [_outline(p) for p in parts]
        if len(parsed) != 2 or not all(parsed) or any(p[1] not in ("side", "face", "end0", "end1", "far", "near") for p in parsed) or not _edge_value(e):
            continue
        if abs(e.get("length", 0) - thickness) > 1e-6 * max(thickness, 1.0) + 1e-6:
            continue
        (corners if all(p[0] in sheets for p in parsed) else inner).append(_edge_value(e))
    sets = [corners, [c for c in corners if ":face:" not in c[1]], corners + inner]
    sets.extend([c] for c in corners[:12])
    shares = lambda a, b: bool(set(fillets._split(a[1])) & set(fillets._split(b[1])))
    if len(corners) <= 8:
        sets.extend([a, b] for a, b in itertools.combinations(corners, 2) if shares(a, b))
    def seam(c):
        parts = [_outline(p) for p in fillets._split(c[1])]
        return len(parts) == 2 and all(parts) and parts[0][0] == parts[1][0]
    pool = corners + [c for c in inner if not seam(c)]
    if len(pool) <= 8:
        pairs = list(itertools.combinations(pool, 2))
        sets.extend([a, b] for a, b in pairs if shares(a, b))
        sets.extend([a, b] for a, b in pairs if not shares(a, b))
    sets.extend([c] for c in (corners + inner)[:12])
    return _unique_sets(sets)


def close_pairs(edges, thickness, radius):
    """Pair nearby nonparallel bend legs, nearest first."""
    reach = 3.0 * ((radius if radius is not None else thickness) + thickness) + 2.0
    bends = []
    for e in edges:
        parts = fillets._split(e.get("name") or "")
        if len(parts) != 2 or not _ends(e):
            continue
        def leg(a, b):
            return (a.split(":", 1)[0] == b.split(":", 1)[0] and ":bend.inner:" in a and
                    (":top:" in b or ":bottom:" in b))
        if leg(*parts) or leg(*reversed(parts)):
            a, b = _ends(e)
            length = math.dist(a, b)
            if length > 1e-12:
                bends.append((e["name"], a, b, [x / length for x in _sub(b, a)]))
    pairs = []
    for a, b in itertools.combinations(bends, 2):
        if abs(_dot(a[3], b[3])) > 0.9:
            continue
        near = min(math.dist(p, q) for p in a[1:3] for q in b[1:3])
        if near <= reach:
            pairs.append((near, a[0], b[0]))
    pairs.sort(key=lambda p: p[0])
    return [[a, b] for _, a, b in pairs]


def convert_options(edges, faces):
    """Recognize the body, or follow the sharp edges out from a flat face."""
    yield {"recognize": True}
    flat = {f.get("name"): f for f in faces if _point(f.get("plane_normal")) and _point(f.get("point"))}
    for name, face in sorted(flat.items(), key=lambda x: -x[1].get("area", 0))[:4]:
        bends = []
        for e in edges:
            parts = fillets._split(e.get("name") or "")
            if len(parts) != 2 or name not in parts or not _straight(e) or not _point(e.get("mid")):
                continue
            other = parts[1] if parts[0] == name else parts[0]
            if other in flat and abs(_dot(face["plane_normal"], flat[other]["plane_normal"])) < 1 - 1e-9:
                bends.append(e["mid"])
        if bends:
            for direction in ("inside", "outside"):
                yield {"face": face["point"], "bends": bends, "direction": direction}


def rip_faces(prefix, edges, faces, names):
    """Project each recorded rip line onto the parallel face whose rim contains it."""
    out = []
    for name in names:
        sk = next((g for g in prefix.get("features", []) if g.get("type") == "sketch" and g.get("name") == name), None)
        picked = []
        if not sk or sk.get("plane", {}).get("type") != "custom":
            out.append([name, picked])
            continue
        pl = sk["plane"]["plane"]
        o, x, y = (pl[k] for k in ("origin", "x_dir", "y_dir"))
        n = [x[1]*y[2]-x[2]*y[1], x[2]*y[0]-x[0]*y[2], x[0]*y[1]-x[1]*y[0]]
        pts = sk["sketch"]["points"]
        def at(i):
            u, v = pts[i]["pos"]
            return [o[k] + u*x[k] + v*y[k] for k in range(3)]
        def on(q, a, b):
            v = _sub(b, a)
            l2 = _dot(v, v)
            if l2 < 1e-18:
                return False
            t = max(0.0, min(1.0, _dot(_sub(q, a), v) / l2))
            return math.dist(q, [a[k] + t*v[k] for k in range(3)]) < 1e-5
        for c in sk["sketch"]["curves"]:
            if c.get("type") != "line" or c.get("construction"):
                continue
            a, b = at(c["a"]), at(c["b"])
            for face in faces:
                normal, p = face.get("plane_normal"), face.get("point")
                if not _point(normal) or not _point(p) or abs(_dot(normal, n)) < 1 - 1e-9:
                    continue
                lift = lambda q: [q[k] + _dot(_sub(p, q), n)*n[k] for k in range(3)]
                a2, b2 = lift(a), lift(b)
                rim = [_ends(e) for e in edges if face.get("name") in fillets._split(e.get("name") or "") and _ends(e)]
                if any(on(a2, *r) for r in rim) and any(on(b2, *r) for r in rim):
                    mid = [round((a2[k] + b2[k]) / 2, 9) for k in range(3)]
                    if mid not in picked:
                        picked.append(mid)
        out.append([name, picked])
    return out


def _flange_options(f, sets, records):
    by_name = {e.get("name"): e for e in records}
    bases = f.hole.get("profile_bases") or []
    widths = f.hole.get("profile_widths") or []
    for edges in sets:
        backs = []
        for k, (_mid, name) in enumerate(edges):
            rec = by_name.get(name, {})
            ab = _ends(rec)
            back = _base_setbacks(bases, *ab) if ab and bases else None
            if back is None and k < len(widths) and rec.get("length", 0) - widths[k] > 0.01:
                s = round((rec["length"] - widths[k]) / 2, 6)
                back = [s, s]
            backs.append(back or [0.0, 0.0])
        ways = [None]
        if 1 <= len(backs) <= 3 and any(a or b for a, b in backs):
            mask_all = (1 << len(backs)) - 1
            ways = _unique_sets([[list(reversed(b)) if mask >> k & 1 else b for k, b in enumerate(backs)]
                                 for mask in (0, mask_all, *range(1, mask_all))])
        for pos, flip in itertools.product(("inside", "material_outside", "outside"), (False, True)):
            for way in ways:
                for relief in (("tear", "") if way is not None else ("",)):
                    for off in ((True, False) if "offset_mm" in f.hole else (False,)):
                        opt = [pos, flip] if way is None else [pos, flip, way, relief]
                        d = {f.name: edges, "edgeopt:" + f.name: opt}
                        if off:
                            d["edgeoff:" + f.name] = True
                        yield d


def _height_options(f, base, evaluate, ref):
    if f.depth_mm is not None:
        yield base
        return
    if not ref or not ref.get("lo") or not ref.get("hi"):
        return
    key = "edgeh:" + f.name
    for h1 in (10.0, 30.0):
        r1, r2 = (evaluate(dict(base, **{key: h})) for h in (h1, h1 + 10.0))
        if all(r and not r.get("errors") and r.get("lo") and r.get("hi") for r in (r1, r2)):
            break
    else:
        return
    heights = []
    for side in ("lo", "hi"):
        for a, b, want in zip(r1[side], r2[side], ref[side]):
            rate = (b - a) / 10.0
            if abs(rate) > 0.05:
                h = h1 + (want - a) / rate
                if h > 0 and all(abs(h - old) >= 1e-6 for old in heights):
                    heights.append(h)
    for h in heights:
        yield dict(base, **{key: round(h, 6)})


def candidates(f, feats, prefix, planes, cli, tmp, evaluate, ref=None, known=None):
    """Yield (pick updates, plane updates) for a sheet feature. All are proposals.

    `evaluate` evaluates the supplied prefix design or pick updates via the caller.
    The caller still checks each proposal against the actual rebuilt feature.
    """
    from .sketchread import profile_loops

    rule = next((g for g in feats if g.kind == "sheetrule"), None)
    sk = next((g.sketch for g in feats if g.name == f.profile and g.sketch), None)
    if f.kind in ("sheetbase", "sheettab"):
        if not sk:
            return
        if f.kind == "sheettab":
            opts = [[]] + ([["split"]] if sk and len(profile_loops(sk)) > 1 else [])
        elif sk and profile_loops(sk):
            opts = [[flip] + tail for flip in (False, True) for tail in ([], ["all"])]
        else:
            opts = [[ext, side] for ext in ("symmetric", "positive", "negative", "symmetric_each")
                    for side in ("side1", "side2", "center")]
        thicks = [None]
        if f.kind == "sheetbase" and rule and rule.alt_thin_mm is not None:
            thicks.append(rule.alt_thin_mm)
        for thick in thicks:
            for opt in opts:
                p = {"sheet:" + f.name: opt}
                if thick is not None:
                    p["thickness:" + rule.name] = thick
                yield p, {}
        if f.kind == "sheettab":
            for direction in ("positive", "negative"):
                yield {"sheet:" + f.name: [], "block:" + f.name: direction}, {}
        return
    if f.kind == "sheetfold":
        n = max(1, len(sk.planes)) if sk else 0
        order = list(dict.fromkeys([(planes or {}).get(f.profile, 0), *range(n)]))
        for k in order:
            if not 0 <= k < n:
                continue
            for pos, stays, flip in itertools.product(("centerline", "start", "end", "mould"), ("left", "right"), (False, True)):
                yield {"fold:" + f.name: [pos, stays, flip]}, {f.profile: k}
        return
    if f.kind == "thicken":
        r = evaluate(None)
        names = list((r or {}).get("bodies") or [])
        for op in ("cut", "join"):
            for target in names:
                for tool in names:
                    if tool != target:
                        yield {"thicken:" + f.name: {"target": target, "tool": tool, "op": op}}, {}
        return
    records = []
    fillets.body_edges(prefix, cli, tmp, records=records)
    faces = fillets.body_faces(prefix, cli, tmp) or [] if f.kind in ("sheetedge", "sheetconvert") else []
    if f.kind == "sheetcorner":
        for s in corner_sets(records, prefix, rule.thin_mm if rule else None):
            yield {f.name: s}, {}
    elif f.kind == "sheetclose":
        pairs = close_pairs(records, rule.thin_mm if rule and rule.thin_mm else 1.0, rule.radius_mm if rule else None)
        used, all_pairs = set(), []
        for a, b in pairs:
            if a not in used and b not in used:
                all_pairs.append([a, b])
                used.update((a, b))
        sets = _unique_sets([all_pairs] + [[p] for p in pairs[:8]])
        for s, kind, swap in itertools.product(sets, ("butt", "full_overlap"), (False, True)):
            yield {f.name: [list(reversed(p)) if swap else p for p in s], "closekind:" + f.name: kind}, {}
    elif f.kind == "sheetedge":
        from .verify import past_deadline
        for opt in _flange_options(f, edge_sets(f, feats, prefix, records, faces), records):
            if past_deadline():
                return
            for p in _height_options(f, opt, evaluate, ref):
                yield p, {}
    elif f.kind == "sheetconvert":
        rips = rip_faces(prefix, records, faces, f.rips) if f.rips else []
        extra = {"rips:" + f.name: rips} if rips else {}
        if f.edges:
            for es, maps in fillets.candidates(prefix, f, feats, cli, tmp, known)[:10]:
                flat = {x["name"]: x for x in faces if _point(x.get("plane_normal")) and _point(x.get("point"))}
                counts = {}
                for _, n in es:
                    for p in fillets._split(n):
                        if p in flat:
                            counts[p] = counts.get(p, 0) + 1
                if not counts:
                    continue
                face = sorted(counts, key=lambda n: (-counts[n], n))[0]
                for direction in ("inside", "outside"):
                    yield dict(extra, **{"convert:" + f.name: {"face": flat[face]["point"],
                                                               "bends": [m for m, _ in es], "direction": direction}, "": maps}), {}
        else:
            for opt in convert_options(records, faces):
                yield dict(extra, **{"convert:" + f.name: opt}), {}
