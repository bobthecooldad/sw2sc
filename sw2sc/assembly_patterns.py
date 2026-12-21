"""Recover component patterns from placements, then check them on stand-in bodies."""
from __future__ import annotations

import html
import math
import re
from collections import defaultdict

from .assembly_math import add, across, cross, dot, norm, occurrence_for, scale, sub
from .assembly_eval import proxy_design, same_placements

MAX_COUNT = 1000
MAX_SEARCH = 100000


def _pos(o):
    return tuple(o["transform"][3][:3])


def _rot(o):
    return tuple(tuple(o["transform"][c][r] for c in range(3)) for r in range(3))


def _mul(a, b):
    return tuple(tuple(sum(a[r][k] * b[k][c] for k in range(3)) for c in range(3)) for r in range(3))


def _tr(a):
    return tuple(zip(*a))


def _apply(a, p):
    return tuple(dot(row, p) for row in a)


def _same_rot(a, b):
    return all(abs(a[r][c] - b[r][c]) < 1e-6 for r in range(3) for c in range(3))


def _number(o):
    try:
        return int(o.get("name", "").rsplit(":", 1)[1])
    except (IndexError, ValueError):
        return 0


def find_grid(v, n1, s1, n2, s2, seed_ok, copy_ok):
    """Find a grid of distinct placements with the same rotation, within a search cap."""
    if n1 < 1 or n2 < 1 or n1*n2 < 2 or n1*n2 > MAX_COUNT or (n1 > 1 and s1 <= 0) or (n2 > 1 and s2 <= 0):
        return None
    tol = 1e-3 * max(s1, s2, 1.)
    budget = MAX_SEARCH
    for seed in v:
        if not seed_ok(seed["id"]):
            continue
        budget -= len(v)
        if budget < 0:
            return None
        p, r = _pos(seed), _rot(seed)
        alike = [o for o in v if o["id"] != seed["id"] and copy_ok(o["id"]) and _same_rot(_rot(o), r)]
        def dirs(s):
            return [scale(sub(_pos(o), p), 1/s) for o in alike if abs(norm(sub(_pos(o), p)) - s) <= tol]
        ds1 = dirs(s1) if n1 > 1 else [(1., 0., 0.)]
        for d1 in ds1:
            budget -= len(alike)
            if budget < 0:
                return None
            ds2 = [d for d in dirs(s2) if n1 == 1 or abs(dot(d, d1)) < 1.-1e-6] if n2 > 1 else [None]
            for d2 in ds2:
                budget -= len(alike) * n1 * n2
                if budget < 0:
                    return None
                outs, used = [], {seed["id"]}
                for j in range(n2):
                    for i in range(n1):
                        if not (i or j):
                            continue
                        want = add(add(p, scale(d1, i*s1)), scale(d2, j*s2) if d2 else (0., 0., 0.))
                        match = next((o for o in alike if o["id"] not in used and norm(sub(_pos(o), want)) < tol), None)
                        if match:
                            outs.append(match["id"])
                            used.add(match["id"])
                if len(outs) == n1*n2-1:
                    return seed["id"], outs, d1, d2
    return None


def find_ring(v, n, step, seed_ok, copy_ok):
    if not 2 <= n <= MAX_COUNT or not math.isfinite(step) or not 0 < step < 180:
        return None
    theta = math.radians(step)
    budget = MAX_SEARCH
    for seed in v:
        if not seed_ok(seed["id"]):
            continue
        budget -= len(v)
        if budget < 0:
            return None
        rs, ps = _rot(seed), _pos(seed)
        for cand in v:
            if cand["id"] == seed["id"] or not copy_ok(cand["id"]):
                continue
            r = _mul(_rot(cand), _tr(rs))
            ang = math.acos(max(-1., min(1., (sum(r[k][k] for k in range(3))-1.)/2.)))
            if abs(ang-theta) > 1e-5 or abs(math.sin(ang)) < 1e-6:
                continue
            s = 2*math.sin(ang)
            a = ((r[2][1]-r[1][2])/s, (r[0][2]-r[2][0])/s, (r[1][0]-r[0][1])/s)
            b = sub(_pos(cand), _apply(r, ps))
            u, w = across(a), cross(a, across(a))
            al, be = 1-math.cos(ang), math.sin(ang)
            bu, bw, den = dot(b, u), dot(b, w), al*al+be*be
            cu, cw = (al*bu-be*bw)/den, (be*bu+al*bw)/den
            c = add(add(scale(u, cu), scale(w, cw)), scale(a, dot(ps, a)))
            size = sub(ps, c)
            tol = 1e-3*max(norm(size), 1.)
            rk, outs, used = r, [], {seed["id"]}
            for _ in range(1, n):
                budget -= len(v)
                if budget < 0:
                    return None
                wr, wp = _mul(rk, rs), add(_apply(rk, size), c)
                match = next((o for o in v if o["id"] not in used and copy_ok(o["id"]) and
                              _same_rot(_rot(o), wr) and all(abs(x-y) < tol for x, y in zip(_pos(o), wp))), None)
                if not match:
                    break
                outs.append(match["id"])
                used.add(match["id"])
                rk = _mul(r, rk)
            if len(outs) == n-1:
                return seed["id"], outs, c, a
    return None


def _attrs(s):
    return {k: html.unescape(v) for k, v in re.findall(r'(\w+)="([^"]*)"', s)}


def read_patterns(xml):
    """Read local pattern counts and distances from the stored feature descriptions."""
    if not xml:
        return []
    out = []
    for m in re.finditer(r"(?s)<Feature\b([^>]*?)(/>|>(.*?)</Feature>)", xml):
        attrs, body = _attrs(m[1]), m[3] or ""
        ty = attrs.get("Type", "")
        if not ty.startswith(("Local", "Lokales")):
            continue
        kind = ("linear" if any(x in ty for x in ("lineares Muster", "Linear Pattern", "LPattern")) else
                "circular" if any(x in ty for x in ("Kreismuster", "Circular Pattern", "CirPattern")) else None)
        if not kind:
            continue
        dims = {}
        for k, val in re.findall(r'<Dimension Name="(D\d+)">([^<]*)<', body):
            try:
                value = float(val.strip().rstrip("°").strip().replace(",", "."))
                if math.isfinite(value):
                    dims[k] = value
            except ValueError:
                pass
        out.append((attrs.get("Name", ""), kind, dims))
    return out


def _parameter(name, expr, unit, comment):
    return dict(name=name, expr=expr, unit=unit, model=False, comment=comment)


def _fmt(x):
    return str(round(x, 6))


def add_patterns(xml, mates, design, ev):
    """Add only patterns whose checked placements agree with the saved placements."""
    occs = design.get("occurrences", [])
    used, groups, skipped = set(), [], []
    next_id = design.get("next_id", 1)
    mated = set()
    for m in mates:
        for name in list(m.instances) + [e.component for e in m.entities if e.component]:
            chain = occurrence_for(occs, name)
            if chain:
                mated.add(chain[0]["id"])
    for name, kind, dims in read_patterns(xml):
        try:
            n1 = int(round(dims["D1"]))
            n2 = max(1, int(round(dims.get("D2", 1)))) if kind == "linear" else 1
            s1 = dims["D3"] if kind == "linear" else 0.
            s2 = dims.get("D4", 0.) if kind == "linear" else 0.
        except (ValueError, KeyError, OverflowError):
            continue
        if n1 < 1 or n1*n2 < 2 or n1*n2 > MAX_COUNT or (n1 > 1 and s1 <= 0 and kind == "linear") or (n2 > 1 and s2 <= 0):
            continue
        by_comp = defaultdict(list)
        for o in occs:
            if o.get("parent") == 0 and o["id"] not in used:
                by_comp[o["component"]].append(o)
        for v in by_comp.values():
            v.sort(key=_number)
        found = []
        if kind == "circular":
            if "D2" in dims:
                step = dims["D2"]
                whole = 360. if abs(step*n1-360.) < 1e-6 else step*(n1-1)
            elif "D3" in dims:
                whole = dims["D3"]
                step = whole / (n1 if abs(whole-360.) < 1e-6 else n1-1)
            else:
                continue
            for cid, v in sorted(by_comp.items(), key=lambda item: (len(item[1]) != n1, item[0])):
                if len(v) < n1:
                    continue
                exact = len(v) == n1
                first = next((o["id"] for o in occs if o["component"] == cid), None)
                if not exact and not mates:
                    continue
                r = find_ring(v, n1, step, lambda i: exact or i == first, lambda i: exact or i not in mated)
                if r:
                    found.append((cid, r))
                    break
        else:
            total = n1*n2
            for cid, v in sorted(by_comp.items()):
                if len(v) != total:
                    continue
                r = find_grid(v, n1, s1, n2, s2, lambda i: True, lambda i: True)
                if r:
                    found.append((cid, r))
                    break
            if not found and mates:
                for cid, v in sorted(by_comp.items()):
                    if len(v) < total:
                        continue
                    first = next((o["id"] for o in occs if o["component"] == cid), None)
                    taken = set()
                    while len(found) < 32:
                        r = find_grid(v, n1, s1, n2, s2, lambda i: i == first and i not in taken,
                                      lambda i: i not in taken and i not in mated)
                        if not r:
                            break
                        found.append((cid, r))
                        taken.update([r[0], *r[1]])
        if not found:
            skipped.append((name, "its placements were not found"))
            continue
        p = "".join(c if c.isalnum() else "_" for c in name)
        pn, ps, qn, qs = (p+"_D1", p+"_D3", p+"_D2", p+"_D4")
        params = [_parameter(pn, str(n1), "", name+": count")]
        if kind == "circular":
            pa = p+"_angle"
            params.append(_parameter(pa, _fmt(whole)+" deg", "deg", name+": angle"))
        else:
            params.append(_parameter(ps, _fmt(s1)+" mm", "mm", name+": spacing"))
            if n2 > 1:
                params.extend([_parameter(qn, str(n2), "", name+": count, second direction"),
                               _parameter(qs, _fmt(s2)+" mm", "mm", name+": spacing, second direction")])
        feats, outputs = [], []
        for k, (cid, r) in enumerate(found):
            if kind == "circular":
                _, outs, origin, axis = r
                pat = dict(type="circular", origin=origin, axis=axis, count=pn, angle=pa)
            else:
                _, outs, d1, d2 = r
                pat = dict(type="rectangular", dir1=d1, count1=pn, spacing1=ps)
                if d2:
                    pat.update(dir2=d2, count2=qn, spacing2=qs)
            fname = name if k == 0 else f"{name} ({k+1})"
            feats.append(dict(id=next_id, name=fname, suppressed=False, type="pattern", features=[],
                              pattern=pat, components=[cid], occurrences=outs))
            next_id += 1
            outputs.extend(outs)
        used.update(outputs)
        groups.append((name, feats, params, outputs))
    if not groups:
        return [], skipped
    proxy = proxy_design(design, next_id)
    before = ev.evaluate(proxy)
    def build(indices, base):
        outs = {i for g in indices for i in groups[g][3]}
        return dict(base, occurrences=[dict(o, grounded=False) if o["id"] in outs else o for o in base["occurrences"]],
                    features=base.get("features", []) + [f for g in indices for f in groups[g][1]],
                    params=base.get("params", []) + [p for g in indices for p in groups[g][2]], next_id=next_id)
    def stays(indices):
        return same_placements(ev.evaluate(build(indices, proxy)), before)
    keep = list(range(len(groups)))
    if not stays(keep):
        keep = []
        for i in range(len(groups)):
            if stays(keep + [i]):
                keep.append(i)
            else:
                skipped.append((groups[i][0], "the pattern would move its placements or could not be checked"))
    if keep:
        design.update(build(keep, design))
    return [groups[i][0] for i in keep], skipped
