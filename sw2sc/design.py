"""Writing the SolidCraft design from the decoded feature tree: each feature kind's SolidCraft
feature, the sketches, the driving dimensions and relations, and the top-level design(). The
master `features` module reads the tree and calls this box to write it. Split out of features.py."""
from __future__ import annotations

import collections
import json
import math
import re

from . import ribs
from .features import Feature, Sketch, TOL
from .left_out import EASE_MM
from .planes import _face_plane, _plane_from_ref, _plane_refs, _sketch_plane
from .sketchread import (_arc_ends, _inside, _loops, _read_sketch, profile_loops,
                        revolve_axes, revolve_axis_options, select_sketch_loops, with_centres, with_sweeps)


def _mark_parallel_angles_reference(cons, relations):
    """An angle forced by a recorded parallel relation cannot independently drive its lines."""
    def pair(c):
        a, b = c.get("a"), c.get("b")
        return frozenset((a, b)) if isinstance(a, int) and isinstance(b, int) and a != b else None

    parallel = {pair(c) for c in relations if c.get("type") == "parallel"} - {None}
    for c in cons:
        value = c.get("value")
        if (c.get("type") == "angle" and isinstance(value, (int, float)) and math.isfinite(value)
                and abs(math.sin(value)) < 1e-9 and pair(c) in parallel):
            c["driven"] = True


def _origin_point(sk):
    """The point named by handle zero, when it is actually at the origin."""
    pid = 1 + getattr(sk, "handle_shift", 0)
    uv = sk.points.get(pid)
    return pid if uv is not None and abs(uv[0]) < 1e-12 and abs(uv[1]) < 1e-12 else None


def _reference_points(sk):
    """The points standing for something outside the sketch (a model vertex, the origin). Such a
    record names the other object where a point drawn in the sketch has its flags, so it is known
    by its place among the point records and has no flag. The sketch cannot move it."""
    return {pid for pid in sk.raw_point_ids if pid in sk.points and pid not in sk.point_flags}


def _displaced_origin(sk):
    """Where the one point of outside geometry lies, when it is off the sketch's origin and a
    circle is centred on it. (Lines ending on it are no sign: each plane tried costs the search
    its time.)"""
    refs = _reference_points(sk)
    if len(refs) != 1:
        return None
    pid = next(iter(refs))
    x, y = sk.points[pid]
    on = any(c != pid and c in sk.points and max(abs(sk.points[c][0] - x), abs(sk.points[c][1] - y)) < 1e-9
             for c, _r in sk.circles)
    return (x, y) if max(abs(x), abs(y)) > 1e-9 and on else None


def _settle_origin(sk):
    """Put the point standing for the model's origin at the origin. Its record can keep another
    place. It is the origin where the sketch declares it, no other point stands for outside
    geometry, and two or more distances of different values that name the point by record position
    all measure exactly from the origin and none from the place kept."""
    refs = _reference_points(sk)
    if not getattr(sk, "origin_external", False) or len(refs) != 1:
        return
    pid, = refs
    drawn = {q for ends in (*sk.lines, *sk.arcs) for q in ends} | {c[0] for c in sk.circles}
    if pid in drawn or max(abs(v) for v in sk.points[pid]) < 1e-9:
        return
    h = sk.raw_point_ids.index(pid)
    kept, moved = {0: (0.0, 0.0), **sk.points}, {0: (0.0, 0.0), **sk.points, pid: (0.0, 0.0)}
    values = set()
    for _nm, cls, val, handles in sk.dims:
        if cls not in _DISTANCES or not math.isfinite(val) or abs(val) < 1e-9 or ("sgPointHandle", h) not in handles:
            continue
        got = _record_operands(sk, moved, handles, 0)
        if not got:
            continue
        if not _measured_class(sk, moved, cls, val, *got) or _measured_class(sk, kept, cls, val, *got) is not None:
            return
        values.add(round(abs(val) * 1e9))
    if len(values) > 1:
        sk.points = {**sk.points, pid: (0.0, 0.0)}


def _external_origin_alias(sk):
    """The point standing for the model's origin: the one reference point lying there, or else a
    detached point for which the relation and both record orders agree."""
    if not sk.origin_external:
        return None
    here = [p for p in _reference_points(sk) if all(abs(v) < 1e-12 for v in sk.points[p])]
    if len(here) == 1:
        return here[0]
    geometry = {p for line in sk.lines for p in line} | {p for arc in sk.arcs for p in arc}
    geometry.update(c for c, _ in sk.circles)
    geometry.update(p for c, m, _ in sk.ellipses for p in (c, m))
    geometry.update(p for a, b, c, _ in sk.conics for p in (a, b, c))
    geometry.update(p for spline in sk.splines for p in spline)
    geometry.update(sk.circle_markers)

    def at_origin(pid):
        return pid in sk.points and all(abs(v) < 1e-12 for v in sk.points[pid])

    aliases = set()
    for kind, groups in sk.relations:
        if kind != 9:
            continue
        for group in groups:
            if len(group) != 2 or any(cls != "point" for cls, _ in group):
                continue
            ids = []
            for _, hid in group:
                if not (0 <= hid < len(sk.raw_point_ids) and hid < len(sk.point_order)):
                    break
                pid = sk.raw_point_ids[hid]
                if pid is None or sk.point_order[hid] != pid:
                    break
                ids.append(pid)
            if len(ids) != 2:
                continue
            for a, b in (ids, ids[::-1]):
                if (a != b and at_origin(a) and at_origin(b) and a not in geometry and b in geometry
                        and sk.point_flags.get(a, 0) == 0):
                    aliases.add(a)
    return next(iter(aliases)) if len(aliases) == 1 else None


def _prune_circle_markers(pts, curves, cons, markers):
    """Remove unused radius records and spline samples, preserving written references."""
    fields = {"line": ("a", "b"), "arc": ("a", "b", "c"), "circle": ("c",),
              "ellipse": ("c", "m"), "conic": ("a", "b", "apex"), "spline": ()}
    used = set()
    for curve in curves:
        keys = fields.get(curve.get("type"))
        if keys is None:
            return
        if curve["type"] == "spline":
            ids = curve.get("pts")
            if not isinstance(ids, list) or any(type(i) is not int or not 0 <= i < len(pts) for i in ids):
                return
            used.update(ids)
        for key in keys:
            i = curve.get(key)
            if not isinstance(i, int) or not 0 <= i < len(pts):
                return
            used.add(i)
    for con in cons:
        for key in ("p", "q"):
            i = con.get(key)
            if isinstance(i, int):
                if not 0 <= i < len(pts):
                    return
                used.add(i)
    remove = markers - used - {0}
    if not remove:
        return
    used.update(con["center"] for con in cons if "center" in con)
    remove -= used
    remap = {}
    kept = []
    for i, point in enumerate(pts):
        if i not in remove:
            remap[i] = len(kept)
            kept.append(point)
    pts[:] = kept
    for curve in curves:
        if curve["type"] == "spline":
            curve["pts"] = [remap[i] for i in curve["pts"]]
        for key in fields[curve["type"]]:
            curve[key] = remap[curve[key]]
    for con in cons:
        for key in ("p", "q", "center"):
            if isinstance(con.get(key), int):
                con[key] = remap[con[key]]


def _recorded_axis_distance(sk, cls, value, handles, index):
    """Read a line distance to an unrecorded axis when a midpoint fixes its position."""
    if (cls != "sgLLDist" or len(handles) != 2 or
            any(k != "sgLineHandle" or not 0 <= h <= 65535 for k, h in handles) or
            not math.isfinite(value) or value <= 1e-9):
        return None
    hs = [h for _, h in handles]
    missing = [h for h in hs if ("line", h) not in sk.curve_of]
    if len(missing) != 1 or ("line", missing[0]) in sk.srec_geom:
        return None
    other = next(h for h in hs if h != missing[0])
    cid = sk.curve_of.get(("line", other), "")
    record = sk.srec_geom.get(("line", other), ())
    if not cid.startswith("l") or not cid[1:].isdigit() or len(record) != 2:
        return None
    n = int(cid[1:]) - 1
    if not 0 <= n < len(sk.lines):
        return None
    a, b = sk.lines[n]
    if set(record) != {a, b} or a not in sk.points or b not in sk.points:
        return None
    pa, pb = sk.points[a], sk.points[b]
    # A vertical line measures X, a horizontal line measures Y.
    axes = [axis for axis in (0, 1) if abs(pa[axis] - pb[axis]) < 1e-12
            and abs(pa[1 - axis] - pb[1 - axis]) > 1e-9]
    if len(axes) != 1:
        return None
    axis = axes[0]
    if abs(abs(pa[axis]) - value) >= 1e-9:
        return None
    witnesses = set()
    for kind, groups in sk.relations:
        if kind != 12:
            continue
        for group in groups:
            if len(group) == 2 and ("line", missing[0]) in group:
                pts = [h for k, h in group if k == "point"]
                if len(pts) == 1:
                    witnesses.add(pts[0])
    if len(witnesses) != 1:
        return None
    h = witnesses.pop()
    order = sk.point_order or list(sk.points)
    raw = sk.raw_point_ids
    options = {h, h + 1 + getattr(sk, "handle_shift", 0)}
    if h == 0:
        options.add(0)
    if 0 <= h < len(order):
        options.add(order[h])
    if 0 < h <= len(order):
        options.add(order[h - 1])
    if 0 <= h < len(raw) and raw[h] is not None:
        options.add(raw[h])
    coords = [sk.points[q][axis] if q in sk.points else 0.0 for q in options if q in sk.points or q == 0]
    if not coords or any(not math.isfinite(x) or abs(x) >= 1e-12 for x in coords):
        return None
    pi = index.get(a)
    if pi is None:
        return None
    first, second = (0, pi) if pa[axis] >= 0 else (pi, 0)
    return {"type": "distance_x" if axis == 0 else "distance_y", "p": first, "q": second}


def _recorded_point_axis_distance(sk, cls, value, handles, index):
    """Resolve point distances to an axis identified by relations and several dimensions.

    A missing line must have an explicit horizontal/vertical relation and a
    point-on-line relation to the origin axis. All dimensions naming that line
    must agree under one complete point numbering, including the raw records.
    """
    if (cls != "sgPntLineDist" or not sk.origin_external or len(handles) != 2
            or not math.isfinite(value) or value <= 1e-9):
        return None
    points = [h for k, h in handles if k == "sgPointHandle"]
    lines = [h for k, h in handles if k == "sgLineHandle"]
    if len(points) != 1 or len(lines) != 1 or not 0 <= lines[0] <= 65535:
        return None
    h = lines[0]
    if ("line", h) in sk.curve_of or ("line", h) in sk.srec_geom:
        return None
    axes, anchors = set(), set()
    for kind, groups in sk.relations:
        for group in groups:
            if ("line", h) not in group:
                continue
            if kind in (4, 5) and group == [("line", h)]:
                axes.add(1 if kind == 4 else 0)
            elif kind == 9 and len(group) == 2 and sum(k == "point" for k, _ in group) == 1:
                anchors.add(next(q for k, q in group if k == "point"))
            else:
                return None
    if len(axes) != 1 or len(anchors) != 1:
        return None
    axis, anchor = next(iter(axes)), next(iter(anchors))
    dims = []
    for _name, kind, v, hs in sk.dims:
        if ("sgLineHandle", h) not in hs:
            continue
        ps = [q for k, q in hs if k == "sgPointHandle"]
        if kind != "sgPntLineDist" or len(hs) != 2 or len(ps) != 1 or not math.isfinite(v) or v <= 1e-9:
            return None
        dims.append((v, ps[0]))
    if len(dims) < 2 or max(v for v, _ in dims) - min(v for v, _ in dims) <= 1e-9:
        return None
    order = sk.point_order or list(sk.points)

    def resolve(q, mode):
        if mode == "direct":
            return q
        if mode == "offset":
            return q + 1 + sk.handle_shift
        if mode == "position":
            return order[q] if 0 <= q < len(order) else None
        if mode == "position1":
            return order[q - 1] if 0 < q <= len(order) else 0 if q == 0 else None
        return sk.raw_point_ids[q] if 0 <= q < len(sk.raw_point_ids) else None

    def coord(q):
        p = sk.points.get(q, (0.0, 0.0) if q == 0 else None)
        return p[axis] if p is not None and all(math.isfinite(x) for x in p) else None

    matches = {}
    for mode in ("direct", "offset", "position", "position1", "raw"):
        qs = tuple(resolve(q, mode) for q in [anchor] + [p for _v, p in dims])
        coords = [coord(q) for q in qs]
        if any(c is None for c in coords) or len(set(qs[1:])) < 2 or abs(coords[0]) > 1e-12:
            continue
        if any(abs(abs(c) - v) > 1e-9 for c, (v, _p) in zip(coords[1:], dims)):
            continue
        matches.setdefault(qs, set()).add(mode)
    if len(matches) != 1:
        return None
    qs, modes = next(iter(matches.items()))
    if "raw" not in modes:
        return None
    selected = [i for i, (v, p) in enumerate(dims) if p == points[0] and abs(v - value) < 1e-12]
    if len(selected) != 1:
        return None
    q = qs[selected[0] + 1]
    if q not in index or index[q] == 0:
        return None
    i = index[q]
    first, second = (0, i) if coord(q) >= 0 else (i, 0)
    return {"type": "distance_x" if axis == 0 else "distance_y", "p": first, "q": second}


def _are_arc_endpoints(sk, a, b):
    """An endpoint distance can flip arcs across their centres in the target solver.

    Raw record positions alone do not establish the intended arc branch. Compare
    coordinates as well as IDs because records can duplicate a point handle.
    """
    def same(p, q):
        return p in sk.points and q in sk.points and math.dist(sk.points[p], sk.points[q]) < 1e-12

    endpoints = [p for u, v, _center in sk.arcs for p in (u, v)]
    return any(same(a, p) for p in endpoints) and any(same(b, p) for p in endpoints)


def _construction_arc(sk, n):
    return n in sk.construction_arcs or n in getattr(sk, "arc_construction", ())


def _ruled_loft(f, sk_of) -> bool:
    """Whether a loft through three or more sections has guide curves that each run straight from
    one section to the next: its walls are then ruled, one piece between each two sections."""
    if len(f.sections) < 3 or not f.guides:
        return False
    for s in f.guides:
        chains = _guide_curves(sk_of[s]) if sk_of[s].spatial_lines else []
        if not chains or any(len(c) != len(f.sections) - 1 for c in chains):
            return False
    return True


def _guide_curves(sk):
    """The guide curves drawn in a sketch, each one's curves in order: a 3D sketch's lines end to
    end (several guides are usually drawn in one), a 2D sketch's curves as one guide."""
    if not sk.spatial_lines:
        curves = _sweep_path_curves(sk)
        return [curves] if curves else []
    def same(a, b):
        return all(abs(x - y) < 1e-7 for x, y in zip(a, b))
    def ends_at(p):
        return sum(same(a, p) or same(b, p) for _c, a, b in sk.spatial_lines)
    left, out = list(sk.spatial_lines), []
    while True:     # each chain from a free end (a closed one, which is no guide, is left out)
        at = next((i for i, (_c, a, b) in enumerate(left) if ends_at(a) == 1 or ends_at(b) == 1), None)
        if at is None:
            return out
        cid, a, b = left.pop(at)
        end = b if ends_at(a) == 1 else a
        chain = [f"w{cid + 1}"]
        while True:
            n = next((i for i, (_c, p, q) in enumerate(left) if same(p, end) or same(q, end)), None)
            if n is None:
                break
            cid, p, q = left.pop(n)
            end = q if same(p, end) else p
            chain.append(f"w{cid + 1}")
        out.append(chain)


def _sweep_path_curves(sk):
    """Write the recorded path curves, including a sole full circle. The sketch's own chain is the
    path where it reads: a sketch can hold other curves besides."""
    if sk.chain_curves:
        return list(sk.chain_curves)
    curves = ([f"l{n + 1}" for n in range(len(sk.lines)) if n not in sk.construction] +
              [f"a{n + 1}" for n in range(len(sk.arcs)) if not _construction_arc(sk, n)] +
              [f"s{n + 1}" for n in range(len(sk.splines)) if n not in sk.construction_splines] +
              [f"w{cid + 1}" for cid, _a, _b in sk.spatial_lines])
    circles = [(n, c, r) for n, (c, r) in enumerate(sk.circles) if n not in sk.construction_circles]
    if not curves and len(circles) == 1:
        n, centre, radius = circles[0]
        if centre in sk.points and math.isfinite(radius) and radius > 0:
            curves.append(f"c{n + 1}")
    return curves


def _main_chain(sk, curves):
    """Keep the unique largest connected chain, using coincident endpoints."""
    ends = []
    for curve in curves:
        n = int(curve[1:]) - 1
        if curve[0] == "l" and n < len(sk.lines):
            pair = sk.lines[n]
        elif curve[0] == "a" and n < len(sk.arcs):
            pair = sk.arcs[n][:2]
        elif curve[0] == "s" and n < len(sk.splines) and sk.splines[n]:
            pair = (sk.splines[n][0], sk.splines[n][-1])
        else:
            return curves
        if any(p not in sk.points for p in pair):
            return curves
        ends.append({tuple(round(v * 1e7) for v in sk.points[p]) for p in pair})
    remaining = set(range(len(curves)))
    groups = []
    while remaining:
        todo, group = [min(remaining)], set()
        while todo:
            i = todo.pop()
            if i in group:
                continue
            group.add(i)
            todo.extend(j for j in remaining - group if ends[i] & ends[j])
        remaining -= group
        groups.append(group)
    groups.sort(key=len, reverse=True)
    if len(groups) < 2 or len(groups[0]) == len(groups[1]):
        return curves
    return [c for i, c in enumerate(curves) if i in groups[0]]


def _both_ways_spans(f):
    """Equal opposing depths can be represented as a total symmetric span.
    Unequal depths use distance2. The current writer applies this to bosses.
    """
    if f.kind == "boss" and f.both_ways and not f.through_all:
        sides = getattr(f, "depth_sides_mm", None) or []
        if len(sides) != 2 or {name for name, _, _ in sides} != {"D1", "D2"}:
            return None
        (_, s1, d1), (_, s2, d2) = sides
        if (s1 in (-1, 1) and s1 == -s2 and math.isfinite(d1) and math.isfinite(d2) and
                d1 > 0 and d2 > 0 and abs(d1 - d2) <= 1e-9 * max(1.0, d1)):
            return {"symmetric": d1 + d2}
    return None


def _both_ways_depth2(f):
    """The second blind distance when a symmetric extent cannot represent both sides."""
    if f.kind == "boss" and f.both_ways and not f.through_all and not f.mid_plane:
        sides = {name: (sign, mm) for name, sign, mm in f.depth_sides_mm}
        if len(f.depth_sides_mm) == 2 and set(sides) == {"D1", "D2"}:
            (s1, d1), (s2, d2) = sides["D1"], sides["D2"]
            if s1 == -s2 and d1 > 0 and d2 > 0 and abs(d1 - d2) > 1e-9 * max(1.0, d1):
                return d2
    return None

# --- SolidCraft features ------------------------------------------------------------------------
def _retain_sketch_dimensions(feature: dict) -> None:
    sketch = feature.get("sketch")
    if not sketch:
        return
    cons = [c for c in sketch["constraints"] if isinstance(c.get("param"), str)]
    for i, c in enumerate(cons, 1):
        c["id"] = f"k{i}"
    sketch["constraints"] = cons
    sketch["counters"]["k"] = len(cons)


def sketch_feature(sk: Sketch, fid: int, constraints: bool = True, saved_vertices=None) -> dict:
    """A SolidCraft sketch feature: the sketch on a custom plane (origin, x and y directions in
    model space, mm), its points and curves."""
    text_plane = None
    if saved_vertices is not None and sk.texts:
        from .sketchtext import unique_saved_plane
        text_plane = unique_saved_plane(sk.texts, sk.planes, saved_vertices)
        if text_plane is not None:
            sk.choice = text_plane
    sk.ensure_implicit_origin()
    _settle_origin(sk)
    if sk.plane is None:
        # the plane reference is undecoded: the sketch still carries its curves, dimensions and
        # relations, which live in the plane's own 2-D space, so it is written on the default
        # frame and the missing plane noted — the feature that mounts it stays flagged upstream
        # rather than the whole sketch being lost.
        sk.problems.append("sketch_feature: no plane reference found, written on the default frame")
        sk.planes.append((((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.0),
                           "no plane reference: default frame"))
    (x, y, _n), t = sk.plane
    pts = [{"fixed": True, "id": "origin", "pos": [0.0, 0.0]}]
    index = {}
    origin_alias = _external_origin_alias(sk)
    held = sk.fixed_points | _reference_points(sk)

    def pt(pid):
        if pid not in index:
            u, v = sk.points[pid]
            if pid in (0, _origin_point(sk), origin_alias) and abs(u) < 1e-12 and abs(v) < 1e-12:
                index[pid] = 0          # SolidWorks' point 1 is the sketch origin: SolidCraft's fixed origin
                return 0
            index[pid] = len(pts)
            pts.append({"fixed": pid in held, "id": f"p{pid}", "pos": [u * 1000, v * 1000]})
        return index[pid]

    curves = []
    for n, (a, c) in enumerate(sk.lines):
        curves.append({"a": pt(a), "b": pt(c), "construction": n in sk.construction, "id": f"l{n + 1}", "type": "line"})
    for n, (a, c, ctr) in enumerate(sk.arcs):
        # SolidCraft runs an arc anticlockwise from a to b; the file's handles don't say which end
        # is the start. Where a line meets the arc smoothly, the arc must carry on in the line's
        # direction (else the outline doubles back); otherwise take the shorter way round.
        a, c = _arc_ends(sk, a, c, ctr, n)
        curves.append({"a": pt(a), "b": pt(c), "c": pt(ctr), "construction": _construction_arc(sk, n), "id": f"a{n + 1}", "type": "arc"})
    for n, (ctr, r) in enumerate(sk.circles):
        curves.append({"c": pt(ctr), "construction": n in sk.construction_circles, "id": f"c{n + 1}", "r": r * 1000, "type": "circle"})
    for n, (ctr, major, radius) in enumerate(getattr(sk, "ellipses", [])):
        curves.append({"c": pt(ctr), "m": pt(major), "construction": False, "id": f"e{n + 1}",
                       "r": radius * 1000, "type": "ellipse"})
    for n, (a, b, apex, rho) in enumerate(getattr(sk, "conics", [])):
        curves.append({"a": pt(a), "b": pt(b), "apex": pt(apex), "rho": rho,
                       "construction": False, "id": f"n{n + 1}", "type": "conic"})
    from .splines import curve as spline_curve
    spline_samples = []
    for n, fit in enumerate(sk.splines):
        data = spline_curve(sk, n)
        if data is None:
            continue
        degree, knots, controls = data
        spline_samples.extend(fit[1:-1])
        ids = [pt(fit[0])]
        for k, (cx, cy) in enumerate(controls[1:-1], 1):
            ids.append(len(pts))
            pts.append({"id": f"sp{n+1}_{k}", "pos": [cx*1000, cy*1000], "fixed": True})
        ids.append(pt(fit[-1]))
        curves.append({"id": f"s{n+1}", "type": "spline", "pts": ids, "degree": degree,
                       "control": True, "nurbs": {"knots": knots}})
        if n in sk.construction_splines:
            curves[-1]["construction"] = True
    for pid in sorted(sk.points):   # the rest (virtual sharps, centres, points on no curve)
        pt(pid)
    plane = {"type": "custom", "plane": {"origin": [c * 1000 for c in t], "x_dir": list(x), "y_dir": list(y)}}
    cons, params = sketch_constraints(sk, index, curves) if constraints else ([], [])
    markers = {index[pid] for pid in sk.circle_markers if sk.point_flags.get(pid) == 0 and pid in index}
    markers.update(index[pid] for pid in spline_samples if pid in index)
    # where two curves meet (a virtual sharp) moves with them, unless its record refers to a vertex
    met = {c["p"] for c in cons if c.pop("meet", False)}
    for pid in sk.unattached - sk.fixed_points:
        if index.get(pid, 0) in met - {0}:
            pts[index[pid]]["fixed"] = False
    for pid in sk.outside_points:       # the sketch cannot move another feature's edge
        pts[index[pid]]["fixed"] = True
    _prune_circle_markers(pts, curves, cons, markers)
    sk.params = params
    for pattern in sk.patterns:         # by the points' own names
        at = pattern["kind"]
        at["center"] = "origin" if at["center"] == 0 else f"p{at['center']}"
    result = {"id": fid, "name": sk.name, "plane": plane, "suppressed": False, "type": "sketch",
              "sketch": {"constraints": cons, "curves": curves, "points": pts,
                         "counters": {"a": len(sk.arcs), "c": len(sk.circles), "e": len(getattr(sk, "ellipses", [])),
                                      "k": len(cons), "l": len(sk.lines), "n": len(getattr(sk, "conics", [])), "s": len(sk.splines)}}}
    if text_plane is not None:
        for i, text in enumerate(sk.texts):
            _write_stored_text(result, text, i + 1)
    if sk.patterns:
        result["sketch"]["patterns"] = sk.patterns
        result["sketch"]["counters"]["pat"] = len(sk.patterns)
    if sk.spatial_lines:
        result["sketch"]["wires"] = [
            {"id": f"w{cid + 1}", "space": "component",
             "pts": [[v * 1000 for v in p] for p in (a, b)],
             "fit": [[v * 1000 for v in p] for p in (a, b)]}
            for cid, a, b in sk.spatial_lines]
        result["sketch"]["counters"]["w"] = max(cid for cid, _a, _b in sk.spatial_lines) + 1
    if sk.spatial_points:
        result["sketch"].setdefault("wires", []).extend(
            {"id": f"q{pid + 1}", "space": "component", "pts": [[v * 1000 for v in p]], "fit": [[v * 1000 for v in p]]}
            for pid, p in sk.spatial_points)
        result["sketch"]["counters"]["q"] = max(pid for pid, _p in sk.spatial_points) + 1
    if sk.spatial_points or sk.spatial_dims:
        result["sketch"]["view"] = {"three_d": True}
    if sk.spatial_dims:
        # held on the points themselves; a run to a model plane keeps the side it is on
        wire = {"point": ("q", 0), "start": ("w", 0), "end": ("w", 1)}
        ref = lambda op: {"wire": f"{wire[op[0]][0]}{op[1] + 1}", "index": wire[op[0]][1]}  # noqa: E731
        held = []
        for nm, value, (a, b) in sk.spatial_dims:
            con = ({"type": "plane_distance", "p": ref(a), "plane": ("yz", "xz", "xy")[b[1]],
                    **({"reversed": True} if b[0] == "behind" else {})} if b[0] in ("plane", "behind") else
                   {"type": "distance", "a": ref(a), "b": ref(b)})
            mm = round(value * 1000, 9)
            pname = param_name(sk.name, nm)
            held.append({**con, "id": f"k{len(cons) + len(held) + 1}", "param": pname, "value": mm})
            sk.params.append({"name": pname, "expr": repr(mm), "model": True, "unit": "mm"})
        result["sketch"]["wire_constraints"] = held
        result["sketch"]["counters"]["k"] += len(held)
    return result


def _write_stored_text(feature: dict, text, n: int = 1) -> None:
    """Keep a native text link while its frozen sketch curves retain the saved outlines."""
    # without a font and size there is no text to link: the outlines are plain fixed curves
    named = bool(text.font and text.height and text.height > 0)
    sketch = feature["sketch"]
    points, curves, counters = sketch["points"], sketch["curves"], sketch["counters"]
    link = {"link": f"j{n}"} if named else {}

    def point(p):
        index = len(points)
        points.append({"id": f"text_p{index}",
                       "pos": [1000 * p[0], 1000 * p[1]],
                       "fixed": True, **link})
        return index

    for contour in text.contours:
        ends = [point(segment.points[0]) for segment in contour]
        for i, segment in enumerate(contour):
            a, b = ends[i], ends[(i + 1) % len(ends)]
            if segment.kind == 1:
                path = [a, b]
            else:
                path = [a, *(point(p) for p in segment.points[1:-1]), b]
            for first, last in zip(path, path[1:]):
                counters["l"] += 1
                curves.append({"id": f"l{counters['l']}", "type": "line", "a": first, "b": last,
                               **link})
    if not named:
        return
    counters["j"] = n
    x, y, _z = text.display_position
    sketch.setdefault("links", []).append(
        {"id": f"j{n}", "kind": "text", "frozen": True,
         "source": {"type": "text", "text": text.words, "at": [1000 * x, 1000 * y],
                    "font": text.font, "height": 1000 * text.height}})


def param_name(sketch: str, dim: str) -> str:
    """A SolidCraft parameter name for SolidWorks' `D1@Sketch2`: `Sketch2_D1`. One that would
    start with a digit (a Hole Wizard name, `15/64 (0.23438) Diameter Hole1`) starts with `_`:
    SolidCraft's expressions read a leading digit as a number."""
    n = re.sub(r"\W", "_", f"{sketch}_{dim}")
    return "_" + n if n[:1] in "0123456789" and n else n


def _recovered_line(sk, curves, index, a, b):
    """Reuse directed segments across dimension and relation handles."""
    # A coincident profile edge must not absorb a construction axis.
    for i, segment in enumerate(sk.lines):
        if segment == (a, b) and i in sk.construction:
            return f"l{i + 1}"
    sk.construction.add(len(sk.lines))
    sk.lines.append((a, b))
    cid = f"l{len(sk.lines)}"
    curves.append({"a": index[a], "b": index[b], "construction": True, "id": cid, "type": "line"})
    return cid


def _loose_curves(out, ids, sketches):
    """Mark unused lines and arcs crossing profile holes as construction geometry.

    A sketch also used as an axis, path or another feature input is left unchanged.
    """
    def mentions(value, sid):
        if isinstance(value, dict):
            return any(("sketch" in key and type(v) is int and v == sid) or mentions(v, sid)
                       for key, v in value.items())
        if isinstance(value, list):
            return any(mentions(v, sid) for v in value)
        return False

    def crosses(path, poly):
        states = {_inside((a[0] + (b[0] - a[0]) * (i + 0.5) / 32,
                           a[1] + (b[1] - a[1]) * (i + 0.5) / 32), poly)
                  for a, b in zip(path, path[1:]) for i in range(32)}
        return len(states) == 2

    def path(sk, cid):
        if not re.fullmatch(r"[la]\d+", cid):
            return []
        n = int(cid[1:]) - 1
        if n < 0:
            return []
        p = sk.points
        if cid[0] == "l":
            return [p[x] for x in sk.lines[n]] if n < len(sk.lines) else []
        if n >= len(sk.arcs):
            return []
        a, b, ctr = sk.arcs[n]
        a, b = _arc_ends(sk, a, b, ctr, n)
        cx, cy = p[ctr]
        r = math.dist(p[a], p[ctr])
        t0, t1 = (math.atan2(p[k][1] - cy, p[k][0] - cx) for k in (a, b))
        if t1 <= t0:
            t1 += 2 * math.pi
        count = max(2, math.ceil((t1 - t0) / (math.pi / 8)))
        return [(cx + r * math.cos(t0 + (t1 - t0) * i / count),
                 cy + r * math.sin(t0 + (t1 - t0) * i / count)) for i in range(count + 1)]

    for name, sid in ids.items():
        if name not in sketches:
            continue
        users = [g for g in out if g.get("type") != "sketch" and mentions(g, sid)]
        if not users or any(g.get("type") not in ("extrude", "sheet_base") or
                            (g.get("profiles") or {}).get("type") != "curves" for g in users):
            continue
        named = {cid for g in users for loop in g["profiles"].get("loops", []) for cid in loop}
        loops = _loops(sketches[name])
        used = named | {cid for curves, _poly in loops for cid in curves}
        holes = [poly for curves, poly in loops if not named.intersection(curves)]
        written = next((g for g in out if g.get("type") == "sketch" and g.get("id") == sid), None)
        if not written or not holes:
            continue
        for curve in written["sketch"]["curves"]:
            cid = curve["id"]
            if curve["type"] in ("line", "arc") and cid not in used and any(crosses(path(sketches[name], cid), h) for h in holes):
                curve["construction"] = True
    _patterned_profiles(out)
    return out


def _patterned_profiles(out: list) -> None:
    """An extrude of every circle of a sketch with a pattern, all apart, takes the sketch's drawn area
    rather than the circles by name: more copies than there are now would not be among those."""
    for g in out:
        prof = g.get("profiles") or {}
        if g.get("type") != "extrude" or prof.get("type") != "curves":
            continue
        sk = next((f["sketch"] for f in out if f.get("type") == "sketch" and f["id"] == g.get("sketch")), {})
        drawn = [c for c in sk.get("curves", []) if not c.get("construction")]
        if not sk.get("patterns") or any(c["type"] != "circle" for c in drawn) \
                or sorted(prof.get("loops", [])) != sorted([c["id"]] for c in drawn):
            continue
        rings = [(*sk["points"][c["c"]]["pos"], c["r"]) for c in drawn]
        if all(math.dist(a[:2], b[:2]) > a[2] + b[2] + 1e-6 for n, a in enumerate(rings) for b in rings[:n]):
            g["profiles"] = {"type": "drawn_material"}


def _prefer_raw_dimension_points(sk: Sketch, P: dict, origin: list) -> bool:
    # Point handles can number raw records, including gaps. Use that numbering
    # to recover unresolved dimensions when independent dimensions agree.
    raw_pairs = set()
    raw_values = []
    raw_valid = True
    for _name, cls, value, handles in sk.dims:
        if cls not in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist") or len(handles) != 2 or any(k != "sgPointHandle" for k, _h in handles):
            continue
        h, j = (v for _k, v in handles)
        raw = sk.raw_point_ids
        if h >= len(raw) or j >= len(raw) or raw[h] not in P or raw[j] not in P or not math.isfinite(value) or value <= 1e-9:
            raw_valid = False
            break
        a, b = raw[h], raw[j]
        if any(pid in origin and math.hypot(*P[pid]) >= 1e-12 for pid in (a, b)):
            raw_valid = False
            break
        (x, y), (u, v) = P[a], P[b]
        distance = math.hypot(x - u, y - v) if cls == "sgPntPntDist" else abs(x - u) if cls == "sgPntPntHorDist" else abs(y - v)
        if not math.isfinite(distance) or abs(distance - value) >= 1e-9:
            raw_valid = False
            break
        raw_pairs.add(tuple(sorted((h, j))))
        raw_values.append(value)
    different_values = bool(raw_values) and any(abs(v - raw_values[0]) >= 1e-9 for v in raw_values[1:])
    raw_preferred = raw_valid and len(raw_pairs) >= 3 and different_values
    if raw_valid and len(raw_pairs) == 2 and different_values:
        # Two independent distances can corroborate three circle centres
        # when they share one centre and meet at a right angle.
        (a, b), (c, d) = raw_pairs
        shared = set((a, b)).intersection((c, d))
        if len(shared) == 1:
            h = next(iter(shared))
            left = set((a, b, c, d)) - shared
            if len(left) == 2:
                i, j = left
                centres = {centre for centre, _radius in sk.circles}
                ids = [sk.raw_point_ids[q] for q in (h, i, j)]
                if all(pid in centres for pid in ids):
                    o, a, b = (P[pid] for pid in ids)
                    u, v = (a[0] - o[0], a[1] - o[1]), (b[0] - o[0], b[1] - o[1])
                    scale = math.hypot(*u) * math.hypot(*v)
                    raw_preferred = math.isfinite(scale) and scale > 1e-18 and abs(u[0]*v[0] + u[1]*v[1]) < 1e-9 * scale
    return raw_preferred


_DISTANCES = ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist", "sgPntLineDist", "sgLLDist")


def _skew(u, v):
    return abs(u[0] * v[1] - u[1] * v[0]) > 1e-9 * math.hypot(*u) * math.hypot(*v)


def _record_operands(sk: Sketch, P: dict, handles: list, step: int, raw: bool = True) -> tuple | None:
    """The points and lines a dimension's handles name, points by record position (or, not `raw`,
    by id) and line numbers `step` off the reader's: ([point ids], [curve ids]), or None when a
    handle names nothing read."""
    points, lines = [], []
    for c, h in dict.fromkeys((c, h) for c, h in handles):
        if c == "sgPointHandle":
            pid = (sk.raw_point_ids[h] if 0 <= h < len(sk.raw_point_ids) else None) if raw else h + 1 + getattr(sk, "handle_shift", 0)
            if pid not in P:
                return None
            points.append(pid)
        elif c == "sgLineHandle":
            cid = sk.curve_of.get(("line", h + step))
            if not cid or not cid.startswith("l") or not 0 < int(cid[1:]) <= len(sk.lines):
                return None
            lines.append(cid)
        else:
            return None
    return (points, lines) if len(points) + len(lines) == 2 and len(set(lines)) == len(lines) else None


def _measured_class(sk: Sketch, P: dict, cls: str, val: float, points: list, lines: list) -> str | None:
    """The class the operands measure exactly the value as, "" when more than one does, None when
    none does."""
    val = abs(val)
    ends = [[P[q] for q in sk.lines[int(cid[1:]) - 1]] for cid in lines]
    ways = [(b[0] - a[0], b[1] - a[1]) for a, b in ends]
    if any(math.hypot(*w) < 1e-9 for w in ways):
        return None
    if not lines:
        dx, dy = (abs(P[points[0]][i] - P[points[1]][i]) for i in (0, 1))
        by = {"sgPntPntDist": math.hypot(dx, dy), "sgPntPntHorDist": dx, "sgPntPntVertDist": dy}
        hits = [k for k, m in by.items() if abs(m - val) < 1e-9]
        if cls in hits:
            return cls
        # a run along an axis is its own axis distance too
        axis = [k for k in hits if k != "sgPntPntDist"]
        return axis[0] if len(axis) == 1 else hits[0] if len(hits) == 1 else "" if hits else None
    if len(lines) == 2 and _skew(*ways):
        return None
    (x, y), (dx, dy) = ends[-1][0], ways[-1]
    p = P[points[0]] if points else ends[0][0]
    return cls if abs(abs((p[0] - x) * dy - (p[1] - y) * dx) / math.hypot(dx, dy) - val) < 1e-9 else None


def _survey_operands(sk: Sketch, P: dict, step: int, pointed: bool, unwritten=(), raw: bool = True) -> tuple:
    """Under one numbering, (how many of the sketch's distances with or without points measure
    right, how many unwritten ones measure wrong, how many different values are right)."""
    good, wrong = set(), 0
    for nm, cls, val, handles in sk.dims:
        if cls not in _DISTANCES or not math.isfinite(val) or pointed != any(c == "sgPointHandle" for c, _h in handles):
            continue
        got = _record_operands(sk, P, handles, step, raw)
        kind = _measured_class(sk, P, cls, val, *got) if got else None
        if kind and abs(val) > 1e-9:
            good.add((tuple(sorted(set(handles))), round(val * 1e9)))
        elif got and kind is None and nm in unwritten:
            wrong += 1
    return len(good), wrong, len({v for _h, v in good})


def _points_by_position(sk: Sketch, P: dict) -> bool:
    """Whether the sketch's point handles are positions in its list of point records rather than
    point ids, by which its own distances measure right more often."""
    def best(raw):
        surveys = (_survey_operands(sk, P, step, True, (), raw) for step in (0, 1, -1))
        return max(good if values > 1 else 0 for good, _w, values in surveys)
    by = {raw: best(raw) for raw in (True, False)}
    return by[True] >= 2 and by[True] > by[False]


def _named_lines(sk: Sketch, but: list) -> set:
    """The sketch's lines a relation, or a dimension with other handles, names by their own number."""
    keys = {("line", h) for _nm, _c, _v, hs in sk.dims if hs != but for c, h in hs if c == "sgLineHandle"}
    keys.update(tuple(x) for _t, groups in sk.relations for g in groups for x in g if x[0] == "line")
    return {sk.curve_of[k] for k in keys if k in sk.curve_of}


def _record_line_dimensions(sk: Sketch, P: dict) -> dict:
    """Distances to or between lines, one of them on a model edge or not among the curves read,
    by the lines' and points' positions in the sketch's own lists of records. The value must be
    exactly what they measure, and more of the sketch's such distances must fit that way than not:
    older files number their lines otherwise.
    Gives name -> ([point id], [(first end, last end, on an edge, construction)], a diameter)."""
    out, wrong, right = {}, 0, 0
    for nm, cls, val, handles in sk.dims:
        got = _record_line_reading(sk, P, cls, val, handles)
        right += bool(got)
        wrong += got is False
        if got and got[3]:
            out[nm] = got[:3]
    return out if right > wrong else {}


def _angle_fit(one: tuple, two: tuple, val: float) -> tuple | None:
    """How an angle (rad) is the turn between two lines, each its two ends: (the second first, to the
    reversed line). Line records may run in either direction; SolidCraft's angle can reverse the
    order and can measure to the reversed line."""
    if min(math.dist(*one), math.dist(*two)) <= 1e-9:
        return None
    way = [math.atan2(b[1] - a[1], b[0] - a[0]) for a, b in (one, two)]
    for swap, flip in ((False, False), (True, False), (False, True), (True, True)):
        turn = way[0] - way[1] if swap else way[1] - way[0]
        if abs(math.remainder(turn - val - (math.pi if flip else 0), 2 * math.pi)) < 1e-9:
            return swap, flip
    return None


def _record_rounds(sk: Sketch, P: dict) -> dict:
    """Radius and diameter dimensions that name their circle or arc by its place among the records of
    those: name -> (radius or diameter, curve id). Only where every one of the sketch fits so."""
    out = {}
    for nm, cls, val, handles in sk.dims:
        if cls != "sgCircleDim" or [c for c, _h in handles] != ["sgArcHandle"]:
            continue
        h = handles[0][1]
        ring = sk.record_circles[h] if h < len(sk.record_circles) else None
        if ring is None:
            return {}
        centre, q, edge = ring
        r = math.dist(P[centre], P[q])
        kind = next((k for k, times in (("radius", 1), ("diameter", 2)) if abs(times * r - abs(val)) < 1e-9), None)
        if kind is None:
            return {}
        if edge:
            continue                        # nothing here the sketch could move
        near = lambda c, radius: math.dist(P[c], P[centre]) < 1e-9 and abs(radius - r) < 1e-9  # noqa: E731
        arc = next((n for n, (a, c, ctr) in enumerate(sk.arcs) if q in (a, c) and near(ctr, math.dist(P[ctr], P[a]))), None)
        circle = next((n for n, (c, radius) in enumerate(sk.circles) if near(c, radius)
                       and n not in sk.construction_circles), None)
        # A construction arc can share the same record geometry as a drawn circle.
        # Drive the drawn curve so the dimension changes the feature profile.
        if circle is not None and (arc is None or _construction_arc(sk, arc)):
            cid = f"c{circle + 1}"
        elif arc is not None:
            cid = f"a{arc + 1}"
        else:
            cid = next((f"c{n + 1}" for n, (c, radius) in enumerate(sk.circles) if near(c, radius)), None)
        if cid:
            out[nm] = kind, cid
    return out


def _record_line_reading(sk: Sketch, P: dict, cls: str, val: float, handles: list) -> tuple | bool | None:
    """One distance read so, whether it is a diameter, and whether a line of it needs the reading;
    False where it measures something else, None where it names anything not read. A diameter is
    twice the distance to a construction line, the axis."""
    hs = list(dict.fromkeys(tuple(h) for h in handles))
    named = [h for c, h in hs if c == "sgLineHandle"]
    if sorted(c for c, _h in hs) != {"sgLLDist": ["sgLineHandle"] * 2,
                                     "sgPntLineDist": ["sgLineHandle", "sgPointHandle"]}.get(cls) \
            or not math.isfinite(val) or abs(val) < 1e-9:
        return None
    lines = [sk.record_lines[h] if 0 <= h < len(sk.record_lines) else None for h in named]
    points = [sk.raw_point_ids[h] if 0 <= h < len(sk.raw_point_ids) else None for c, h in hs if c == "sgPointHandle"]
    if None in lines or any(q not in P for q in points):
        return None
    needed = any(ln[2] or ("line", h) not in sk.curve_of for ln, h in zip(lines, named))
    lines.sort(key=lambda ln: ln[2:])       # measured to the one on an edge, or else the axis
    (ax, ay), (bx, by) = (P[q] for q in lines[-1][:2])
    length = math.hypot(bx - ax, by - ay)
    if length < 1e-9 or len(lines) == 2 and lines[0][2]:
        return None                         # nothing here the sketch could move
    # a line is as far off only where both its ends are, on one side
    off = [((P[q][0] - ax) * (by - ay) - (P[q][1] - ay) * (bx - ax)) / length for q in points or lines[0][:2]]
    if any(v * off[0] < 0 for v in off):
        return False
    axis = lines[-1][3] and not lines[-1][2] and not (len(lines) == 2 and lines[0][3])
    for times in (1, 2) if axis else (1,):
        if all(abs(times * abs(v) - abs(val)) <= 1e-9 for v in off):
            return points, lines, times == 2, needed
    return False


def _record_position_dimensions(sk: Sketch, P: dict, remaining: list) -> dict:
    """Readings of unwritten dimensions by the position of the points in the sketch's own list of
    point records, the numbering the curve records use for their end points. A line's handle is its
    curve record's number, for the whole sketch the same step off the reader's. The class a distance
    is stored under does not always say along what it is measured, so its value decides, when it
    fits one way only. Read only where the sketch bears it out: two or more of its dimensions measure
    exactly their value this way, and no unwritten one measures something else. One value alone
    proves nothing, unless some measure wrong at every other step.
    Gives name -> (class as measured, point ids, curve ids)."""
    names = {nm for nm, _c, _v, _h in remaining}
    out = {}
    for pointed in (True, False):
        # the step most dimensions agree on; the reader's own where they don't say
        votes = {step: _survey_operands(sk, P, step, pointed, names) for step in (0, 1, -1)}
        step = max(votes, key=lambda s: (votes[s][0], -votes[s][1], -abs(s), s))
        good, wrong, values = votes[step]
        alone = all(v[1] for s, v in votes.items() if s != step)
        if good < 2 or wrong or values < 2 and not alone:
            continue
        for nm, cls, val, handles in remaining:
            if cls not in _DISTANCES or not math.isfinite(val) or pointed != any(c == "sgPointHandle" for c, _h in handles):
                continue
            got = _record_operands(sk, P, handles, step)
            kind = _measured_class(sk, P, cls, val, *got) if got else None
            if kind and not (len(got[0]) == 2 and (got[0][0] == got[0][1] or _are_arc_endpoints(sk, *got[0]))):
                out[nm] = (kind, *got)
    return out


def sketch_constraints(sk: Sketch, index: dict, curves: list) -> tuple[list, list]:
    """The sketch's dimensions as SolidCraft driving dimensions, each with a model parameter
    named after the SolidWorks one. A dimension whose stored value doesn't match a reading of its
    points or curve is left out (its meaning isn't decoded) and noted in sk.problems_soft."""
    # Recovered curve records can change between writes of the same sketch.
    sk._curve_shift_cache = None
    P = dict(sk.points)
    order = sk.point_order or list(sk.points)
    P.setdefault(0, (0.0, 0.0))   # point handle 0 can name the origin directly
    cindex = {c["id"]: n for n, c in enumerate(curves)}
    cons, params = [], []
    drawn = {q for n, ends in enumerate(sk.lines) if n not in sk.construction for q in ends}
    drawn |= {q for ends in sk.arcs for q in ends} | {c[0] for c in sk.circles}
    sk.outside_points = set()
    by_record = _record_line_dimensions(sk, P)
    # what the reader found a dimension's last record to measure exactly comes before any search
    between, gaps, turns, rounds = {}, {}, {}, _record_rounds(sk, P)
    for nm, _cls, val, _handles in sk.dims:
        kind, operands = sk.measured.get(nm, ("", []))
        if operands and operands[0][0] == "sgArcHandle":
            gaps[nm] = [sk.record_circles[h] for _c, h in operands]
        elif kind in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"):
            between[nm] = (kind, *(sk.raw_point_ids[h] for _c, h in operands))
        elif kind == "sgAnglDim":
            turns[nm] = [sk.record_lines[h] for _c, h in operands]
        elif reading := _record_line_reading(sk, P, kind, val, operands):
            by_record[nm] = reading[:3]
    sk.dims_skipped = []
    sk.offsets = []
    offset_done: set = set()
    origin = [0, _origin_point(sk)]
    raw_preferred = _prefer_raw_dimension_points(sk, P, origin)
    origin_horizontal = (sk.origin_external and ("line", 0) not in sk.curve_of and
                         any(pid != 0 and abs(u) < 1e-12 and abs(v) < 1e-12 for pid, (u, v) in P.items()) and
                         any(t == 4 and any(group == [("line", 0)] for group in groups) for t, groups in sk.relations))

    # An unrecorded vertical axis can be the shared reference for diameter
    # dimensions. Accept it only when independent dimensions agree with the
    # raw point records and the sketch contains a vertical line on the axis.
    vertical = {}
    if sk.origin_external and sk.srec_geom and any(
            a in P and b in P and abs(P[a][0]) < 1e-12 and abs(P[b][0]) < 1e-12 and
            abs(P[a][1] - P[b][1]) > 1e-9 for a, b in sk.lines):
        groups = {}
        for name, cls, value, handles in sk.dims:
            if cls != "sgPntLineDist" or name not in sk.diameter_names or len(handles) != 2:
                continue
            points = [h for k, h in handles if k == "sgPointHandle"]
            lines = [h for k, h in handles if k == "sgLineHandle"]
            if len(points) != 1 or len(lines) != 1 or not 0 < lines[0] <= 65535 or ("line", lines[0]) in sk.srec_geom:
                continue
            h = points[0]
            pid = sk.raw_point_ids[h] if 0 <= h < len(sk.raw_point_ids) else None
            groups.setdefault(lines[0], []).append((name, value, pid))
        for group in groups.values():
            radii, matches = [], []
            for name, value, pid in group:
                if pid not in P or not math.isfinite(value) or value <= 0:
                    break
                x = P[pid][0]
                if not math.isfinite(x) or abs(x) < 1e-9 or abs(2 * abs(x) - value) >= 1e-9:
                    break
                if not any(abs(r - abs(x)) < 1e-9 for r in radii):
                    radii.append(abs(x))
                matches.append((name, pid))
            if len(matches) == len(group) and len(radii) >= 2:
                vertical.update(matches)

    def pidx(pid):
        if pid in origin:
            return 0
        return index.get(pid)

    def point_options(handles, mode):
        out = []
        for c, h in dict.fromkeys((c, h) for c, h in handles if c == "sgPointHandle"):
            if mode == "offset":
                pid = h + 1 + getattr(sk, "handle_shift", 0)
                out.append([pid] if pid in P else [])
            elif mode == "rawpos":
                pid = sk.raw_point_ids[h] if h < len(sk.raw_point_ids) else None
                out.append([pid] if pid in P else [])
            elif mode == "position":
                out.append([order[h]] if h < len(order) else [])
            elif mode == "position1":
                out.append([0] if h == 0 else [order[h - 1]] if 0 < h <= len(order) else [])
            else:
                out.append(([0] if h == 0 else [h]) if h in P or h == 0 else [])
        return out

    def point_distance(cls, a, b):
        (ax, ay), (bx, by) = P[a], P[b]
        pi, qi = pidx(a), pidx(b)
        if pi is None or qi is None:
            return None
        if cls == "sgPntPntHorDist":
            if abs(abs(bx - ax) - val) < 1e-9:
                p, q = (pi, qi) if bx >= ax else (qi, pi)
                return {"type": "distance_x", "p": p, "q": q}
            return None
        if cls == "sgPntPntVertDist":
            if abs(abs(by - ay) - val) < 1e-9:
                p, q = (pi, qi) if by >= ay else (qi, pi)
                return {"type": "distance_y", "p": p, "q": q}
            return None
        if abs(math.hypot(bx - ax, by - ay) - val) < 1e-9:
            return {"type": "distance", "p": pi, "q": qi}
        return None

    def _stored_as_distance(crv, val):
        """Whether two lines not parallel, so with no distance, lie at exactly this angle (rad)."""
        ways = []
        for c in crv:
            cid = sk.curve_of.get(c)
            if c[0] != "line" or not cid or not cid.startswith("l"):
                return False
            a, b = sk.lines[int(cid[1:]) - 1]
            ways.append((P[b][0] - P[a][0], P[b][1] - P[a][1]))
        if not _skew(*ways) or not 0 < val < math.pi:
            return False
        turn = math.atan2(ways[1][1], ways[1][0]) - math.atan2(ways[0][1], ways[0][0])
        return any(abs(math.remainder(s * turn - val, math.pi)) < 1e-9 for s in (1, -1))

    def record_line(line):
        """The place of a line read by its record; one on a model edge is drawn as construction."""
        a, b, edge, _axis = line
        n = None if edge else next((n for n, ends in enumerate(sk.lines) if set(ends) == {a, b}), None)
        cid = f"l{n + 1}" if n is not None else _recovered_line(sk, curves, index, a, b)
        if edge:
            sk.outside_points.update({a, b} - drawn)
        return next(n for n, c in enumerate(curves) if c["id"] == cid)

    def write_turn(nm, val, lines):
        """An angle between two lines read by their records."""
        if all(edge for _a, _b, edge, _axis in lines) or any(q not in index for ln in lines for q in ln[:2]):
            return False                    # nothing here the sketch could move
        at = [record_line(ln) for ln in lines]
        fit = at[0] != at[1] and _angle_fit(*(tuple(P[q] for q in sk.lines[int(curves[n]["id"][1:]) - 1]) for n in at), val)
        if not fit:
            return False
        swap, flip = fit
        pname = param_name(sk.name, nm)
        cons.append({"type": "angle", "a": at[swap], "b": at[not swap], "flip": flip,
                     "id": f"k{len(cons) + 1}", "param": pname, "value": val})
        params.append({"name": pname, "expr": f"{round(math.degrees(val), 9)} deg", "model": True, "unit": "deg"})
        return True

    def write_record_line(nm, mm, reading):
        """One distance to or between lines read by record positions, as constraints and parameters."""
        points, lines, diameter = reading[:3]
        pi = pidx(points[0] if points else lines[0][0])
        if pi is None:
            return False
        at = [record_line(ln) for ln in lines]
        if len(at) == 2:
            cons.append({"type": "parallel", "a": at[0], "b": at[1], "id": f"k{len(cons) + 1}"})
        pname = param_name(sk.name, nm)
        radial = pname + "_radial" if diameter else pname
        cons.append({"type": "point_line_distance", "p": pi, "l": at[-1], "id": f"k{len(cons) + 1}",
                     "param": radial, "value": round(mm / 2 if diameter else mm, 9)})
        params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
        if diameter:
            params.append({"name": radial, "expr": f"{pname} / 2", "model": True, "unit": "mm"})
        return True

    def write_gap(nm, mm, rings):
        """The distance between two circles with one centre, as the gap between their edges. One on a
        model edge is drawn as construction, held by the centre and the point its record names."""
        at = []
        for centre, q, edge in rings:
            r = math.dist(P[centre], P[q])
            n = next((n for n, (c, radius) in enumerate(sk.circles) if math.dist(P[c], P[centre]) < 1e-9
                      and abs(radius - r) < 1e-9 and (not edge or (c, n in sk.construction_circles) == (centre, True))), None)
            arc = None if edge else next((k for k, (a, c, ctr) in enumerate(sk.arcs)
                                          if ctr == centre and q in (a, c)), None)
            if n is None and arc is None and not edge:
                return False
            if edge and n is None:
                n = len(sk.circles)
                sk.circles.append((centre, r))
                sk.construction_circles.add(n)
            cid = f"c{n + 1}" if n is not None else f"a{arc + 1}"
            if all(c["id"] != cid for c in curves):
                curves.append({"c": index[centre], "construction": True, "id": cid, "r": r * 1000, "type": "circle"})
            at.append(next(k for k, c in enumerate(curves) if c["id"] == cid))
            if edge:
                sk.outside_points.update({centre, q} - drawn)
                on = {"type": "point_on_curve", "p": index[q], "c": at[-1]}
                if all({**on, "id": c["id"]} != c for c in cons):
                    cons.append({**on, "id": f"k{len(cons) + 1}"})
        pname = param_name(sk.name, nm)
        cons.append({"type": "circle_circle_distance", "a": at[0], "b": at[1], "circles": "nested",
                     "id": f"k{len(cons) + 1}", "param": pname, "value": round(mm, 9)})
        params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
        return True

    def write_dim(nm, cls, val, handles, phase2=False):
        """One dimension written as constraints and a parameter; False when nothing
        validated. Phase 2 retries a dimension whose curve handles number the curve
        records (the second numbering): the value searches are skipped there — they ran
        in phase 1, and the materialized record curves would only add candidates."""
        pts = point_options(handles, "offset")
        crv = list(dict.fromkeys((("line" if c == "sgLineHandle" else "arc"), h)
                                 for c, h in handles if c in ("sgLineHandle", "sgArcHandle")))
        # a handle whose class wasn't read takes the curve table's, where exactly one fits
        for c, h in handles:
            if c == "" and ((("line", h) in sk.curve_of) != (("arc", h) in sk.curve_of)):
                k = ("line", h) if ("line", h) in sk.curve_of else ("arc", h)
                if k not in crv:
                    crv.append(k)
        if cls in _DISTANCES and not pts and len(crv) == 2 and _stored_as_distance(crv, val):
            cls = "sgAnglDim"
        mm = val * 1000
        con = None
        shifts = _curve_shifts(sk)

        if not phase2 and nm in rounds and rounds[nm][1] in cindex:
            pname = param_name(sk.name, nm)
            cons.append({"type": rounds[nm][0], "c": cindex[rounds[nm][1]], "id": f"k{len(cons) + 1}",
                         "param": pname, "value": round(mm, 9)})
            params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
            return True

        if nm in vertical:
            pid = vertical[nm]
            pi = pidx(pid)
            if pi is not None:
                first, second = (0, pi) if P[pid][0] >= 0 else (pi, 0)
                pname = param_name(sk.name, nm)
                radial = pname + "_radial"
                cons.append({"type": "distance_x", "p": first, "q": second,
                             "id": f"k{len(cons) + 1}", "param": radial, "value": round(abs(mm) / 2, 9)})
                params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
                params.append({"name": radial, "expr": f"{pname} / 2", "model": True, "unit": "mm"})
                return True

        if not phase2 and nm in by_record and write_record_line(nm, mm, by_record[nm]):
            return True
        if not phase2 and nm in gaps and write_gap(nm, abs(mm), gaps[nm]):
            return True
        if not phase2 and nm in turns and write_turn(nm, val, turns[nm]):
            return True
        if not phase2 and nm in between:
            kind, a, b = between[nm]
            # along one axis two classes fit: the one it is stored under stands
            con = (point_distance(cls, a, b) if cls in _DISTANCES[:3] else None) or point_distance(kind, a, b)
            if con is not None:
                pname = param_name(sk.name, nm)
                cons.append({**con, "id": f"k{len(cons) + 1}", "param": pname, "value": round(mm, 9)})
                params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
                return True

        # a line that has a number of its own is no reading of a handle that names none
        named = _named_lines(sk, handles)

        def curve_id(kind, h):
            """The curve record this dimension's handle names. The file numbers curve handles for
            dimensions by its own curve records, which is not always the reader's numbering - the
            same gap _curve_shifts closes for relations. Every branch below re-checks the value
            against the geometry, so a shift only earns a constraint by proving itself against
            the dimension it was read from."""
            for d in shifts:
                cid = sk.curve_of.get((kind, h + d))
                if cid and (d == 0 or cid not in named):
                    return cid
            return sk.curve_of.get((kind, h))

        if origin_horizontal and cls in ("sgLLDist", "sgPntLineDist") and any(kind == "line" and h == 0 for kind, h in crv):
            factor = 2 if nm in sk.diameter_names else 1
            if cls == "sgLLDist":
                other = [sk.curve_of[(kind, h)] for kind, h in crv if h != 0 and (kind, h) in sk.curve_of]
                if len(other) == 1 and other[0].startswith("l") and other[0] in cindex:
                    a, b = sk.lines[int(other[0][1:]) - 1]
                    if abs(P[a][1] - P[b][1]) < TOL:
                        for pid in (a, b):
                            if abs(abs(P[pid][1]) * factor - abs(val)) < 1e-9 and pidx(pid) is not None:
                                con = {"type": "distance_y", "p": 0 if P[pid][1] >= 0 else pidx(pid), "q": pidx(pid) if P[pid][1] >= 0 else 0}
                                break
            else:
                pts = point_options(handles, "offset")
                if len(pts) == 1 and len(pts[0]) == 1:
                    pid = pts[0][0]
                    if abs(abs(P[pid][1]) * factor - abs(val)) < 1e-9 and pidx(pid) is not None:
                        con = {"type": "distance_y", "p": 0 if P[pid][1] >= 0 else pidx(pid), "q": pidx(pid) if P[pid][1] >= 0 else 0}
            if con is not None and factor == 2:
                pname = param_name(sk.name, nm)
                radial = pname + "_radial"
                con.update({"id": f"k{len(cons) + 1}", "param": radial, "value": round(abs(mm) / 2, 9)})
                cons.append(con)
                params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
                params.append({"name": radial, "expr": f"{pname} / 2", "model": True, "unit": "mm"})
                return True
        elif cls == "sgPntPntDist" and len(crv) == 2 and all(kind == "arc" and curve_id(kind, h) for kind, h in crv):
            centres = []
            for kind, h in crv:
                cid = curve_id(kind, h)
                if cid.startswith("a") and 0 < int(cid[1:]) <= len(sk.arcs):
                    centres.append(sk.arcs[int(cid[1:]) - 1][2])
                elif cid.startswith("c") and 0 < int(cid[1:]) <= len(sk.circles):
                    centres.append(sk.circles[int(cid[1:]) - 1][0])
            if len(centres) == 2 and centres[0] != centres[1]:
                con = point_distance(cls, *centres)
        elif cls in ("sgPntPntDist", "sgPntLineDist") and len(crv) == 2 and all(kind == "line" for kind, _h in crv):
            matches = []
            for curve in (crv if cls == "sgPntPntDist" else []):
                cid = curve_id(curve[0], curve[1])
                if cid and cid.startswith("l") and 0 < int(cid[1:]) <= len(sk.lines):
                    a, b = sk.lines[int(cid[1:]) - 1]
                    if abs(math.dist(P[a], P[b]) - val) < 1e-9:
                        matches.append((a, b))
            if len(matches) == 1:
                con = point_distance(cls, *matches[0])
            elif len(crv) == 2 and all(curve_id(*curve) for curve in crv):
                cids = [curve_id(*curve) for curve in crv]
                if cids[0] != cids[1] and all(cid.startswith("l") and cid in cindex for cid in cids):
                    a, b = sk.lines[int(cids[0][1:]) - 1]
                    c, d = sk.lines[int(cids[1][1:]) - 1]
                    pa, pb, pc, pd = P[a], P[b], P[c], P[d]
                    u, v = (pb[0] - pa[0], pb[1] - pa[1]), (pd[0] - pc[0], pd[1] - pc[1])
                    lu, lv = math.hypot(*u), math.hypot(*v)
                    if lu > 0 and lv > 0 and abs(u[0] * v[1] - u[1] * v[0]) <= 1e-9 * lu * lv:
                        for pid in (a, b):
                            distance = abs((P[pid][0] - pc[0]) * v[1] - (P[pid][1] - pc[1]) * v[0]) / lv
                            if abs(distance - abs(val)) < 1e-9 and pidx(pid) is not None:
                                cons.append({"type": "parallel", "a": cindex[cids[0]], "b": cindex[cids[1]], "id": f"k{len(cons) + 1}"})
                                con = {"type": "point_line_distance", "p": pidx(pid), "l": cindex[cids[1]]}
                                break
        elif cls in ("sgPntLineDist", "sgPntPntDist") and len(crv) == 2 and len({k for k, _h in crv}) == 2 \
                and ("line", 0) in crv and ("line", 0) not in sk.curve_of:
            # A "line" handle numbered 0 is the sketch origin: the origin_horizontal branch above
            # already reads it that way. Require the measured distance to match and the centre
            # to be a distinct point that the design can constrain.
            arc = next((c for c in crv if c[0] == "arc"), None)
            centre = None
            if arc and curve_id(*arc):
                cid = curve_id(*arc)
                if cid[0] == "c" and 0 < int(cid[1:]) <= len(sk.circles):
                    centre = sk.circles[int(cid[1:]) - 1][0]
                elif cid[0] == "a" and 0 < int(cid[1:]) <= len(sk.arcs):
                    centre = sk.arcs[int(cid[1:]) - 1][2]
            # A coincident free point is not the fixed sketch origin.
            if centre in P and pidx(centre) not in (None, 0) and abs(math.hypot(*P[centre]) - val) < 1e-9:
                con = {"type": "distance", "p": 0, "q": pidx(centre)}
        elif cls in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist") and not (cls == "sgPntPntDist" and len(crv) == 1):
            for mode in ("offset", "direct", "position", "position1"):
                pts = point_options(handles, mode)
                matches = {}
                if len(pts) == 2 and all(pts):
                    for a, b in ((a, b) for a in pts[0] for b in pts[1]):
                        candidate = point_distance(cls, a, b)
                        if candidate is not None:
                            matches[json.dumps(candidate, sort_keys=True)] = candidate
                if len(matches) == 1:
                    con = next(iter(matches.values()))
                if matches:
                    break
        elif cls == "sgCircleDim" and len(crv) == 1 and crv[0][0] == "arc" and crv[0] in sk.curve_of:
            cid = sk.curve_of[crv[0]]
            c = curves[cindex[cid]]
            r = c.get("r")
            if r is None:  # an arc: its radius from its points
                ctr = [k for k, v in index.items() if v == c["c"]]
                st = [k for k, v in index.items() if v == c["a"]]
                r = math.hypot(P[st[0]][0] - P[ctr[0]][0], P[st[0]][1] - P[ctr[0]][1]) * 1000 if ctr and st else None
            if r is not None and abs(r - mm) < 1e-6:
                con = {"type": "radius", "c": cindex[cid]}
            elif r is not None and abs(2 * r - mm) < 1e-6:
                con = {"type": "diameter", "c": cindex[cid]}
        elif cls == "sgPntLineDist" and len(crv) == 2 and {kind for kind, _h in crv} == {"arc", "line"} and all((kind, h) in sk.curve_of for kind, h in crv):
            arc_key = next(key for key in crv if key[0] == "arc")
            line_key = next(key for key in crv if key[0] == "line")
            arc_cid, line_cid = sk.curve_of[arc_key], sk.curve_of[line_key]
            if arc_cid.startswith("a") and 0 < int(arc_cid[1:]) <= len(sk.arcs):
                centre = sk.arcs[int(arc_cid[1:]) - 1][2]
            elif arc_cid.startswith("c") and 0 < int(arc_cid[1:]) <= len(sk.circles):
                centre = sk.circles[int(arc_cid[1:]) - 1][0]
            else:
                centre = None
            if centre is not None and line_cid.startswith("l") and line_cid in cindex:
                a, b = sk.lines[int(line_cid[1:]) - 1]
                pa, pb, p = P[a], P[b], P[centre]
                dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                length = math.hypot(dx, dy)
                distance = abs((p[0] - pa[0]) * dy - (p[1] - pa[1]) * dx) / length if length else -1
                if abs(distance - val) < 1e-9 and pidx(centre) is not None:
                    con = {"type": "point_line_distance", "p": pidx(centre), "l": cindex[line_cid]}
        elif cls in ("sgPntLineDist", "sgPntPntDist") and len(crv) == 1 and crv[0][0] == "line" and sum(c == "sgPointHandle" for c, _h in handles) == 1:
            for mode in ("offset", "direct", "position", "position1"):
                pts = point_options(handles, mode)
                matches = {}
                for options in pts:
                    for pid in options:
                        for kind, hid in crv:
                            if kind != "line" or (kind, hid) not in sk.curve_of:
                                continue
                            cid = sk.curve_of[(kind, hid)]
                            if cid not in cindex:
                                continue
                            a, b = sk.lines[int(cid[1:]) - 1]
                            pa, pb = P[a], P[b]
                            dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                            length = math.hypot(dx, dy)
                            distance = abs((P[pid][0] - pa[0]) * dy - (P[pid][1] - pa[1]) * dx) / length if length else -1
                            pi = pidx(pid)
                            if pi is not None and abs(distance - val) < 1e-9:
                                candidate = {"type": "point_line_distance", "p": pi, "l": cindex[cid]}
                                matches[json.dumps(candidate, sort_keys=True)] = candidate
                if len(matches) == 1:
                    con = next(iter(matches.values()))
                if matches:
                    break
            if con is None and not matches and not phase2:
                # Dimension handles can be shifted relative to the emitted curve
                # table. Accept a shifted line only when the saved distance
                # identifies one point/line pair for the same point numbering.
                for mode in ("offset", "direct", "position", "position1"):
                    matches = {}
                    for options in point_options(handles, mode):
                        for pid in options:
                            for shift in shifts:
                                cid = sk.curve_of.get(("line", crv[0][1] + shift))
                                if not cid or not cid.startswith("l") or cid not in cindex or pidx(pid) is None \
                                        or shift and cid in named:
                                    continue
                                n = int(cid[1:]) - 1
                                if not 0 <= n < len(sk.lines):
                                    continue
                                a, b = sk.lines[n]
                                pa, pb, p = P[a], P[b], P[pid]
                                dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                                length = math.hypot(dx, dy)
                                if length and abs(abs((p[0] - pa[0]) * dy - (p[1] - pa[1]) * dx) / length - val) < 1e-9:
                                    candidate = {"type": "point_line_distance", "p": pidx(pid), "l": cindex[cid]}
                                    matches[tuple(sorted(candidate.items()))] = candidate
                    if matches:
                        if len(matches) == 1:
                            con = next(iter(matches.values()))
                        break
        elif cls == "sgAnglDim" and len(crv) == 2 and all(kind == "line" and (kind, h) in sk.curve_of for kind, h in crv):
            cids = [sk.curve_of[c] for c in crv]
            if (math.isfinite(val) and 0 < val < 2 * math.pi and cids[0] != cids[1]
                    and all(cid.startswith("l") and cid in cindex for cid in cids)):
                fit = _angle_fit(*(tuple(P[q] for q in sk.lines[int(cid[1:]) - 1]) for cid in cids), val)
                if fit:
                    a, b = cids[::-1] if fit[0] else cids
                    con = {"type": "angle", "a": cindex[a], "b": cindex[b], "flip": fit[1]}
        elif cls == "sgLLDist" and len(crv) == 2 and all(c in sk.curve_of for c in crv):
            cids = [sk.curve_of[c] for c in crv]
            if cids[0] != cids[1] and all(cid.startswith("l") and cid in cindex for cid in cids):
                a, b = sk.lines[int(cids[0][1:]) - 1]
                c, d = sk.lines[int(cids[1][1:]) - 1]
                pa, pb, pc, pd = P[a], P[b], P[c], P[d]
                u = (pb[0] - pa[0], pb[1] - pa[1])
                v = (pd[0] - pc[0], pd[1] - pc[1])
                lu, lv = math.hypot(*u), math.hypot(*v)
                parallel = lu > 0 and lv > 0 and abs(u[0] * v[1] - u[1] * v[0]) <= 1e-9 * lu * lv
                if parallel:
                    for pid in (a, b):
                        distance = abs((P[pid][0] - pc[0]) * v[1] - (P[pid][1] - pc[1]) * v[0]) / lv
                        if abs(distance - abs(val)) < 1e-9:
                            cons.append({"type": "parallel", "a": cindex[cids[0]], "b": cindex[cids[1]],
                                         "id": f"k{len(cons) + 1}"})
                            con = {"type": "point_line_distance", "p": pidx(pid), "l": cindex[cids[1]]}
                            break
        elif cls == "sgSkOffsetDim":
            pname = param_name(sk.name, nm)
            off, loop, sources = _offset_constraints(sk, index, cindex, val, pname, offset_done)
            if not off:
                off, loop, sources = _capped_offset_constraints(sk, index, cindex, val, pname, offset_done)
            if off:
                sk.offsets.append({"loop": loop, "sources": sources, "param": pname, "value": round(mm, 9)})
                for c in off:
                    c["id"] = f"k{len(cons) + 1}"
                    cons.append(c)
                params.append({"name": pname, "expr": repr(round(mm, 9)), "model": True, "unit": "mm"})
                return True
        if not phase2 and con is None and cls in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist") \
                and sum(c == "sgPointHandle" for c, _h in handles) == 2:
            # the handles resolved to no points that fit: the pair is found by the saved value —
            # two emitted point positions at exactly that measure, and only one such pair
            reps = {}
            for pid in sorted(P):
                if pidx(pid) is not None:
                    reps.setdefault((round(P[pid][0], 9), round(P[pid][1], 9)), pid)
            ids = [reps[k] for k in sorted(reps)]
            matches = []
            for x in range(len(ids)):
                for y in range(x + 1, len(ids)):
                    a, b = ids[x], ids[y]
                    (ax, ay), (bx, by) = P[a], P[b]
                    meas = (math.hypot(bx - ax, by - ay) if cls == "sgPntPntDist"
                            else abs(bx - ax) if cls == "sgPntPntHorDist" else abs(by - ay))
                    if abs(meas - val) < 1e-9:
                        matches.append((a, b))
            if len(matches) == 1:
                con = point_distance(cls, *matches[0])
        if not phase2 and con is None and cls == "sgCircleDim":
            # the handle named no arc that reads: the arc is found by the saved value — one
            # emitted arc or circle with exactly that radius or diameter (a duplicated arc
            # names one geometry, not an ambiguity)
            matches = {}
            for n, c in enumerate(curves):
                r = c.get("r")
                if r is None and c.get("type") == "arc":
                    ctr = [k for k, v in index.items() if v == c["c"]]
                    st = [k for k, v in index.items() if v == c["a"]]
                    r = (math.hypot(P[st[0]][0] - P[ctr[0]][0], P[st[0]][1] - P[ctr[0]][1]) * 1000
                         if ctr and st else None)
                if r is None or not (abs(r - mm) < 1e-6 or abs(2 * r - mm) < 1e-6):
                    continue
                ctr = [k for k, v in index.items() if v == c["c"]]
                if not ctr:
                    continue
                sig = (round(P[ctr[0]][0], 9), round(P[ctr[0]][1], 9), round(r, 9))
                matches.setdefault(sig, (c["id"], "radius" if abs(r - mm) < 1e-6 else "diameter"))
            if len(matches) == 1:
                cid, kind = next(iter(matches.values()))
                con = {"type": kind, "c": cindex[cid]}
        if not phase2 and con is None and cls == "sgLLDist" and len(crv) == 2:
            # the handles named no lines read, or lines that don't fit: the pair is found by the
            # saved value instead — two emitted lines exactly parallel at exactly that distance,
            # and only one such pair
            matches = []
            seen_sigs = set()
            for i in range(len(sk.lines)):
                for j in range(i + 1, len(sk.lines)):
                    if f"l{i + 1}" not in cindex or f"l{j + 1}" not in cindex:
                        continue
                    a, b = sk.lines[i]
                    c, d = sk.lines[j]
                    pa, pb, pc, pd = P[a], P[b], P[c], P[d]
                    u = (pb[0] - pa[0], pb[1] - pa[1])
                    v = (pd[0] - pc[0], pd[1] - pc[1])
                    lu, lv = math.hypot(*u), math.hypot(*v)
                    if not (lu > 0 and lv > 0 and abs(u[0] * v[1] - u[1] * v[0]) <= 1e-9 * lu * lv):
                        continue
                    distances = [abs((P[pid][0] - pc[0]) * v[1] - (P[pid][1] - pc[1]) * v[0]) / lv for pid in (a, b)]
                    if all(abs(distance - abs(val)) < 1e-9 for distance in distances):
                        pid = next((pid for pid in (a, b) if pidx(pid) is not None), None)
                        if pid is not None:
                            # a relation can materialise the pair again as an overlay curve:
                            # the same lines under a second id is one reading, not an ambiguity
                            sig = json.dumps((sorted(pa), sorted(pb), sorted(pc), sorted(pd), pid))
                            if sig not in seen_sigs:
                                seen_sigs.add(sig)
                                matches.append((i, j, pid))
            if len(matches) == 1:
                i, j, pid = matches[0]
                cons.append({"type": "parallel", "a": cindex[f"l{i + 1}"], "b": cindex[f"l{j + 1}"],
                             "id": f"k{len(cons) + 1}"})
                con = {"type": "point_line_distance", "p": pidx(pid), "l": cindex[f"l{j + 1}"]}
        if con is None:
            con = _recorded_axis_distance(sk, cls, val, handles, index)
        if con is None:
            con = _recorded_point_axis_distance(sk, cls, val, handles, index)
        if con is None:
            return False
        pname = param_name(sk.name, nm)
        is_angle = cls == "sgAnglDim"
        con.update({"id": f"k{len(cons) + 1}", "param": pname, "value": val if is_angle else round(mm, 9)})
        cons.append(con)
        params.append({"name": pname, "expr": f"{round(math.degrees(val), 9)} deg" if is_angle else repr(round(mm, 9)),
                       "model": True, "unit": "deg" if is_angle else "mm"})
        return True

    unwritten = []
    for nm, cls, val, handles in sk.dims:
        if not write_dim(nm, cls, val, handles):
            unwritten.append((nm, cls, val, handles))
    cindex = {c["id"]: n for n, c in enumerate(curves)}
    # phase 2: the curve records' own numbering, per dimension — the record curves are
    # materialized as construction from the file's own endpoints and overlaid for this
    # dimension's handles only, so no other dimension's reading can change
    remaining = []
    for nm, cls, val, handles in unwritten:
        overlay = {}
        for c, h in handles:
            if c not in ("sgLineHandle", "sgArcHandle"):
                continue
            kind = "line" if c == "sgLineHandle" else "arc"
            key = (kind, h)
            if key not in sk.srec_geom:
                continue
            if key not in sk.srec_of:
                geom = sk.srec_geom[key]
                if kind == "line":
                    pa, pc = geom[0], geom[1]
                    if pa not in index or pc not in index:
                        continue
                    cid = _recovered_line(sk, curves, index, pa, pc)
                else:
                    pa, pc, pk = geom
                    if pa not in index or pc not in index or pk not in index:
                        continue
                    a2, c2 = _arc_ends(sk, pa, pc, pk)
                    sk.arcs.append((pa, pc, pk))
                    sk.construction_arcs.add(len(sk.arcs) - 1)
                    cid = f"a{len(sk.arcs)}"
                    curves.append({"a": index[a2], "b": index[c2], "c": index[pk], "construction": True,
                                   "id": cid, "type": "arc"})
                sk.srec_of[key] = cid
                cindex.setdefault(cid, len(curves) - 1)
            overlay[key] = sk.srec_of[key]
        written = False
        if overlay:
            saved = {k: sk.curve_of.get(k) for k in overlay}
            had = {k: k in sk.curve_of for k in overlay}
            sk.curve_of.update(overlay)
            written = write_dim(nm, cls, val, handles, phase2=True)
            for k in overlay:
                if had[k]:
                    sk.curve_of[k] = saved[k]
                else:
                    del sk.curve_of[k]
        if not written:
            remaining.append((nm, cls, val, handles))
    # A raw-position reading is the last resort. Earlier searches can resolve
    # the same distance to a different pair, and their results must be kept.
    by_position = _record_position_dimensions(sk, P, remaining)
    for nm, cls, val, handles in remaining:
        con = None
        if (raw_preferred and cls in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist")
                and len(handles) == 2 and all(c == "sgPointHandle" for c, _ in handles)):
            pts = point_options(handles, "rawpos")
            if len(pts) == 2 and all(pts) and not _are_arc_endpoints(sk, pts[0][0], pts[1][0]):
                con = point_distance(cls, pts[0][0], pts[1][0])
        if con is None and nm in by_position:
            kind, points, lines = by_position[nm]
            if not lines:
                con = point_distance(kind, *points)
            else:
                pid = points[0] if points else sk.lines[int(lines[0][1:]) - 1][0]
                if pidx(pid) is not None and all(cid in cindex for cid in lines):
                    if not points:
                        cons.append({"type": "parallel", "a": cindex[lines[0]], "b": cindex[lines[1]], "id": f"k{len(cons) + 1}"})
                    con = {"type": "point_line_distance", "p": pidx(pid), "l": cindex[lines[-1]]}
        if con is not None:
            pname = param_name(sk.name, nm)
            con.update({"id": f"k{len(cons) + 1}", "param": pname, "value": round(val * 1000, 9)})
            cons.append(con)
            params.append({"name": pname, "expr": repr(round(val * 1000, 9)), "model": True, "unit": "mm"})
        else:
            sk.dims_skipped.append(f"{nm} ({cls})")
    relations = relation_constraints(sk, index, curves)
    _mark_parallel_angles_reference(cons, relations)
    for con in relations:
        con["id"] = f"k{len(cons) + 1}"
        cons.append(con)
    sk.patterns = []
    for nm, n in sk.counts.items():
        if all(nm != d[0] for d in sk.dims):
            _write_pattern(sk, P, index, cindex, nm, n, cons, params)
    return cons, params


def _full_turn(P: dict, rows: list, count: int) -> tuple | None:
    """How rows of curves, each its points' ids, go round a full circle in `count` equal steps: (step,
    centre, [(copy, point of the first, point of the copy)]); None where they do not."""
    first = P[rows[0][0][0]]
    for q in rows[0][1]:
        for step in (2 * math.pi / count, -2 * math.pi / count):
            # the centre that turns the first curve's first point onto this one
            (ax, ay), (bx, by), k = first, P[q], 1 / math.tan(step / 2)
            cx, cy = (ax + bx - (by - ay) * k) / 2, (ay + by + (bx - ax) * k) / 2
            pairs = []
            for row in rows:
                for i, ids in enumerate(row[1:], 1):
                    co, si, left = math.cos(i * step), math.sin(i * step), list(ids)
                    for a in row[0]:
                        x, y = P[a][0] - cx, P[a][1] - cy
                        at = cx + co * x - si * y, cy + si * x + co * y
                        b = next((b for b in left if math.dist(P[b], at) < 1e-8), None)
                        if b is not None:
                            left.remove(b)
                            pairs.append((i, a, b))
            if len(pairs) == sum(len(ids) for row in rows for ids in row[1:]):
                return step, (cx, cy), list(dict.fromkeys(pairs))
    return None


def _write_pattern(sk: Sketch, P: dict, index: dict, cindex: dict, name: str, count: int, cons: list, params: list) -> None:
    """A circular sketch pattern with its number of copies as a parameter. The file links each
    curve of the pattern to each of its copies in turn, and the last copy to the first (relation
    57). Written only where every such curve has one copy fewer than the number the parameter holds,
    and all are the first ones turned by equal steps of a full circle about one point of the sketch."""
    copies = {}
    for t, groups in sk.relations:
        for (a, b) in (g for g in groups if t == 57 and len(g) == 2):
            if a not in copies and all(a not in v for v in copies.values()):
                copies[a] = []
            if a in copies and b not in copies[a]:
                copies[a].append(b)
    copies = {a: v for a, v in copies.items() if len(v) == count - 1}
    if not copies or sum(n == count for nm, n in sk.counts.items() if all(nm != d[0] for d in sk.dims)) != 1:
        return
    rows = [[sk.curve_of.get(h) for h in (a, *v)] for a, v in copies.items()]
    flat = [c for row in rows for c in row]
    if any(c not in cindex for c in flat) or len(set(flat)) != len(flat):
        return

    def points(cid):
        n = int(cid[1:]) - 1
        return ([sk.circles[n][0]] if cid[0] == "c" else list(sk.arcs[n][2:] + sk.arcs[n][:2]) if cid[0] == "a"
                else list(sk.lines[n]))
    if any(row[0][0] != c[0] for row in rows for c in row) or any(
            abs(sk.circles[int(c[1:]) - 1][1] - sk.circles[int(row[0][1:]) - 1][1]) > 1e-9 for row in rows if row[0][0] == "c" for c in row):
        return

    found = _full_turn(P, [[points(c) for c in row] for row in rows], count)
    if found is None:
        return
    step, centre, pairs = found
    held = [pid for pid in P if pid in index and math.dist(P[pid], centre) < 1e-8]
    if not held:
        return
    ends = [index[b] for _i, _a, b in pairs]
    if len(set(ends)) != len(ends) or set(ends) & {index[a] for _i, a, _b in pairs} or 0 in ends:
        return          # copies that share a corner
    middle = 0 if any(index[pid] == 0 for pid in held) else min(held, key=lambda pid: (index[pid], pid))
    pname = param_name(sk.name, name)
    orbit = {cindex[c]: r for r, row in enumerate(rows) for c in row}
    cons[:] = [c for c in cons if not (c["type"] == "equal" and orbit.get(c["a"], -1) == orbit.get(c["b"], -2))]
    for k, c in enumerate(cons):
        c["id"] = f"k{k + 1}"
    instances = []
    for i in range(1, count):
        ids = []
        for con in ([{"type": "pattern_point", "p": index[a], "q": index[b], "center": index[middle] if middle else 0,
                      "angle": i * step, "offset": [0.0, 0.0], "directions": [None, None]} for j, a, b in pairs if j == i]
                    + [{"type": "pattern_radius", "a": cindex[row[0]], "b": cindex[row[i]]} for row in rows if row[0][0] == "c"]):
            ids.append(f"k{len(cons) + 1}")
            cons.append({**con, "id": ids[-1]})
        instances.append({"constraints": ids, "curves": [row[i] for row in rows], "index": [i, 0],
                          "points": [[f"p{a}" if index[a] else "origin", f"p{b}"] for j, a, b in pairs if j == i]})
    sk.patterns.append({"id": f"pat{len(sk.patterns) + 1}", "entities": [row[0] for row in rows], "instances": instances,
                        "count_expression": pname,
                        "kind": {"type": "circular", "center": middle, "count": count, "angle": 360.0,
                                 "alignment": "right", "reversed": step < 0}})
    params.append({"name": pname, "expr": str(count), "model": True, "unit": ""})


def _offset_constraints(sk: Sketch, index: dict, cindex: dict, val: float, pname: str, done: set) -> list:
    """An offset (`sgSkOffsetDim`, Sketch > Offset Entities) as SolidCraft constraints, which has
    no offset of its own. The offset curves are those no relation or dimension names (the offset
    holds them); each must lie `val` from a named curve: a line parallel to its partner at that
    distance, an arc concentric with its partner, radius `val` larger or smaller. Written as
    parallel + point-line distance (driven by the offset's parameter) and concentric, plus
    tangent where an offset arc meets an offset line smoothly. Nothing if any offset curve has
    no partner."""
    if not math.isfinite(val) or val <= 1e-7:
        return [], [], []
    P = sk.points
    named = set()
    for _t, groups in sk.relations:
        for g in groups:
            named.update(sk.curve_of.get(x) for x in g if x[0] != "point")
    for _nm, _cls, _v, hs in sk.dims:
        named.update(sk.curve_of.get(("line" if c == "sgLineHandle" else "arc", h)) for c, h in hs
                     if c in ("sgLineHandle", "sgArcHandle"))
    lines = {f"l{n + 1}": ln for n, ln in enumerate(sk.lines) if n not in sk.construction}
    arcs = {f"a{n + 1}": (P[a3[2]], math.dist(P[a3[0]], P[a3[2]])) for n, a3 in enumerate(sk.arcs)}
    arcs.update({f"c{n + 1}": (P[c], r) for n, (c, r) in enumerate(sk.circles)})
    unnamed = {k for k in list(lines) + list(arcs) if k not in named and k not in done and k in cindex}
    if not unnamed:
        return [], [], []
    # the whole loop an unnamed curve is on is the offset (a relation can still name one of its
    # curves, e.g. equal to another line)
    free = []
    for ids, _poly in _loops(sk):
        if unnamed & set(ids):
            free += [k for k in ids if k not in done and k in cindex]
    free += [k for k in sorted(unnamed) if k not in free]
    named = {k for k in list(lines) + list(arcs)} - set(free)
    T = 1e-7

    def dist_pl(p, ln):
        (ax, ay), (bx, by) = P[ln[0]], P[ln[1]]
        L = math.hypot(bx - ax, by - ay)
        return abs((p[0] - ax) * (by - ay) - (p[1] - ay) * (bx - ax)) / L if L else -1

    out, sources = [], []
    for k in free:
        partner = None
        if k in lines:
            a, b = lines[k]
            u = (P[b][0] - P[a][0], P[b][1] - P[a][1])
            lu = math.hypot(*u)
            matches = []
            for k2, ln2 in lines.items():
                if k2 not in named:
                    continue
                p, q = (P[i] for i in ln2)
                v = (q[0] - p[0], q[1] - p[1])
                lv = math.hypot(*v)
                if (lu > T and lv > T and abs(u[0]*v[1] - u[1]*v[0]) <= 1e-9*lu*lv
                        and abs(dist_pl(P[a], ln2) - val) < T and abs(dist_pl(P[b], ln2) - val) < T):
                    matches.append(k2)
            if len(matches) == 1:
                partner = matches[0]
            if partner is None:
                return [], [], []
            sources.append(partner)
            out += [{"type": "parallel", "a": cindex[k], "b": cindex[partner]},
                    {"type": "point_line_distance", "p": index[a], "l": cindex[partner], "param": pname,
                     "value": round(val * 1000, 9)}]
        else:
            c, r = arcs[k]
            matches = [k2 for k2, (c2, r2) in arcs.items()
                       if k2 in named and math.dist(c, c2) < T and abs(abs(r - r2) - val) < T]
            if len(matches) == 1:
                partner = matches[0]
            if partner is None:
                return [], [], []
            sources.append(partner)
            out.append({"type": "concentric", "a": cindex[k], "b": cindex[partner]})
            if k[0] == "a":
                n = int(k[1:]) - 1
                s0, e0, ctr = sk.arcs[n]
                for kl, (la, lb) in lines.items():
                    if kl not in free:
                        continue
                    for end in (s0, e0):
                        if end in (la, lb) and abs(dist_pl(P[ctr], (la, lb)) - r) < T:
                            out.append({"type": "tangent", "a": cindex[k], "b": cindex[kl]})
    done.update(free)
    return out, free, sources


def _capped_offset_constraints(sk: Sketch, index: dict, cindex: dict, val: float, pname: str, done: set) -> tuple:
    """Read a single open offset closed by two straight caps.

    The profile must consist of two corresponding paths and their caps. Every
    curve must have one geometric partner at the saved distance. Driving
    dimensions must identify only one of the paths as the source.
    """
    t = 1e-7
    empty = ([], [], [])
    if not math.isfinite(val) or val <= t or done or sk.circles or \
            sum(cls == "sgSkOffsetDim" for _, cls, _, _ in sk.dims) != 1:
        return empty
    p = sk.points
    lines = {f"l{i+1}": ln for i, ln in enumerate(sk.lines) if i not in sk.construction}
    arcs = {f"a{i+1}": arc for i, arc in enumerate(sk.arcs) if i not in sk.construction_arcs}
    keys = set(lines) | set(arcs)
    if not 4 <= len(keys) <= 64 or not keys <= cindex.keys():
        return empty
    loops = _loops(sk)
    if len(loops) != 1 or len(loops[0][0]) != len(keys) or set(loops[0][0]) != keys:
        return empty

    def line_match(l1, l2):
        a, b, c, d = (p[i] for i in (*l1, *l2))
        u = (b[0]-a[0], b[1]-a[1]); v = (d[0]-c[0], d[1]-c[1])
        lu, lv = math.hypot(*u), math.hypot(*v)
        if min(lu, lv) <= t or abs(u[0]*v[1]-u[1]*v[0]) > t*lu*lv:
            return False
        if any(abs(abs((z[0]-a[0])*u[1]-(z[1]-a[1])*u[0])/lu-val) > t for z in (c, d)):
            return False
        ts = [((z[0]-a[0])*u[0]+(z[1]-a[1])*u[1])/lu for z in (c, d)]
        return min(lu, max(ts))-max(0., min(ts)) > t

    matches = {k: [] for k in keys}
    for k, ln in lines.items():
        for k2, ln2 in lines.items():
            if k < k2 and line_match(ln, ln2) and line_match(ln2, ln):
                matches[k].append(k2); matches[k2].append(k)
    for k, (a, _, c) in arcs.items():
        for k2, (a2, _, c2) in arcs.items():
            if k < k2 and math.dist(p[c], p[c2]) < t and \
                    abs(abs(math.dist(p[a], p[c])-math.dist(p[a2], p[c2]))-val) < t:
                matches[k].append(k2); matches[k2].append(k)
    if any(len(v) > 1 for v in matches.values()):
        return empty
    caps = {k for k, v in matches.items() if not v}
    if len(caps) != 2 or not caps <= lines.keys() or \
            any(abs(math.dist(p[lines[k][0]], p[lines[k][1]])-val) > t for k in caps):
        return empty
    ends = {k: {tuple(round(v, 9) for v in p[i]) for i in (lines[k] if k in lines else arcs[k][:2])}
            for k in keys}
    pending, components = keys - caps, []
    while pending:
        todo, comp = [min(pending)], set()
        while todo:
            k = todo.pop()
            if k in comp:
                continue
            comp.add(k)
            todo.extend(n for n in pending-comp if ends[k] & ends[n])
        pending -= comp; components.append(comp)
    if len(components) != 2 or len(components[0]) != len(components[1]) or \
            any(matches[k][0] not in components[1] for k in components[0]):
        return empty
    if any(not all(any(ends[cap] & ends[k] for k in comp) for comp in components) for cap in caps):
        return empty
    for k in components[0]:
        for k2 in components[0] - {k}:
            if bool(ends[k] & ends[k2]) != bool(ends[matches[k][0]] & ends[matches[k2][0]]):
                return empty
    dim_curves = set()
    for _, cls, _, handles in sk.dims:
        if cls != "sgSkOffsetDim":
            dim_curves.update(sk.curve_of.get(("line" if kind == "sgLineHandle" else "arc", h))
                              for kind, h in handles if kind in ("sgLineHandle", "sgArcHandle"))
    scores = [len(comp & dim_curves) for comp in components]
    if min(scores) != 0 or max(scores) == 0 or caps & dim_curves:
        return empty
    target = components[1-scores.index(max(scores))]
    out, sources = [], []
    tangent_arcs = set()
    for k in sorted(target):
        partner = matches[k][0]
        sources.append(partner)
        if k in lines:
            out += [{"type": "parallel", "a": cindex[k], "b": cindex[partner]},
                    {"type": "point_line_distance", "p": index[lines[k][0]], "l": cindex[partner],
                     "param": pname, "value": round(val*1000, 9)}]
        else:
            out.append({"type": "concentric", "a": cindex[k], "b": cindex[partner]})
            a, _, ctr = arcs[k]; radius = math.dist(p[a], p[ctr])
            for k2 in sorted(target & lines.keys()):
                l1, l2 = lines[k2]
                if ends[k] & ends[k2]:
                    u, v = p[l1], p[l2]; length = math.dist(u, v)
                    distance = abs((p[ctr][0]-u[0])*(v[1]-u[1])-(p[ctr][1]-u[1])*(v[0]-u[0]))/length if length else -1
                    if abs(distance-radius) < t:
                        out.append({"type": "tangent", "a": cindex[k], "b": cindex[k2]})
                        tangent_arcs.add(k)
    # Concentricity and a tangent offset line determine an arc's radius.
    # An isolated arc would leave the saved offset distance undriven.
    if not (target & lines.keys()) or not (target & arcs.keys()) <= tangent_arcs:
        return empty
    done.update(target)
    return out, sorted(target), sources


def _relation_constraints_mode(sk: Sketch, index: dict, curves: list, point_mode: str, tol: float = 1e-9,
                               cdelta: int = 0, stable: bool = False, stable_map: dict | None = None) -> list:
    """The sketch's relations as SolidCraft constraints. Types decoded (checked on the sample
    sets): 4 horizontal, 5 vertical, 6 tangent, 7 parallel, 8 perpendicular, 9 coincident / point
    on a curve, 12 midpoint, 13 a point at two lines' intersection, 14 and 57 equal, 27 collinear,
    28 concentric, 11 symmetric about a line, 25 / 26 two points level or plumb. A relation is
    written only when everything it names was read and it holds in the sketch as read; the rest
    are counted in sk.relations_skipped."""
    P = sk.points
    order = sk.point_order or list(sk.points)
    cindex = {c["id"]: n for n, c in enumerate(curves)}
    T = tol
    out = []
    sk.relations_skipped = 0
    # why each relation was not written: ('handle',) its operands didn't resolve, ('geometry',)
    # it doesn't hold in the sketch as read, ('type',) an undecoded relation kind — measured
    # against the files so the next relation class to decode is visible.
    dropped = collections.Counter()
    sk.relations_dropped = dropped

    def ent(kind, hid, mode="offset"):
        if kind == "point":
            pid = (hid + 1 + getattr(sk, "handle_shift", 0) if mode == "offset" else hid if mode == "direct" else
                   order[hid] if mode == "position" and hid < len(order) else
                   order[hid - 1] if mode == "position1" and 0 < hid <= len(order) else
                   sk.raw_point_ids[hid] if mode == "rawpos" and hid < len(sk.raw_point_ids) else None)
            if pid not in P or pid not in index:
                return None
            return ("point", index[pid], P[pid])
        use_rec = stable_map.get((kind, hid), stable) if stable_map is not None else stable
        key = (sk.srec_of.get((kind, hid)) if use_rec else sk.curve_of.get((kind, hid + cdelta)))
        if not key or key not in cindex:
            return None
        n = int(key[1:]) - 1
        if key[0] == "l":
            a, b = sk.lines[n]
            return ("line", cindex[key], (P[a], P[b]))
        if key[0] == "a":
            a, b, c = sk.arcs[n]
            return ("arc", cindex[key], (P[c], math.dist(P[a], P[c])))
        c, r = sk.circles[n]
        return ("arc", cindex[key], (P[c], r))

    def dv(l):
        return (l[1][0] - l[0][0], l[1][1] - l[0][1])

    def on_line(p, l):
        d = dv(l)
        n = math.hypot(*d)
        return n > T and abs((p[0] - l[0][0]) * d[1] - (p[1] - l[0][1]) * d[0]) <= T * n

    def cross_dot(l1, l2):
        u, v = dv(l1), dv(l2)
        n = math.hypot(*u) * math.hypot(*v)
        return (abs(u[0] * v[1] - u[1] * v[0]) / n, abs(u[0] * v[0] + u[1] * v[1]) / n) if n else (1, 1)

    for t, groups in sk.relations:
        for g in groups:
            es = [ent(k, h, point_mode) for k, h in g]
            if not es or any(e is None for e in es):
                dropped[(t, "handle")] += 1
                sk.relations_skipped += 1
                continue
            kinds = [e[0] for e in es]
            L = [e for e in es if e[0] == "line"]
            A = [e for e in es if e[0] == "arc"]
            Pp = [e for e in es if e[0] == "point"]
            con = None
            if t in (4, 5) and L and len(es) == len(L):
                # horizontal / vertical on one or more lines: the file can store the relation
                # with several lines in one group (measured on the Idea parts); each named line
                # takes its own constraint, and every one must hold as read
                axis = 1 if t == 4 else 0
                if all(abs(dv(l[2])[axis]) < T for l in L):
                    con = [{"type": "horizontal" if t == 4 else "vertical", "l": l[1]} for l in L]
            elif t == 6 and len(es) == 2 and not Pp:
                if len(A) == 1 and len(L) == 1:
                    (c, r), l = A[0][2], L[0][2]
                    d = dv(l); n = math.hypot(*d)
                    if n and abs(abs((c[0] - l[0][0]) * d[1] - (c[1] - l[0][1]) * d[0]) / n - r) < T:
                        con = [{"type": "tangent", "a": es[0][1], "b": es[1][1]}]
                elif len(A) == 2:
                    dist = math.dist(A[0][2][0], A[1][2][0])
                    if abs(dist - (A[0][2][1] + A[1][2][1])) < T or abs(dist - abs(A[0][2][1] - A[1][2][1])) < T:
                        con = [{"type": "tangent", "a": es[0][1], "b": es[1][1]}]
            elif t in (7, 8, 27) and len(L) == 2 and len(es) == 2:
                c_, d_ = cross_dot(L[0][2], L[1][2])
                if t == 7 and c_ < T:
                    con = [{"type": "parallel", "a": L[0][1], "b": L[1][1]}]
                elif t == 8 and d_ < T:
                    con = [{"type": "perpendicular", "a": L[0][1], "b": L[1][1]}]
                elif t == 27 and c_ < T and on_line(L[1][2][0], L[0][2]):
                    con = [{"type": "collinear", "a": L[0][1], "b": L[1][1]}]
            elif t in (14, 56, 57) and len(es) == 2 and not Pp:
                if len(L) == 2:
                    if abs(math.hypot(*dv(L[0][2])) - math.hypot(*dv(L[1][2]))) < T:
                        con = [{"type": "equal", "a": L[0][1], "b": L[1][1]}]
                elif len(A) == 2 and abs(A[0][2][1] - A[1][2][1]) < T:
                    con = [{"type": "equal", "a": A[0][1], "b": A[1][1]}]
            elif t == 28 and len(A) == 2 and len(es) == 2 and math.dist(A[0][2][0], A[1][2][0]) < T:
                con = [{"type": "concentric", "a": A[0][1], "b": A[1][1]}]
            elif t in (9, 12) and len(es) == 2:
                if len(Pp) == 2 and math.dist(Pp[0][2], Pp[1][2]) < T and Pp[0][1] != Pp[1][1]:
                    con = [{"type": "coincident", "p": Pp[0][1], "q": Pp[1][1]}]
                elif len(Pp) == 1 and len(L) == 1 and on_line(Pp[0][2], L[0][2]):
                    m = ((L[0][2][0][0] + L[0][2][1][0]) / 2, (L[0][2][0][1] + L[0][2][1][1]) / 2)
                    if t == 12 and math.dist(Pp[0][2], m) < T:
                        con = [{"type": "midpoint", "p": Pp[0][1], "l": L[0][1]}]
                    else:
                        con = [{"type": "point_on_curve", "p": Pp[0][1], "c": L[0][1]}]
                elif len(Pp) == 1 and len(A) == 1 and abs(math.dist(Pp[0][2], A[0][2][0]) - A[0][2][1]) < T:
                    con = [{"type": "point_on_curve", "p": Pp[0][1], "c": A[0][1]}]
            elif t == 13 and len(Pp) == 1 and len(L) + len(A) == 2 and len(es) == 3 \
                    and all(on_line(Pp[0][2], l[2]) for l in L) \
                    and all(abs(math.dist(Pp[0][2], a[2][0]) - a[2][1]) < T for a in A):
                # a point at two curves' intersection: on both lines and/or arcs
                con = [{"type": "point_on_curve", "p": Pp[0][1], "c": x[1], "meet": True} for x in L + A]
            elif t == 11 and len(Pp) == 2 and len(L) == 1:
                a, b = Pp[0][2], Pp[1][2]
                m = ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
                ab = (b[0] - a[0], b[1] - a[1]); d = dv(L[0][2])
                if on_line(m, L[0][2]) and abs(ab[0] * d[0] + ab[1] * d[1]) < T * max(math.hypot(*ab), T) * math.hypot(*d):
                    con = [{"type": "symmetric", "p": Pp[0][1], "q": Pp[1][1], "l": L[0][1]}]
            elif t == 11 and len(A) == 2 and len(L) == 1 and len(es) == 3:
                # arcs symmetric about a line: their centres mirror in it and their radii are
                # equal. The centres are written as the sketch points they are.
                (c1, r1), (c2, r2) = A[0][2], A[1][2]
                m = ((c1[0] + c2[0]) / 2, (c1[1] + c2[1]) / 2)
                ab = (c2[0] - c1[0], c2[1] - c1[1]); d = dv(L[0][2])
                p1 = next((k for k, v in P.items() if v == c1 and k in index), None)
                p2 = next((k for k, v in P.items() if v == c2 and k in index), None)
                if (p1 is not None and p2 is not None and abs(r1 - r2) < T
                        and on_line(m, L[0][2])
                        and abs(ab[0] * d[0] + ab[1] * d[1]) < T * max(math.hypot(*ab), T) * math.hypot(*d)):
                    con = [{"type": "symmetric", "p": index[p1], "q": index[p2], "l": L[0][1]},
                           {"type": "equal", "a": A[0][1], "b": A[1][1]}]
            elif t in (25, 26) and len(Pp) == 2 and len(es) == 2:
                if abs(Pp[0][2][1] - Pp[1][2][1]) < T:
                    con = [{"type": "horizontal_points", "p": Pp[0][1], "q": Pp[1][1]}]
                elif abs(Pp[0][2][0] - Pp[1][2][0]) < T:
                    con = [{"type": "vertical_points", "p": Pp[0][1], "q": Pp[1][1]}]
            if con is None:
                dropped[(t, "type" if t not in (4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 25, 26, 27, 28, 56, 57) else "geometry")] += 1
                sk.relations_skipped += 1
                continue
            out.extend(con)
    # one constraint once (a relation can be stored twice)
    seen, uniq = set(), []
    for c in out:
        key = tuple(sorted(c.items()))
        if key not in seen:
            seen.add(key)
            uniq.append(c)
    return uniq


def _relation_subgroups(kind: int, group: list) -> list:
    """A horizontal/vertical group with several lines is several relations stored together
    (measured on the Idea parts): each line must take its own reading at its own curve
    numbering, so it is processed as its own single-line relation."""
    if kind in (4, 5) and len(group) > 1 and all(h[0] == "line" for h in group):
        return [[h] for h in group]
    return [group]


def _record_relation_failure(sk: "Sketch", kind: int, group: list, reason: str, amb: int) -> None:
    """Diagnosis of one relation group the writer did not write: which operands failed and why.
    'handle' records, per unresolved operand, what the tables hold near that handle (the id at
    +-1..+-6 in curve_of / srec_geom, the point tables); 'geometry' resolves the operands under
    the file's own numbering and measures the kind's relation against them, so a wrong-entity
    resolution (residual in millimetres) is told from a tolerance miss (residual ~0); 'ambiguous'
    keeps the validating candidates. Never raises: this only feeds the diagnostics."""
    try:
        fails = getattr(sk, "relation_failures", None)
        if fails is None:
            fails = []
            sk.relation_failures = fails
        row = {"kind": kind, "reason": reason, "group": [list(h) for h in group], "amb": amb}
        if reason == "handle":
            det = []
            for h in group:
                if _operand_resolves(sk, h):
                    det.append([list(h), "resolves"])
                    continue
                k, hid = h
                if k == "point":
                    near = ["pt+1", "pt"] if (hid + 1 in sk.points or hid in sk.points) else []
                    order = sk.point_order or list(sk.points)
                    if 0 <= hid < len(order):
                        near.append(f"order[{hid}]")
                    if 0 < hid <= len(order):
                        near.append(f"order[{hid - 1}]")
                    raw = getattr(sk, "raw_point_ids", None) or []
                    if hid < len(raw):
                        near.append("raw")
                    det.append([list(h), "unresolved", near])
                else:
                    near = []
                    for d in range(-6, 7):
                        if d == 0:
                            continue
                        if (k, hid + d) in sk.curve_of:
                            near.append(f"curve_of[{hid + d}]")
                        if (k, hid + d) in sk.srec_geom:
                            near.append(f"srec_geom[{hid + d}]")
                    if (k, hid) in sk.srec_geom:
                        near.append("srec_geom[0]")
                    det.append([list(h), "unresolved", near])
            row["detail"] = det
        elif reason == "geometry":
            # every reading the writer could have tried (and wider shifts), each resolved
            # operand's relation measured: a residual ~0 anywhere means the writer's search
            # missed a reading that holds; a residual large everywhere means the kind's
            # meaning here is not the one decoded, or the entities are the wrong ones
            try:
                P = sk.points
                order = sk.point_order or list(sk.points)
                raw = getattr(sk, "raw_point_ids", None) or []
                best = None
                for cdelta in range(-6, 7):
                    for stable in (False, True):
                        es = []
                        ok = True
                        for k, hid in group:
                            if k == "point":
                                pid = (hid + 1 if not stable else
                                       order[hid] if 0 <= hid < len(order) else
                                       order[hid - 1] if 0 < hid <= len(order) else
                                       raw[hid] if hid < len(raw) else None)
                                if pid not in P:
                                    ok = False
                                    break
                                es.append(("point", pid, P[pid]))
                            else:
                                key = (sk.srec_of.get((k, hid)) if stable else sk.curve_of.get((k, hid + cdelta)))
                                cid = key
                                if not cid:
                                    ok = False
                                    break
                                n = int(cid[1:]) - 1
                                if cid[0] == "l" and 0 <= n < len(sk.lines):
                                    a, b = sk.lines[n]
                                    es.append(("line", cid, (P[a], P[b])))
                                elif cid[0] == "a" and 0 <= n < len(sk.arcs):
                                    a, b, c = sk.arcs[n]
                                    es.append(("arc", cid, (P[c], math.dist(P[a], P[c]))))
                                elif cid[0] == "c" and 0 <= n < len(sk.circles):
                                    c, r = sk.circles[n]
                                    es.append(("arc", cid, (P[c], r)))
                                else:
                                    ok = False
                                    break
                        if not ok:
                            continue
                        res = _relation_residual(kind, es)
                        if res is None:
                            continue
                        if best is None or res < best[0]:
                            best = (res, cdelta, stable,
                                    [[e[0], e[1], [round(v, 5) if isinstance(v, float) else v for v in (e[2] if isinstance(e[2], tuple) and len(e[2]) == 2 and isinstance(e[2][0], tuple) else (e[2],))]] for e in es])
                if best is not None:
                    row["residual"], row["cdelta"], row["stable"], row["resolved"] = best
            except Exception:  # noqa: BLE001
                pass
        elif reason == "ambiguous":
            row["note"] = f"{amb} readings validate"
        fails.append(row)
    except Exception:  # noqa: BLE001
        pass


def _relation_residual(kind: int, es: list) -> float | None:
    """The kind's own geometric check measured on resolved operands: how far the relation is from
    holding (0 = it holds; large = the operands resolved to the wrong entities)."""
    T = 1e-9
    P = [e for e in es if e[0] == "point"]
    L = [e for e in es if e[0] == "line"]
    A = [e for e in es if e[0] == "arc"]
    def dv(l):
        return (l[2][1][0] - l[2][0][0], l[2][1][1] - l[2][0][1])
    def dv2(pair):
        return (pair[1][0] - pair[0][0], pair[1][1] - pair[0][1])
    try:
        if kind in (4, 5) and L and len(es) == len(L):
            axis = 1 if kind == 4 else 0
            return max(abs(dv(l)[axis]) for l in L)
        if kind in (7, 8, 27) and len(L) == 2:
            u, v = dv(L[0]), dv(L[1])
            n = math.hypot(*u) * math.hypot(*v)
            return min(abs(u[0] * v[1] - u[1] * v[0]) / n, abs(u[0] * v[0] + u[1] * v[1]) / n) if n else 1.0
        if kind == 9 and len(P) == 2:
            return math.dist(P[0][2], P[1][2])
        if kind == 9 and len(P) == 1 and len(L) == 1:
            p, pair = P[0][2], L[0][2]
            d = dv2(pair)
            n = math.hypot(*d)
            return abs((p[0] - pair[0][0]) * d[1] - (p[1] - pair[0][1]) * d[0]) / n if n else 1.0
        if kind == 9 and len(P) == 1 and len(A) == 1:
            return abs(math.dist(P[0][2], A[0][2][0]) - A[0][2][1])
        if kind == 12 and len(P) == 1 and len(L) == 1:
            p, pair = P[0][2], L[0][2]
            m = ((pair[0][0] + pair[1][0]) / 2, (pair[0][1] + pair[1][1]) / 2)
            return math.dist(p, m)
        if kind in (14, 56, 57) and len(es) == 2:
            if len(L) == 2:
                return abs(math.hypot(*dv(L[0])) - math.hypot(*dv(L[1])))
            if len(A) == 2:
                return abs(A[0][2][1] - A[1][2][1])
        if kind == 28 and len(A) == 2:
            return math.dist(A[0][2][0], A[1][2][0])
        if kind in (25, 26) and len(P) == 2:
            return min(abs(P[0][2][1] - P[1][2][1]), abs(P[0][2][0] - P[1][2][0]))
        if kind == 11 and len(P) == 2 and len(L) == 1:
            a, b = P[0][2], P[1][2]
            m = ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
            d = dv(L[0])
            n = math.hypot(*d)
            return abs((m[0] - L[0][2][0][0]) * d[1] - (m[1] - L[0][2][0][1]) * d[0]) / n if n else 1.0
    except Exception:  # noqa: BLE001
        pass
    return None


def _curve_shifts(sk: "Sketch", limit: int = 8, keep: int = 6) -> tuple:
    """The curve-handle numbering shifts a sketch's relations are read at, best first.

    A relation's curve handle is numbered against the file's own curve records, and that numbering
    is not always the reader's: measured on the Idea parts, their relations number curves several
    records off, so the writer's old (0, 1, -1) window left those relations undecoded although the
    relation holds exactly at the shift the file uses (relation_diag measures residual 0 there).
    The sketch's own operands vote for the numbering: each candidate shift is scored by how many
    of the sketch's unresolved curve operands it resolves, and only shifts that resolve something
    are tried, the ones the file's numbering supports most first. The file's own numbering (0) is
    always tried first, so a sketch that already reads is untouched, and every shift still has to
    pass the relation's own geometry check before a constraint is written."""
    cache = getattr(sk, "_curve_shift_cache", None)
    if cache is not None:
        return cache
    unresolved = [(k, h) for _t, groups in sk.relations for g in groups for k, h in g
                  if k in ("line", "arc") and not (sk.srec_of.get((k, h)) or sk.curve_of.get((k, h)))]
    for _n, _c, _v, dh in sk.dims:  # dimensions number curve handles the same way
        for c, h in dh:
            k = "line" if c == "sgLineHandle" else ("arc" if c == "sgArcHandle" else None)
            if k and not (sk.srec_of.get((k, h)) or sk.curve_of.get((k, h))):
                unresolved.append((k, h))
    score = collections.Counter()
    for d in range(1, limit + 1):
        for s in (d, -d):
            n = sum(1 for k, h in unresolved if sk.curve_of.get((k, h + s)))
            if n:
                score[s] = n
    ranked = [s for s, _ in sorted(score.items(), key=lambda kv: (-kv[1], abs(kv[0])))][:keep]
    cache = (0, 1, -1) + tuple(s for s in ranked if s not in (1, -1))
    try:
        sk._curve_shift_cache = cache
    except Exception:  # noqa: BLE001  # a sketch that will not hold the cache only loses the speedup
        pass
    return cache


def _operand_resolves(sk: "Sketch", h: tuple) -> bool:
    """Can this relation operand name some entity of the sketch under any of the numberings the
    writer tries? (diagnostic: which operand of a failed group names nothing at all)"""
    k, hid = h
    if k == "point":
        order = sk.point_order or list(sk.points)
        raw = getattr(sk, "raw_point_ids", None) or []
        return (hid + 1 + getattr(sk, "handle_shift", 0) in sk.points or hid in sk.points or 0 <= hid < len(order)
                or 0 < hid <= len(order) or hid < len(raw))
    return any(sk.srec_of.get((k, hid + c)) or sk.curve_of.get((k, hid + c)) for c in _curve_shifts(sk))


# Sketch coordinates are metres. The relaxed pass is 0.05 mm, as in Rust.
def _tol_tiers(kind: int) -> tuple:
    return (1e-9, 5e-5)


_POINT_MODES = ("offset", "direct", "position", "position1", "rawpos")


def _unique_reading(sk: "Sketch", index: dict, curves: list, kind: int, group: list,
                    cdelta: int, modes: tuple = _POINT_MODES) -> list | None:
    """The one constraint reading a relation group validates at one curve-numbering shift, or
    None when no reading holds and a sentinel when several do (the file is ambiguous there).
    The main search's own tiers (exact first, 0.05 mm only when nothing holds exactly; the
    file's mode order) restricted to a single cdelta."""
    import copy
    matches = {}
    for tol in _tol_tiers(kind):
        for mode in modes:
            trial = copy.copy(sk)
            trial.relations = [(kind, [group])]
            got = _relation_constraints_mode(trial, index, curves, mode, tol, cdelta, False)
            if got:
                matches[json.dumps(got, sort_keys=True)] = got
                if mode == modes[0]:
                    break
        if len(matches) == 1:
            return next(iter(matches.values()))
        if matches:
            return []   # ambiguous at this tolerance: looser will not disambiguate
    return None


def _retry_shifted(sk: "Sketch", index: dict, curves: list, kind: int, group: list,
                   geo_retry: list, window: int = 10, modes: tuple = _POINT_MODES):
    """(constraints | None, reason, amb, shift) for one relation the main search dropped as 'geometry',
    re-tried at shifted curve numbering. The file's curve-handle numbering can drift WITHIN a
    sketch (measured on the Idea parts: their horiz/vert groups hold exactly at cdelta +2/-4,
    shifts the sketch's own resolve-votes never rank top), so each retrying group is read at
    every shift in a window and the shift the OTHER retrying groups support most wins - a shift
    only this group validates at is the degenerate-line noise a wide window admits (these
    sketches are full of 0.03 mm lines that happen to be horizontal wherever they land), so it
    loses to a shift with company; ties go to the smaller shift."""
    key = lambda g: json.dumps(g)  # noqa: E731
    per = {}
    for cd in [c for c in range(-window, window + 1) if c != 0]:
        for k2, g2 in geo_retry:
            got = _unique_reading(sk, index, curves, k2, g2, cd, modes)
            if got is None:
                continue
            per.setdefault((k2, key(g2)), {})[cd] = got
    support = collections.Counter()
    for readings in per.values():
        for cd in readings:
            support[cd] += 1
    readings = per.get((kind, key(group))) or {}
    if not readings:
        return None, "geometry", 0, 0
    cd = min(readings, key=lambda c: (-support[c], abs(c), c))
    got = readings[cd]
    if not got:
        return None, "ambiguous", 2, 0
    return got, "written", 0, cd


def _relation_point_modes(sk: Sketch, index: dict, curves: list) -> tuple:
    """The numberings a relation's points are tried in, the sketch's own first. Its dimensions say
    which that is, or else the relations: the one in which at least two more of them hold exactly
    than in the usual one. A point on the line it ends holds whatever was meant, so it is no
    vote."""
    import copy
    if _points_by_position(sk, sk.points):
        return ("rawpos",) + _POINT_MODES[:-1]
    votes = dict.fromkeys(_POINT_MODES, 0)
    trial = copy.copy(sk)
    for kind, groups in sk.relations:
        for g in groups:
            if all(k != "point" for k, _h in g):
                continue
            trial.relations = [(kind, [g])]
            for mode in _POINT_MODES:
                got = _relation_constraints_mode(trial, index, curves, mode)
                votes[mode] += any(c["type"] != "point_on_curve" or
                                   c["p"] not in (curves[c["c"]].get("a"), curves[c["c"]].get("b")) for c in got)
    lead = max(_POINT_MODES, key=votes.get)
    if votes[lead] < votes[_POINT_MODES[0]] + 2:
        return _POINT_MODES
    return (lead,) + tuple(m for m in _POINT_MODES if m != lead)


def _curves_by_place(sk: Sketch, index: dict, curves: list) -> dict:
    """{(kind, handle): curve id} for the curves the relations name, a handle taken as the curve's
    place among the sketch's curve records. A line only its record holds is drawn as construction."""
    out = {}
    for kind, h in sorted({tuple(x) for _t, groups in sk.relations for g in groups for x in g if x[0] != "point"}):
        rows = sk.record_lines if kind == "line" else sk.record_circles if kind == "arc" else []
        row = rows[h] if 0 <= h < len(rows) else None
        if row is None or any(q not in index for q in row[:2]):
            continue
        a, b, edge = row[:3]
        if kind == "line":
            n = None if edge else next((n for n, ends in enumerate(sk.lines) if set(ends) == {a, b}), None)
            out[kind, h] = f"l{n + 1}" if n is not None else _recovered_line(sk, curves, index, a, b)
            if edge:
                sk.outside_points |= {a, b} - {q for n, ends in enumerate(sk.lines) if n not in sk.construction for q in ends} \
                    - {q for ends in sk.arcs for q in ends} - {c[0] for c in sk.circles}
            continue
        r = math.dist(sk.points[a], sk.points[b])
        n = next((n for n, (p, q, ctr) in enumerate(sk.arcs) if ctr == a and b in (p, q)), None)
        c = next((n for n, (ctr, radius) in enumerate(sk.circles) if ctr == a and abs(radius - r) < 1e-9), None)
        if n is not None or c is not None:
            out[kind, h] = f"a{n + 1}" if n is not None else f"c{c + 1}"
    return out


def _points_by_place(sk: Sketch, mode: str) -> bool:
    """Whether reading the relations' points in this mode takes each by its place among the point records."""
    raw, shift = sk.raw_point_ids, 1 + getattr(sk, "handle_shift", 0)
    return mode in ("position", "rawpos") or mode == "offset" and all(
        h < len(raw) and raw[h] == h + shift for _t, groups in sk.relations for g in groups for k, h in g if k == "point")


def _placed_curves(sk: Sketch, index: dict, curves: list, mode: str) -> dict | None:
    """`_curves_by_place` where the sketch's relations number curves that way: at least two more of
    those that name a curve hold exactly than with the usual numbers. `mode`: how they number points."""
    import copy

    def count(trial, drawn, table):
        trial, n = copy.copy(trial), 0
        trial.curve_of = table
        for kind, groups in sk.relations:
            for g in groups:
                if any(k != "point" for k, _h in g):
                    trial.relations = [(kind, [g])]
                    got = _relation_constraints_mode(trial, index, drawn, mode)
                    n += any(c["type"] != "point_on_curve" or
                             c["p"] not in (drawn[c["c"]].get("a"), drawn[c["c"]].get("b")) for c in got)
        return n
    trial, drawn = copy.copy(sk), list(curves)
    trial.lines, trial.construction, trial.outside_points = list(sk.lines), set(sk.construction), set(sk.outside_points)
    table = _curves_by_place(trial, index, drawn)
    if not table or count(trial, drawn, table) < count(sk, curves, sk.curve_of) + 2:
        return None
    return _curves_by_place(sk, index, curves)


def _recorded_edge_circle_point(sk: Sketch, index: dict, curves: list, group: list) -> list | None:
    """Retain a point's relation to a circular model edge as construction geometry."""
    if len(group) != 2:
        return None
    point, arc = group if group[0][0] == "point" else reversed(group)
    if point[0] != "point" or arc[0] != "arc" or ("arc", arc[1]) in sk.curve_of:
        return None
    row = sk.record_circles[arc[1]] if 0 <= arc[1] < len(sk.record_circles) else None
    pid = sk.raw_point_ids[point[1]] if 0 <= point[1] < len(sk.raw_point_ids) else None
    if not row or not row[2]:
        return None
    centre, rim, _ = row
    if pid in (centre, rim) or any(q not in index or q not in sk.points for q in (centre, rim, pid)):
        return None
    radius = math.dist(sk.points[centre], sk.points[rim])
    if not math.isfinite(radius) or radius <= 1e-9 or abs(math.dist(sk.points[centre], sk.points[pid]) - radius) > 1e-9:
        return None
    drawn = {q for n, ends in enumerate(sk.lines) if n not in sk.construction for q in ends}
    drawn.update(q for arc in sk.arcs for q in arc)
    drawn.update(c for c, _ in sk.circles)
    n = next((n for n, (c, r) in enumerate(sk.circles) if n in sk.construction_circles
              and c == centre and abs(r - radius) < 1e-9), None)
    if n is None:
        n = len(sk.circles)
        sk.circles.append((centre, radius))
        sk.construction_circles.add(n)
    cid = f"c{n + 1}"
    at = next((i for i, c in enumerate(curves) if c["id"] == cid), None)
    if at is None:
        at = len(curves)
        curves.append({"c": index[centre], "construction": True, "id": cid, "r": radius * 1000, "type": "circle"})
    sk.outside_points.update({centre, rim} - drawn)
    return [{"type": "point_on_curve", "p": index[rim], "c": at},
            {"type": "point_on_curve", "p": index[pid], "c": at}]


def relation_constraints(sk: Sketch, index: dict, curves: list) -> list:
    import copy
    out = []        # (constraints, kind, group, the shift their curve handles were read at)
    skipped = 0
    geo_retry = []
    sk.relations_written = 0
    dropped = collections.Counter()
    sk.relations_dropped = dropped
    sk.missing_handles = collections.Counter()
    modes = _relation_point_modes(sk, index, curves)
    placed = _placed_curves(sk, index, curves, modes[0]) if _points_by_place(sk, modes[0]) else None
    # curve records a relation references, materialized as construction lines from the file's
    # own endpoints (after the dimensions are written, so they cannot disturb them); the
    # relation's own geometry check then decides whether its handle means such a record
    want = set()
    for _t, groups in sk.relations if not placed else ():
        for g in groups:
            for kind, hid in g:
                if kind in ("line", "arc"):
                    want.add((kind, hid))
    for key in sorted(want):
        if key in sk.srec_geom and key not in sk.srec_of:
            geom = sk.srec_geom[key]
            if key[0] == "line":
                pa, pc = geom
                if pa in index and pc in index:
                    sk.srec_of[key] = _recovered_line(sk, curves, index, pa, pc)
            else:
                pa, pc, pk = geom
                if pa in index and pc in index and pk in index:
                    a2, c2 = _arc_ends(sk, pa, pc, pk)
                    sk.arcs.append((pa, pc, pk))
                    sk.construction_arcs.add(len(sk.arcs) - 1)
                    cid = f"a{len(sk.arcs)}"
                    curves.append({"a": index[a2], "b": index[c2], "c": index[pk], "construction": True,
                                   "id": cid, "type": "arc"})
                    sk.srec_of[key] = cid
    # Dimension and relation recovery above may have resolved previously missing
    # handles. Rank shifts again using the current record table.
    sk._curve_shift_cache = None
    import itertools
    for kind, groups in sk.relations:
        for group in itertools.chain.from_iterable(_relation_subgroups(kind, g) for g in groups):
            if kind == 9:
                cons = _recorded_edge_circle_point(sk, index, curves, group)
                if cons is not None:
                    out.append((cons, kind, group, 0))
                    sk.relations_written += 1
                    continue
            cons, shift = None, 0
            amb = 0   # how many readings validated at one tier: >1 means the file is ambiguous
            matches = {}
            for tol in _tol_tiers(kind) if placed else ():
                trial = copy.copy(sk)
                trial.relations, trial.curve_of = [(kind, [group])], placed
                cons = _relation_constraints_mode(trial, index, curves, modes[0], tol) or None
                if cons:
                    break
            for stable in (False, True) if not placed else ():
                # the point handles' curve ids first; the curve records' own ids only when
                # nothing validates (a relation's handle can use either numbering)
                if stable and not sk.srec_of:
                    break
                for cdelta in ((0,) if stable else _curve_shifts(sk)):
                    # the curve handles' numbering can be shifted like the points'; the file's own
                    # numbering (0) is tried first and a shifted reading only when nothing validates
                    for tol in _tol_tiers(kind):
                        # exact first; the 0.05 mm pass only when no reading holds exactly. Relations
                        # are the file's own — the residual only corroborates the operand resolution
                        # (wrong operands miss by millimetres); the rebuild check gates the solid.
                        matches = {}
                        for mode in modes:
                            trial = copy.copy(sk)
                            trial.relations = [(kind, [group])]
                            got = _relation_constraints_mode(trial, index, curves, mode, tol, cdelta, stable)
                            if got:
                                matches[json.dumps(got, sort_keys=True)] = got
                                if mode == modes[0]:
                                    break
                        if len(matches) == 1:
                            cons, shift = next(iter(matches.values())), cdelta
                            break
                        if matches:
                            amb = max(amb, len(matches))
                            break   # ambiguous at this tolerance: more tolerance won't disambiguate
                    if cons is not None or matches:
                        break       # written, or ambiguous: another reading must not override either
                if cons is not None or matches:
                    break
            # a relation can number one curve by the point handles and another by the curve
            # records (measured on the samples): every mixed assignment is tried, and only one
            # may validate across all of them
            if cons is None and not matches and not placed:
                cvs = [(k2, h2) for k2, h2 in group if k2 in ("line", "arc")]
                if len(cvs) >= 2:
                    import itertools
                    avail = [[u for u in (False, True)
                              if (sk.srec_of.get(kh) if u else sk.curve_of.get((kh[0], kh[1])))]
                             for kh in cvs]
                    if all(avail):
                        mixed = []
                        for combo in itertools.product(*avail):
                            if all(combo) or not any(combo):
                                continue    # the uniform readings already ran
                            smap = {kh: u for kh, u in zip(cvs, combo)}
                            for tol in _tol_tiers(kind):
                                mm = {}
                                for mode in modes:
                                    trial = copy.copy(sk)
                                    trial.relations = [(kind, [group])]
                                    got = _relation_constraints_mode(trial, index, curves, mode, tol, 0, False, smap)
                                    if got:
                                        mm[json.dumps(got, sort_keys=True)] = got
                                        if mode == modes[0]:
                                            break
                                if mm:
                                    mixed.extend(mm.values())
                                    break
                        uniq = {json.dumps(c2, sort_keys=True): c2 for c2 in mixed}
                        if len(uniq) == 1:
                            cons = next(iter(uniq.values()))
                        elif len(uniq) > 1:
                            amb = max(amb, len(uniq))
            if cons is not None:
                out.append((cons, kind, group, shift))
                sk.relations_written += 1
                continue
            # why it was not written, measured on its own: 'handle' an operand names nothing
            # read at any numbering (curve handles are recorded in sk.missing_handles so the
            # reader knows what to recover); 'ambiguous' two or more readings validate and
            # the file does not say which is its own; 'geometry' everything resolves but the
            # relation does not hold as read; 'type' the kind is not decoded. The old single
            # diagnostic reading (cdelta 0) mislabelled ambiguous and mixed groups as 'handle'.
            if amb > 1:
                reason = "ambiguous"
            elif kind not in (4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 25, 26, 27, 28, 56, 57):
                reason = "type"
            else:
                unresolved = [h for h in group if not _operand_resolves(sk, h)]
                reason = "handle" if unresolved else "geometry"
                for h in unresolved:
                    if h[0] in ("line", "arc"):
                        sk.missing_handles[(h[0], h[1])] += 1
            if reason == "geometry" and not placed:
                # the file's curve numbering can drift WITHIN a sketch, so one global shift
                # cannot serve every relation (measured on the Idea parts: their horiz/vert
                # groups hold exactly at cdelta +2/-4 while the sketch's resolve-votes rank
                # 5/-5 top). These get one more pass at shifted numbering below, decided by
                # the sketch's own evidence, before they are counted dropped.
                geo_retry.append((kind, group))
                continue
            skipped += 1
            dropped[(kind, reason)] += 1
            _record_relation_failure(sk, kind, group, reason, amb)
    for kind, group in geo_retry:
        cons, reason, amb, shift = _retry_shifted(sk, index, curves, kind, group, geo_retry, modes=modes)
        if cons is not None:
            out.append((cons, kind, group, shift))
            sk.relations_written += 1
        else:
            skipped += 1
            dropped[(kind, reason)] += 1
            _record_relation_failure(sk, kind, group, reason, amb)
    # A handle whose curve was not read can still land on some curve one number along where the
    # relation happens to hold. Where nearly all of the sketch reads at the file's own numbers,
    # such a reading names the wrong curve.
    support = collections.Counter(shift for _c, _k, group, shift in out if any(k != "point" for k, _h in group))
    kept = []
    for cons, kind, group, shift in out:
        if shift and support[0] >= max(5, 4 * support[shift]):
            sk.relations_written -= 1
            skipped += 1
            dropped[(kind, "shift")] += 1
            _record_relation_failure(sk, kind, group, "shift", 0)
            continue
        kept.extend(cons)
    sk.relations_skipped = skipped
    seen, uniq = set(), []
    for con in kept:
        key = tuple(sorted(con.items()))
        if key not in seen:
            seen.add(key)
            uniq.append(con)
    return uniq












def _path_start_frame(sk: Sketch) -> tuple | None:
    """A plane square to the path at its free end, in model millimetres."""
    if sk.plane is None:
        return None
    ends = []
    for cid in _sweep_path_curves(sk):
        n = int(cid[1:]) - 1
        if cid.startswith("l") and n < len(sk.lines):
            a, b = (sk.points.get(p) for p in sk.lines[n])
            if a is None or b is None:
                return None
            ends.extend(((a, (b[0]-a[0], b[1]-a[1])), (b, (a[0]-b[0], a[1]-b[1]))))
        elif cid.startswith("a") and n < len(sk.arcs):
            a, b, c = (sk.points.get(p) for p in sk.arcs[n])
            if a is None or b is None or c is None:
                return None
            ends.extend((p, (c[1]-p[1], p[0]-c[0])) for p in (a,b))
    if not ends:
        return None
    shared = lambda p: sum(math.dist(p, q) < 1e-7 for q, _ in ends) > 1  # noqa: E731
    p, d = next((e for e in ends if not shared(e[0])), ends[0])
    length = math.hypot(*d)
    if length < 1e-12:
        return None
    (x, y, normal), origin = sk.plane
    along = [(d[0]*x[k]+d[1]*y[k])/length for k in range(3)]
    across = [along[1]*normal[2]-along[2]*normal[1], along[2]*normal[0]-along[0]*normal[2],
              along[0]*normal[1]-along[1]*normal[0]]
    at = [round(1000*(origin[k]+p[0]*x[k]+p[1]*y[k]), 9) for k in range(3)]
    return at, across, normal


def _sweep_perp_profile(prof: Sketch, path: Sketch) -> tuple | None:
    """A sweep cut of one round profile along a path that lies in the profile's own plane, which
    SolidCraft's sweep refuses ("the profile lies along the path"). The fix: sweep a synthetic
    profile on a plane SQUARE to the path at its start instead — the native sweep then computes
    the mitre exactly. Returns (origin mm, x_dir, y_dir, [cx, cy] mm, radius mm, ordered path
    curve ids) for that perpendicular profile and the full path, or None when it isn't this case.
    Both planes come from the sketches' chosen planes, so they follow the rebuild's plane choices."""
    if len(prof.circles) != 1 or any(n not in prof.construction for n in range(len(prof.lines))) or prof.arcs or prof.splines:
        return None
    if prof.plane is None or path.plane is None or path.arcs or path.splines:
        return None
    (px, py, pn), pt = prof.plane
    (qx, qy, qn), qt = path.plane
    lines = [(n, path.points[a], path.points[b]) for n, (a, b) in enumerate(path.lines) if n not in path.construction]
    if not lines:
        return None
    dot = lambda a, c: sum(p * q for p, q in zip(a, c))  # noqa: E731
    sub = lambda a, c: tuple(p - q for p, q in zip(a, c))  # noqa: E731
    cross = lambda a, c: (a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0])  # noqa: E731
    pworld = lambda p: tuple(qt[k] + p[0] * qx[k] + p[1] * qy[k] for k in range(3))  # noqa: E731
    segs3d = [(n, pworld(a), pworld(b)) for n, a, b in lines]
    # the path must lie in the profile's plane: every segment square to the profile's normal
    for _n, a, b in segs3d:
        d = sub(b, a)
        L = math.sqrt(dot(d, d))
        if L < 1e-12 or abs(dot(d, pn)) > 1e-6 * L:
            return None
    # chain the segments end to end (each keeps its curve id)
    chain = [segs3d[0]]
    rest = segs3d[1:]
    while rest:
        end = chain[-1][2]
        nxt = next((s for s in rest if math.dist(s[1], end) < 1e-9 or math.dist(s[2], end) < 1e-9), None)
        if nxt is None:
            return None
        if math.dist(nxt[2], end) < 1e-9:
            nxt = (nxt[0], nxt[2], nxt[1])
        chain.append(nxt)
        rest.remove(nxt)
    ctr, radius = prof.circles[0]
    c3d = tuple(pt[k] + prof.points[ctr][0] * px[k] + prof.points[ctr][1] * py[k] for k in range(3))
    # the sweep starts at the chain end nearest the profile's circle
    if math.dist(chain[-1][2], c3d) < math.dist(chain[0][1], c3d):
        chain = [(n, b, a) for n, a, b in reversed(chain)]
    start, nxt = chain[0][1], chain[0][2]
    d = sub(nxt, start)
    L = math.sqrt(dot(d, d))
    dirv = tuple(c / L for c in d)
    ref = (0.0, 0.0, 1.0) if abs(dirv[2]) < 0.9 else (1.0, 0.0, 0.0)
    x_dir = cross(dirv, ref)
    xn = math.sqrt(dot(x_dir, x_dir))
    x_dir = tuple(c / xn for c in x_dir)
    y_dir = cross(dirv, x_dir)
    off = sub(c3d, start)
    cx, cy = dot(off, x_dir) * 1000, dot(off, y_dir) * 1000
    path_ids = [f"l{n + 1}" for n, _a, _b in chain]
    return ([c * 1000 for c in start], [round(c, 12) for c in x_dir], [round(c, 12) for c in y_dir],
            [round(cx, 9), round(cy, 9)], round(radius * 1000, 9), path_ids)




FLIP_SQUARE = 10000.0   # mm: half the side of the square a flipped cut takes from (past any part)


def extrude_feature(f: Feature, fid: int, sketch_id: int, direction: str, operation: str,
                    loops: list | dict | None = None, to: list | None = None) -> dict:
    direction = "symmetric" if f.mid_plane else direction
    prof = loops if isinstance(loops, dict) else {"type": "curves", "loops": loops} if loops else {"type": "all"}
    if to is not None:    # up to a face (SolidWorks' up to next / up to surface): a point on it
        distance = repr(round(f.depth_mm or 0, 9)) if f.end_type == 5 and f.depth_mm is not None else "0"
        return {"id": fid, "name": f.name, "type": "extrude", "sketch": sketch_id, "suppressed": False,
                "operation": operation, "profiles": prof,
                "extent": {"convention": "total_distance", "direction": direction, "distance": distance, "to": list(to)},
                **({"body_names": [f.name]} if operation == "new_body" else {})}
    result = {"id": fid, "name": f.name, "type": "extrude", "sketch": sketch_id, "suppressed": False,
            "operation": operation, "profiles": prof,
            "extent": ({"convention": "total_distance", "direction": direction, "distance": "0", "through_all": True}
                       if f.through_all else
                       {"convention": "total_distance", "direction": direction, "distance": repr(round(f.depth_mm or 0, 9))}),
            **({"body_names": [f.name]} if operation == "new_body" else {})}
    depth2 = _both_ways_depth2(f) if direction in ("positive", "negative") else None
    if depth2 is not None and not f.through_all:
        result["extent"]["distance2"] = repr(round(depth2, 9))
    return result


def face_sketch(name: str, fid: int, at, body: str) -> dict:
    """A sketch on a flat face of the body, its outline projected from the face (SolidCraft keeps
    the projection and finds it again on every rebuild): an extrude of model edges a SolidWorks
    sketch selects. `at` is (a point on the face, its normal), mm."""
    p, n = at
    a = (0.0, 0.0, 1.0) if abs(n[2]) < 0.9 else (1.0, 0.0, 0.0)
    x = (a[1] * n[2] - a[2] * n[1], a[2] * n[0] - a[0] * n[2], a[0] * n[1] - a[1] * n[0])
    ln = math.sqrt(sum(c * c for c in x))
    x = tuple(c / ln for c in x)
    y = (n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0])
    return {"id": fid, "name": name, "type": "sketch", "suppressed": False,
            "plane": {"type": "custom", "plane": {"origin": list(p), "x_dir": list(x), "y_dir": list(y)}},
            "sketch": {"points": [{"id": "origin", "pos": [0.0, 0.0], "fixed": True}], "curves": [], "constraints": [],
                       "links": [{"id": "j1", "kind": "project", "source": {"type": "face", "body": body, "at": list(p)}}],
                       "counters": {"j": 1, "l": 0, "p": 0}}}


# Why the design writer deferred or left out a feature (rebuild_triage reports it): feature
# name -> reason. A tool clears it per part; the first reason wins (a feature pends the same way
# at every step of the search).
SKIPS: dict = {}


def skip(name: str, why: str) -> None:
    """Record why `design` did not write feature `name` into the design (pending pick, or a
    kind it writes no feature for). Diagnostics only: nothing reads SKIPS but the tools."""
    SKIPS.setdefault(name, why)


def turned_chamfer(g, turned):
    """A chamfer `g` with the edges named in `turned` taken into one of their own, its sides the
    other way round: (what is left of it, if anything; that chamfer, or None if it has none)."""
    def part(theirs):
        at = [(e, n) for e, n in zip(g["edges"], g["edge_names"]) if (n in turned) == theirs]
        return dict(g, edges=[e for e, _ in at], edge_names=[n for _, n in at]) if at else None

    rest, other = part(False), part(True)
    if other is not None:
        other["flip"] = True
        if rest is not None:
            other["name"] = g["name"] + " turned"
    return rest, other


def design(name: str, feats: list[Feature], choices: dict, planes: dict | None = None,
           constraints: bool | str = True, fillets: dict | None = None, upto: str | None = None,
           saved_vertices=None) -> dict:
    """A single-body SolidCraft design from fully decoded features. `choices` gives each extrude's
    (direction, operation) by name; defaults: positive, new body first then join (cut for cuts).
    `upto`: stop after that feature."""
    out, ids, sk_of = [], {}, {}
    rounded_loops, embedded = {}, set()
    by_feature_name = {f.name: f for f in feats}
    round_pairs = [(by_feature_name[a], by_feature_name[b]) for key, b in (fillets or {}).items()
                   if key.startswith("round_revolve:") and (a := key.split(":", 1)[1]) in by_feature_name
                   and isinstance(b, str) and b in by_feature_name]
    round_cuts = [(by_feature_name[a], b) for key, b in (fillets or {}).items()
                  if key.startswith("round_cut:") and (a := key.split(":", 1)[1]) in by_feature_name]
    nid = 1
    first = True
    selected = {f.profile: f.selected_loops for f in feats if f.profile and f.selected_loops is not None}
    # the face each extrude of model edges is of (chosen in the rebuild), by its sketch
    face_of = {f.profile: (fillets or {}).get("face:" + f.name) for f in feats if f.from_face and f.kind in ("boss", "cut")}

    def pend_tail(out, nid):
        """The design at a feature whose pick the rebuild check makes, plus the sketches after
        it: a sketch makes no solid, so the design still evaluates the same, and the sketches'
        dimensions are delivered rather than counted missing behind the pending feature."""
        have = {g["name"] for g in out}
        for g in feats:
            if g.kind != "sketch" or g.name in have:
                continue
            g.sketch.choice = (planes or {}).get(g.name, 0)
            sk2 = with_sweeps(with_centres(g.sketch, choices.get("arcs:" + g.name)),
                              choices.get("sweeps:" + g.name))
            if g.name in selected:
                sk2 = select_sketch_loops(sk2, selected[g.name])
            if sk2.plane is None:
                continue
            at = face_of.get(g.name)
            body = next((x["body_names"][0] for x in out if x.get("body_names")), None)
            feature = (face_sketch(g.name, nid, at, body) if at and body else
                       sketch_feature(sk2, nid, bool(constraints), saved_vertices))
            if constraints == "dimensions":
                _retain_sketch_dimensions(feature)
            out.append(feature)
            g.sketch.params = sk2.params
            g.sketch.relations_written = max(g.sketch.relations_written, sk2.relations_written)
            g.sketch.relations_skipped = sk2.relations_skipped
            nid += 1
        return design_tail(name, feats, _loose_curves(out, ids, sk_of), nid, fillets)

    for fi, f in enumerate(feats):
        if (f.kind == 'fillet' and fi == len(feats)-1 and fi > 0
                and (fillets or {}).get('round_boss:' + f.name)):
            from .rounded_boss import replace
            after = replace(out, nid, feats[fi-1], f)
            if after is not None:
                nid = after
                continue
        if f.kind == "sketch":
            f.sketch.choice = (planes or {}).get(f.name, 0)
            sk = with_sweeps(with_centres(f.sketch, choices.get("arcs:" + f.name)),
                             choices.get("sweeps:" + f.name))
            if f.name in selected:
                sk = select_sketch_loops(sk, selected[f.name])
            way = (fillets or {}).get("edges:" + f.name)
            if way:
                import copy
                from .edge_regions import apply
                e, _regions = apply(*next(g.edge_regions for g in feats if g.profile == f.name and g.edge_regions), way)
                sk = copy.copy(sk)
                for k in ("points", "lines", "arcs", "circles", "arc_starts", "construction", "construction_arcs",
                          "arc_construction", "construction_circles"):
                    setattr(sk, k, getattr(e, k))
            recovered = (fillets or {}).get("profile_lines:" + f.name)
            if recovered:
                import copy
                sk = copy.copy(sk)
                sk.construction = sk.construction.difference(recovered)
            closure = (fillets or {}).get("revolve_closure:" + f.name)
            if closure is not None:
                import copy
                sk = copy.copy(sk)
                sk.construction = sk.construction.difference([closure])
            if sk.plane is None:
                d = pend_tail(out, nid)
                skip(f.name, "its sketch plane was never read")
                d["pending"] = f.name + " (no sketch plane)"
                return d
            at = face_of.get(f.name)
            body = next((g["body_names"][0] for g in out if g.get("body_names")), None)
            # The sketch writer can add construction geometry to its input.
            # Resolve source face numbers before that happens.
            from .round_profiles import apply_revolve, apply_cut, revolve_plan, cut_plan
            round_plans = []
            operations = ([x for x in feats if x.profile == f.name and x.kind in ("revolve", "revcut", "cut")]
                          if (round_pairs or round_cuts) and sum(x.profile == f.name for x in feats) == 1 else [])
            for op in operations if len(operations) == 1 else []:
                if op.kind in ("revolve", "revcut"):
                    pair = next(iter(round_pairs), None)
                    if pair:
                        plan = revolve_plan(op, sk, *pair, {"type": "sketch_axis", "axis": "y"})
                        if plan:
                            round_plans.append(("revolve", op, pair, plan))
                else:
                    for fil in (x for x, cut_name in round_cuts if cut_name == op.name):
                        plan = cut_plan(op, sk, fil)
                        if plan:
                            round_plans.append(("cut", op, (fil,), plan))
            g = (face_sketch(f.name, nid, at, body) if at and body else
                 sketch_feature(sk, nid, bool(constraints), saved_vertices))
            if constraints == "dimensions":
                _retain_sketch_dimensions(g)
            if (fillets or {}).get("line_region:" + f.name) is not None and not (at and body):
                from .line_regions import apply_line_regions, line_regions
                plan = line_regions(sk)
                if plan:
                    apply_line_regions(g, sk, plan[0], bool(constraints))
            tangent = (fillets or {}).get("tangent_region:" + f.name)
            if tangent and not (at and body):
                from .tangent_regions import apply_tangent_region
                apply_tangent_region(g, sk, tangent)
            # When adjacent solid rounds overlap, their exact source radii can
            # sometimes be represented by tangent arcs in the axial sketch.
            for kind, op, pair, plan in round_plans:
                trial = json.loads(json.dumps(g["sketch"]))
                if kind == "revolve":
                    loops = apply_revolve(trial, profile_loops(sk), plan, param_name, sk)
                else:
                    loops = apply_cut(trial, profile_loops(sk), plan, param_name)
                if loops:
                    g["sketch"] = trial
                    rounded_loops[op.name] = loops
                    embedded.update(x.name for x in pair)
            out.append(g)
            ids[f.name] = nid; sk_of[f.name] = sk
            f.sketch.params = sk.params   # (a copy with an arc turned holds them)
            f.sketch.relations_written = max(f.sketch.relations_written, sk.relations_written)
            f.sketch.relations_skipped = sk.relations_skipped
        elif f.kind in ("boss", "cut"):
            span = (fillets or {}).get("span:" + f.name)
            d, op = choices.get(f.name, ("positive", None))
            if f.name not in choices and span is None:
                sides = _both_ways_spans(f)
                if sides:
                    d, span = "symmetric", sides["symmetric"]
            if op is None:
                op = "new_body" if first or f.own_body and f.kind == "boss" else ("cut" if f.kind == "cut" else "join")
            if f.end_type in (3, 4, 5) and span is None and "to:" + f.name not in (fillets or {}):
                d = pend_tail(out, nid)
                skip(f.name, "its extrude needs a resolved end reference")
                d["pending"] = f.name
                return d
            # loops the search leaves out (a stray curve reaching past the part); the local is
            # not named `skip`, which would shadow the reporting function for the whole loop
            drop_loops = frozenset((fillets or {}).get("drop:" + f.name) or ())
            profiles = profile_loops(sk_of[f.profile], drop_loops,
                                     outer=bool((fillets or {}).get("outer:" + f.name)))
            if f.name in rounded_loops:
                profiles = rounded_loops[f.name]
            region = (fillets or {}).get("line_region:" + f.profile)
            if f.regions:       # the record says which parts of the sketch
                from .regions import profiles as region_profiles
                profiles = region_profiles(sk_of[f.profile], f.regions, bool((fillets or {}).get("curves:" + f.name)))
            elif f.edge_regions and (fillets or {}).get("edges:" + f.profile):
                from .edge_regions import apply
                from .regions import profiles as region_profiles
                profiles = region_profiles(*apply(*f.edge_regions, fillets["edges:" + f.profile]), True)
            elif region is not None:
                from .line_regions import line_regions
                plan = line_regions(sk_of[f.profile])
                if plan and 0 <= region < len(plan[1]):
                    profiles = [plan[1][region]]
            g = extrude_feature(f, nid, ids[f.profile], d, op, profiles,
                                (fillets or {}).get("to:" + f.name))
            tangent = (fillets or {}).get("tangent_region:" + f.profile)
            if tangent == "annulus":
                g["profiles"] = {"type": "drawn_material"}
            elif tangent == "outer":
                from .tangent_regions import tangent_regions
                plan = tangent_regions(sk_of[f.profile])
                if plan:
                    g["profiles"] = {"type": "curves", "loops": [[*(f"l{i+1}" for i in plan[3]), "a1", "a2"]]}
            to_offset = (fillets or {}).get("tooffset:" + f.name)
            if to_offset is not None and "to" in g["extent"]:
                g["extent"]["to_offset"] = repr(round(to_offset, 9))
            if f.kind == "cut" and (fillets or {}).get("flipside:" + f.name):
                # flip side to cut: the profile kept, the rest taken. A square far round the
                # sketch's loops makes them holes in one region, cut instead (SolidCraft has no flip)
                sk_g = next(x for x in out if x["id"] == ids[f.profile])
                sk_g = json.loads(json.dumps(sk_g))
                sk_g["id"], sk_g["name"] = nid, f.name + " outside"
                S = FLIP_SQUARE
                k0 = len(sk_g["sketch"]["points"])
                sk_g["sketch"]["points"] += [{"fixed": True, "id": f"q{n}", "pos": [a * S, b * S]}
                                             for n, (a, b) in enumerate(((-1, -1), (1, -1), (1, 1), (-1, 1)))]
                nl = sk_g["sketch"]["counters"]["l"]
                sk_g["sketch"]["curves"] += [{"a": k0 + n, "b": k0 + (n + 1) % 4, "construction": False,
                                              "id": f"l{nl + n + 1}", "type": "line"} for n in range(4)]
                sk_g["sketch"]["counters"]["l"] = nl + 4
                out.append(sk_g)
                nid += 1
                # the square's region: its outer loop the square, the sketch's loops its holes
                g["id"], g["sketch"] = nid, sk_g["id"]
                g["profiles"] = {"type": "curves", "loops": [[f"l{nl + n + 1}" for n in range(4)]]}
            if span is not None:
                g["extent"] = {"convention": "total_distance", "direction": d, "distance": repr(round(span, 9))}
                if f.kind == "cut" and f.end_type in (2, 3, 4, 5) and span == 0:   # up to a face, by going all the way
                    g["extent"].update(distance="0", through_all=True)
            if f.end_type == 2:
                g["extent"] = {"convention": "total_distance", "direction": d, "distance": "0", "to_next": True}
            start = (fillets or {}).get("start:" + f.name)
            if start is not None:   # starting at a face of the body so far (verify)
                g["extent"]["start_offset"] = repr(round(start, 9))
            if f.draft_deg_sides:   # walls that lean: inwards unless the search found them leaning out
                sign = "" if (fillets or {}).get("draftout:" + f.name) else "-"
                one, two = f.draft_deg_sides
                g["extent"]["taper"] = sign + param_name(f.name, "D3") if one else "0 deg"
                if "distance2" in g["extent"]:
                    g["extent"]["taper2"] = sign + param_name(f.name, "D4") if two else "0 deg"
            if f.kind == "cut" and f.scope:   # only the bodies its scope names, when each is one a feature here made
                made = {x.fid: x.name for x in feats}
                bodies = {x["name"]: x["body_names"][0] for x in out if x.get("body_names")}
                named = [bodies[made[i]] for i in f.scope if made.get(i) in bodies]
                if len(named) == len(f.scope):
                    g["targets"] = named
            if f.thin_mm:   # a wall along all its sketch's curves, on the side the search chooses
                sk = sk_of[f.profile]
                cur = [f"l{n + 1}" for n in range(len(sk.lines)) if n not in sk.construction] + \
                      [f"a{n + 1}" for n in range(len(sk.arcs)) if not _construction_arc(sk, n)] + \
                      [f"c{n + 1}" for n in range(len(sk.circles))]
                g["thin"] = {"curves": cur, "thickness": repr(f.thin_mm),
                             "side": (fillets or {}).get("thin:" + f.name, "center")}
                g["profiles"] = {"type": "all"}
            out.append(g)
            first = False
        elif f.kind in ("revolve", "revcut"):
            sk = sk_of[f.profile]
            axes = revolve_axis_options(sk)
            ai, sign = choices.get(f.name, (0, 1))
            op = "new_body" if first else ("cut" if f.kind == "revcut" else "join")
            closure = (fillets or {}).get("revolve_profile:" + f.name)
            region = (fillets or {}).get("line_region:" + f.profile)
            region_loops = None
            if region is not None:
                from .line_regions import line_regions
                plan = line_regions(sk)
                if plan and 0 <= region < len(plan[1]):
                    region_loops = [plan[1][region]]
            out.append({"id": nid, "name": f.name, "type": "revolve", "sketch": ids[f.profile], "suppressed": False,
                        "operation": op, "profiles": {"type": "curves", "loops": rounded_loops.get(f.name) or region_loops or ([closure["loop"]] if closure else profile_loops(sk))},
                        "axis": ({"type": "sketch_axis", "axis": "y"} if f.name in rounded_loops else
                                 {"type": "sketch_axis", "axis": closure["axis"]} if closure else axes[ai % len(axes)]),
                        "angle": repr(round(sign * f.angle_deg, 9)), "convention": "sketch_normal",
                        **({"body_names": [f.name]} if op == "new_body" else {})})
            first = False
        elif f.kind in ("fillet", "chamfer"):
            if f.name in embedded:
                out.append({"id": nid, "name": f.name, "type": "fillet", "suppressed": True,
                            "edges": [], "edge_names": [], "radius": param_name(f.name, "D1")})
                nid += 1
                if upto == f.name:
                    return design_tail(name, feats, out, nid, fillets)
                continue
            picked = (fillets or {}).get(f.name)
            if picked is None:      # its edges are found in the design up to here (sw2sc.fillets)
                d = pend_tail(out, nid)
                skip(f.name, "a fillet or chamfer: which edges to round is picked in the rebuild")
                d["pending"] = f.name
                return d
            picked = list({n: (m, n) for m, n in picked}.values())   # an edge two SolidWorks faces share: once
            # (or one SolidCraft can't build: `left_out`)
            g = {"id": nid, "name": f.name, "type": f.kind, "suppressed": not picked or bool(fillets.get("leave:" + f.name)),
                 "edges": [list(m) for m, _n in picked], "edge_names": [n for _m, n in picked]}
            if f.kind == "fillet":
                g["tangent_chain"] = False
                # (a full round has no dimension: half the distance between its edges, as built)
                g["radius"] = repr(fillets["round:" + f.name]) if f.full_round else param_name(f.name, "D1")
                if fillets.get("ease:" + f.name) and not f.full_round:
                    g["radius"] += " - " + EASE_MM
            else:
                # which face the distance runs along: SolidCraft's `flip`, tried both ways
                g["distance"] = param_name(f.name, "D1")
                if f.chamfer_mm2 is not None:
                    g["distance2"] = param_name(f.name, f.chamfer_dim2)
                elif abs(f.chamfer_deg - 45) > 1e-9:
                    g["angle"] = f"{round(f.chamfer_deg, 9)} deg"
                flip = (fillets or {}).get("flip:" + f.name)
                if flip and not isinstance(flip, list):
                    g["flip"] = True
                if (fillets or {}).get("nochain:" + f.name):
                    g["tangent_chain"] = False
                if isinstance(flip, list):
                    # a chamfer some of whose edges take its two sides the other way round: theirs
                    # is a chamfer of its own (SolidCraft has one direction for a feature)
                    rest, turned = turned_chamfer(g, flip)
                    if turned is not None:
                        if rest is not None:
                            out.append(rest)
                            nid += 1
                        turned["id"] = nid
                        g = turned
            out.append(g)
        elif f.kind == "shell":
            if (fillets or {}).get("shell_cylinder:" + f.name):
                from .shell_cylinder import shell_cylinder
                converted = shell_cylinder(feats, out, f, nid, param_name)
                if converted is not None:
                    sketch, cavity, _params = converted
                    out.extend((sketch, cavity))
                    nid += 2
                    if f.name == upto:
                        break
                    continue
            got = (fillets or {}).get("shell:" + f.name)
            if got is None:
                d = pend_tail(out, nid)
                skip(f.name, "a shell: the face it opens at is picked in the rebuild")
                d["pending"] = f.name
                return d
            out.append({"id": nid, "name": f.name, "type": "shell", "suppressed": False,
                        "faces": [list(p) for p in got], "thickness": repr(f.thin_mm)})
        elif f.kind == "sheetedge":
            picked = (fillets or {}).get(f.name)
            if picked is None:
                d = pend_tail(out, nid)
                skip(f.name, "a flange: its edges are picked in the rebuild")
                d["pending"] = f.name
                return d
            once = {name: mid for mid, name in picked}
            how = (fillets or {}).get("edgeopt:" + f.name) or []
            height = (fillets or {}).get("edgeh:" + f.name)
            height = height if height is not None else f.depth_mm if f.depth_mm is not None else 10.0
            g = {"id": nid, "name": f.name, "type": "sheet_flange", "suppressed": False,
                 "edges": list(once.values()), "edge_names": list(once),
                 "height": repr(round(height, 9)), "angle": f"{round(f.angle_deg, 9)} deg",
                 "position": how[0] if how else "inside"}
            if len(how) > 1 and how[1]:
                g["flip"] = True
            if (fillets or {}).get("edgeoff:" + f.name) and f.hole.get("offset_mm") is not None:
                g["offset"] = repr(round(f.hole["offset_mm"], 9))
            if f.radius_mm is not None:
                g["radius"] = repr(round(f.radius_mm, 9))
            if len(how) > 3 and how[3]:
                g["bend_relief_shape"] = how[3]
            backs = how[2] if len(how) > 2 else []

            def setbacks(feature, back):
                for key, value in zip(("start_setback", "end_setback"), back):
                    if value > 0:
                        feature[key] = repr(round(value, 9))

            if len(backs) != len(picked) or not backs or all(b == backs[0] for b in backs):
                if backs:
                    setbacks(g, backs[0])
                out.append(g)
            else:
                for k, ((mid, name), back) in enumerate(zip(picked, backs)):
                    h = {**g, "id": nid + k, "name": f.name if not k else f"{f.name} ({k + 1})",
                         "edges": [mid], "edge_names": [name]}
                    setbacks(h, back)
                    out.append(h)
                nid += len(picked) - 1
        elif f.kind in ("sheetunfold", "sheetrefold"):
            g = {"id": nid, "name": f.name, "type": "sheet_unfold", "suppressed": False}
            if f.kind == "sheetrefold":
                g["refold"] = True
            out.append(g)
        elif f.kind == "sheetclose":
            pairs = (fillets or {}).get(f.name)
            if pairs is None:
                d = pend_tail(out, nid)
                skip(f.name, "a closed corner: its bends are picked in the rebuild")
                d["pending"] = f.name
                return d
            kind = (fillets or {}).get("closekind:" + f.name, "butt")
            for k, pair in enumerate(pairs):
                out.append({"id": nid + k, "name": f.name if not k else f"{f.name} ({k + 1})",
                            "type": "sheet_corner_join", "suppressed": False,
                            "covering": pair[0], "covered": pair[1], "kind": kind, "gap": "0.1 mm"})
            nid += max(0, len(pairs) - 1)
        elif f.kind == "sheetfold":
            sk = sk_of.get(f.profile)
            line = next((n for n in range(len(sk.lines)) if n not in sk.construction), None) if sk else None
            sj = next((g for g in out if g["id"] == ids.get(f.profile)), None)
            if line is None or sj is None or "sketch" not in sj:
                nid += 1
                continue
            how = (fillets or {}).get("fold:" + f.name) or []
            curve = f"l{line + 1}"
            wire = next((c for c in sj["sketch"]["curves"] if c["id"] == curve), None)
            if wire is None:
                nid += 1
                continue
            plane = sj["plane"]["plane"]

            def at(key):
                u, v = sj["sketch"]["points"][wire[key]]["pos"]
                return [round(o + u * x + v * y, 9)
                        for o, x, y in zip(plane["origin"], plane["x_dir"], plane["y_dir"])]

            g = {"id": nid, "name": f.name, "type": "sheet_fold", "suppressed": False,
                 "sketch": ids[f.profile], "curve": curve, "a": at("a"), "b": at("b"),
                 "angle": repr(round(f.angle_deg, 9)), "position": how[0] if how else "centerline"}
            if len(how) > 1 and how[1] is not None:
                g["stays"] = how[1]
            if f.radius_mm is not None:
                g["radius"] = repr(round(max(f.radius_mm, 0.001), 9))
            if len(how) > 2 and how[2]:
                g["flip"] = True
            out.append(g)
        elif f.kind == "sheetcorner":
            picked = (fillets or {}).get(f.name)
            if picked is None:
                d = pend_tail(out, nid)
                skip(f.name, "a corner: its edges are picked in the rebuild")
                d["pending"] = f.name
                return d
            g = {"id": nid, "name": f.name, "suppressed": False,
                 "edges": [e[0] for e in picked], "edge_names": [e[1] for e in picked]}
            size = repr(round(f.radius_mm or 0.0, 9))
            g.update({"type": "chamfer", "distance": size} if f.chamfer_deg is not None
                     else {"type": "fillet", "radius": size})
            out.append(g)
        elif f.kind == "sheetconvert":
            for sketch_name, faces in (fillets or {}).get("rips:" + f.name, []):
                if sketch_name not in ids or not faces:
                    continue
                out.append({"id": nid, "name": f"{f.name} ({sketch_name})", "type": "split_face",
                            "suppressed": False, "faces": faces, "sketch": ids[sketch_name],
                            "plane": {"name": "XY", "type": "origin"}})
                nid += 1
            got = (fillets or {}).get("convert:" + f.name)
            if got is None:
                d = pend_tail(out, nid)
                skip(f.name, "a sheet conversion: its faces are picked in the rebuild")
                d["pending"] = f.name
                return d
            body = next((x["body_names"][0] for x in out if x.get("body_names")), "Body1")
            if got.get("recognize"):
                rule = next((x.name for x in feats if x.kind == "sheetrule"), None)
                out.append({"id": nid, "name": f.name, "type": "sheet_recognize",
                            "suppressed": False, "body": body, "rule": rule})
            else:
                out.append({"id": nid, "name": f.name, "type": "sheet_convert", "suppressed": False,
                            "body": body, "face": got["face"], "bends": got["bends"],
                            "direction": got["direction"]})
        elif f.kind in ("sheetbase", "sheettab"):
            if f.profile not in sk_of:
                continue
            sk = sk_of[f.profile]
            loops = profile_loops(sk)
            how = (fillets or {}).get("sheet:" + f.name) or []
            block = (fillets or {}).get("block:" + f.name)
            g = {"id": nid, "name": f.name, "sketch": ids[f.profile], "suppressed": False}
            if f.kind == "sheettab" and how and how[0] == "split" and len(loops) > 1:
                for k, loop in enumerate(loops):
                    out.append({**g, "id": nid + k, "name": f.name if not k else f"{f.name} ({k + 1})",
                                "type": "sheet_tab", "profiles": {"type": "curves", "loops": [loop]}})
                nid += len(loops) - 1
            elif f.kind == "sheettab" and block is not None:
                rule = next((x for x in feats if x.kind == "sheetrule"), None)
                thick = rule.thin_mm if rule and rule.thin_mm is not None else 1.0
                if rule:
                    thick = (fillets or {}).get("thickness:" + rule.name, thick)
                out.append({**g, "type": "extrude", "operation": "join",
                            "profiles": {"type": "curves", "loops": loops},
                            "extent": {"convention": "total_distance", "direction": block,
                                       "distance": repr(round(thick, 9))}})
            elif f.kind == "sheettab":
                out.append({**g, "type": "sheet_tab", "profiles": {"type": "all"}})
            elif loops:
                profiles = {"type": "all"} if len(how) > 1 and how[1] == "all" else {"type": "curves", "loops": loops}
                out.append({**g, "type": "sheet_base", "profiles": profiles,
                            "flip": bool(how[0]) if how and isinstance(how[0], bool) else False,
                            "body_names": [f.name]})
            else:
                cur = [f"l{n + 1}" for n in range(len(sk.lines)) if n not in sk.construction] + \
                      [f"a{n + 1}" for n in range(len(sk.arcs)) if not _construction_arc(sk, n)]
                extent = how[0] if how and isinstance(how[0], str) else "symmetric"
                depth = f.depth_mm or 0.0
                dist = depth / 2 if extent == "symmetric" else depth
                out.append({**g, "type": "sheet_contour", "curves": _main_chain(sk, cur),
                            "distance": repr(round(dist, 9)), "symmetric": extent in ("symmetric", "symmetric_each"),
                            "reverse": extent == "negative", "orientation": how[1] if len(how) > 1 else "side1",
                            "body_names": [f.name]})
            first = False
        elif f.kind in ("loft", "loftcut"):
            guides = [(s, curves) for s in f.guides for curves in _guide_curves(sk_of[s])]
            # how its guides are followed: straight from section to section ("ruled"), as guide
            # rails ("rails") or not at all ("plain")
            way = (fillets or {}).get("loft:" + f.name) or ("ruled" if _ruled_loft(f, sk_of) else "rails")
            sections = []
            for s in f.sections:
                loops = profile_loops(sk_of[s])
                sections.append({"sketch": ids[s], "profiles": {"type": "curves", "loops": loops} if loops else {"type": "all"}})
            # ruled: a loft of its own between each two sections, joined
            pieces = [sections[n:n + 2] for n in range(len(sections) - 1)] if way == "ruled" else [sections]
            for n, piece in enumerate(pieces):
                op = "new_body" if first else ("cut" if f.kind == "loftcut" else "join")
                title = f.name if n + 1 == len(pieces) else f"{f.name} part {n + 1}"
                g = {"id": nid, "name": title, "type": "loft", "suppressed": False, "sections": piece, "operation": op}
                if way == "rails" and guides:
                    g["rails"] = [{"sketch": ids[s], "curves": curves} for s, curves in guides]
                if first:
                    g["body_names"] = [f.name]
                out.append(g)
                first = False
                if n + 1 < len(pieces):
                    nid += 1
        elif f.kind in ("sweep", "sweepcut"):
            if f.circle_mm is not None:
                path = sk_of.get(f.path)
                frame = _path_start_frame(path) if path else None
                if frame is None:
                    d = pend_tail(out, nid)
                    skip(f.name, "the circular sweep path has no usable start frame")
                    d["pending"] = f.name
                    return d
                origin, x_dir, y_dir = frame
                pname = param_name(f.name, f.circle_dim or "D1")
                out.append({"id": nid, "name": f.name + " profile", "type": "sketch", "suppressed": False,
                            "plane": {"type": "custom", "plane": {"origin": origin, "x_dir": x_dir, "y_dir": y_dir}},
                            "sketch": {"constraints": [{"id": "k1", "type": "diameter", "c": 0, "param": pname,
                                                        "value": round(f.circle_mm, 9)}],
                                       "points": [{"fixed": True, "id": "origin", "pos": [0.0, 0.0]}],
                                       "curves": [{"c": 0, "construction": False, "id": "c1",
                                                   "r": round(f.circle_mm / 2, 9), "type": "circle"}]}})
                profile_id = nid
                nid += 1
                apart = (fillets or {}).get("apart:" + f.name, False)
                op = "new_body" if first or apart else ("cut" if f.kind == "sweepcut" else "join")
                out.append({"id": nid, "name": f.name, "type": "sweep", "suppressed": False, "sketch": profile_id,
                            "profiles": {"type": "curves", "loops": [["c1"]]}, "path_sketch": ids[f.path],
                            "path": _sweep_path_curves(path), "operation": op,
                            **({"body_names": [f.name]} if op == "new_body" else {})})
                first = False
                nid += 1
                if f.name == upto:
                    break
                continue
            if f.helix:
                chosen = (fillets or {}).get("helix:" + f.name)
                if chosen is None:
                    d = pend_tail(out, nid)
                    skip(f.name, "a helical sweep: axis direction and hand are picked in the rebuild")
                    d["pending"] = f.name
                    return d
                sign, clockwise = chosen
                path = sk_of[f.path]
                axes, origin = path.plane
                c = path.points[path.circles[0][0]]
                base = [round(1000 * (origin[k] + c[0] * axes[0][k] + c[1] * axes[1][k]), 9) for k in range(3)]
                axis = [sign * x for x in axes[2]]
                loops = profile_loops(sk_of[f.profile])
                operation = "new_body" if first else ("cut" if f.kind == "sweepcut" else "join")
                out.append({"id": nid, "name": f.name, "type": "coil", "suppressed": False,
                            "sketch": ids[f.profile], "profiles": {"type": "curves", "loops": loops} if loops else {"type": "all"},
                            "base": base, "axis": axis, "pitch": repr(round(f.helix[0], 9)),
                            "turns": repr(round(f.helix[1], 9)), "clockwise": clockwise, "operation": operation,
                            **({"body_names": [f.name]} if first else {})})
                first = False
                nid += 1
                if f.name == upto:
                    break
                continue
            swap = (fillets or {}).get("swap:" + f.name, False)
            prof, path = (f.path, f.profile) if swap else (f.profile, f.path)
            psk = sk_of[path]
            path_curves = _sweep_path_curves(psk)
            op = "new_body" if first else ("cut" if f.kind == "sweepcut" else "join")
            perp = None
            if f.kind == "sweepcut" and not first:
                try:
                    perp = _sweep_perp_profile(sk_of[prof], psk)
                except Exception:  # noqa: BLE001
                    perp = None
            if perp:
                # the path lies in the profile's plane, which SolidCraft's sweep refuses: sweep a
                # synthetic profile square to the path at its start instead, and the native sweep
                # computes the mitre exactly
                origin, x_dir, y_dir, (cx, cy), rad, path_ids = perp
                on_origin = abs(cx) < 1e-9 and abs(cy) < 1e-9
                pts = [{"fixed": True, "id": "origin", "pos": [0.0, 0.0]}]
                if not on_origin:
                    pts.append({"fixed": False, "id": "p1", "pos": [cx, cy]})
                out.append({"id": nid, "name": f.name + " profile", "type": "sketch", "suppressed": False,
                            "plane": {"type": "custom", "plane": {"origin": origin, "x_dir": x_dir, "y_dir": y_dir}},
                            "sketch": {"constraints": [], "points": pts,
                                       "curves": [{"c": 0 if on_origin else 1, "construction": False, "id": "c1", "r": rad, "type": "circle"}]}})
                prof_id = nid
                nid += 1
                out.append({"id": nid, "name": f.name, "type": "sweep", "suppressed": False, "sketch": prof_id,
                            "profiles": {"type": "curves", "loops": [["c1"]]},
                            "path_sketch": ids[path], "path": path_ids, "operation": op})
            else:
                out.append({"id": nid, "name": f.name, "type": "sweep", "suppressed": False, "sketch": ids[prof],
                            "profiles": {"type": "curves", "loops": profile_loops(sk_of[prof])} if profile_loops(sk_of[prof]) else {"type": "all"},
                            "path_sketch": ids[path], "path": path_curves, "operation": op,
                            **({"body_names": [f.name]} if op == "new_body" else {})})
            first = False
        elif f.kind == "move":
            # the part's body moved as SolidWorks moved it (rotation, then translation)
            body = next((x["body_names"][0] for x in out if x.get("body_names")), None)
            rotation = f.rotation or ((1, 0, 0), (0, 1, 0), (0, 0, 1))
            t = f.translate or (0, 0, 0)
            if any(abs(rotation[k][c] - (k == c)) > 1e-9 for k in range(3) for c in range(3)):
                out.append({"id": nid, "name": f.name, "type": "move", "suppressed": False,
                            "bodies": [body] if body else [],
                            "matrix": [[float(x) for x in rotation[0]] + [float(t[0])],
                                       [float(x) for x in rotation[1]] + [float(t[1])],
                                       [float(x) for x in rotation[2]] + [float(t[2])], [0.0, 0.0, 0.0, 1.0]]})
            else:
                out.append({"id": nid, "name": f.name, "type": "move", "suppressed": False,
                            "bodies": [body] if body else [], "translate": [repr(round(x, 9)) for x in t]})
        elif f.kind == "scale":
            got = (fillets or {}).get("scale:" + f.name)
            if got is None:        # the point it scales about is chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a scale: the point it scales about is picked in the rebuild")
                d["pending"] = f.name
                return d
            body = next((x["body_names"][0] for x in out if x.get("body_names")), None)
            sx, sy, sz = f.scale
            g = {"id": nid, "name": f.name, "type": "scale", "suppressed": False,
                 "bodies": [body] if body else [], "origin": list(got)}
            if abs(sx - sy) < 1e-12 and abs(sx - sz) < 1e-12:
                g["factor"] = repr(sx)
            else:
                g["factors"] = [repr(sx), repr(sy), repr(sz)]
            out.append(g)
        elif f.kind == "dome":
            got = (fillets or {}).get("dome:" + f.name)
            if got is None:        # the circular face it sits on is chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a dome: the circular face it sits on is picked in the rebuild")
                d["pending"] = f.name
                return d
            # SolidCraft has no dome feature; it makes domes as a revolve of an arc (its button
            # heads do): a quarter profile on a plane through the face's axis, turned about it
            c, n, r = got
            h = f.dome_mm
            u = (1.0, 0.0, 0.0) if abs(n[0]) < 0.9 else (0.0, 1.0, 0.0)
            dot = sum(p * q for p, q in zip(u, n))
            u = [p - dot * q for p, q in zip(u, n)]
            ln = sum(x * x for x in u) ** 0.5
            u = [x / ln for x in u]
            big = (r * r + h * h) / (2 * h)
            pts = [{"fixed": True, "id": "origin", "pos": [0.0, 0.0]}, {"fixed": False, "id": "rim", "pos": [r, 0.0]},
                   {"fixed": False, "id": "apex", "pos": [0.0, h]}, {"fixed": False, "id": "ctr", "pos": [0.0, h - big]}]
            curves = [{"a": 0, "b": 1, "construction": False, "id": "l1", "type": "line"},
                      {"a": 1, "b": 2, "c": 3, "construction": False, "id": "a1", "type": "arc"},
                      {"a": 2, "b": 0, "construction": False, "id": "l2", "type": "line"}]
            out.append({"id": nid, "name": f.name + " profile", "type": "sketch", "suppressed": False,
                        "plane": {"type": "custom", "plane": {"origin": list(c), "x_dir": u, "y_dir": list(n)}},
                        "sketch": {"constraints": [], "curves": curves, "points": pts,
                                   "counters": {"a": 1, "c": 0, "k": 0, "l": 2}}})
            nid += 1
            out.append({"id": nid, "name": f.name, "type": "revolve", "sketch": nid - 1, "suppressed": False,
                        "operation": "join", "profiles": {"type": "curves", "loops": [["l1", "a1", "l2"]]},
                        "axis": {"type": "sketch_line", "curve": "l2"}, "angle": "360", "convention": "sketch_normal"})
        elif f.kind == "rib":
            # a wall from its sketch's open chain to the body. Its side of the sketch is recorded
            # (tried in the rebuild where it isn't); which way it fills, and whether its ends run
            # on, is chosen in the rebuild (verify)
            flip, extend, tried, *lean = (fillets or {}).get("rib:" + f.name, (False, True, None))
            sk = sk_of[f.profile]
            how = (("across", tried or 0) if tried is not None or not f.rib else
                   ribs.wall_side(f.rib["sides"], f.thin_mm, sk.plane, sk))
            if how is None:
                d = pend_tail(out, nid)
                skip(f.name, "a rib: its thickness doesn't fit the sketch plane tried")
                d["pending"] = f.name
                return d
            pname, sid = param_name(f.name, "D1"), ids[f.profile]
            chain = f.rib_walls or ribs.open_chain(sk)
            if how[1]:
                # SolidCraft's wall is always midway: its sketch stands half the thickness off, or
                # its contour does within the sketch (a copy of it where another feature uses the
                # sketch too)
                n = next(k for k, g in enumerate(out) if g["id"] == sid)
                if any(g is not f and f.profile in (g.profile, g.path) for g in feats):
                    out.append(dict(json.loads(json.dumps(out[n])), id=nid, name=f.name + " profile"))
                    n, sid = len(out) - 1, nid
                    nid += 1
                if how[0] == "along":
                    chain = ribs.write_beside(out[n]["sketch"], chain, how[1], f.thin_mm / 2, pname + "_half", f"r{nid}_")
                    if chain is None:
                        d = pend_tail(out, nid)
                        skip(f.name, "a rib beside a contour that isn't all lines")
                        d["pending"] = f.name
                        return d
                else:
                    out[n]["plane"] = {"type": "offset", "base": out[n]["plane"],
                                       "distance": f"{'-' if how[1] < 0 else ''}{pname} / 2"}
            g = {"id": nid, "name": f.name, "type": "rib", "sketch": sid, "suppressed": False,
                 "curves": chain, "thickness": pname, "whole_curves": True}
            if how[0] == "along":
                g["normal"] = True
            if f.rib_walls:
                g["web"] = True      # separate lines, one wall each
            if flip:
                g["flip"] = True
            if extend:
                g["extend"] = True
            if f.draft_deg:
                sign = "-" if lean and lean[0] else ""
                g["draft"] = sign + param_name(f.name, "D3")
                # SolidWorks sizes a drafted wall at its sketch line, SolidCraft midway between the
                # contour's ends: an in-plane wall is widened by what the draft takes over that rise
                if how == ("across", 0) and (h := ribs.rise(next(x for x in out if x["id"] == sid)["sketch"], chain)) > 0:
                    g["thickness"] = f"{pname} {'-' if sign else '+'} {round(2 * h, 9)} mm * tan({param_name(f.name, 'D3')})"
            out.append(g)
        elif f.kind == "pattern":
            got = (fillets or {}).get("pattern:" + f.name)
            if got is None:        # its direction or axis and what it repeats are chosen (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a pattern: its direction or axis and what it repeats are picked in the rebuild")
                d["pending"] = f.name
                return d
            pat, what = got
            by_name = {x["name"]: x["id"] for x in out}
            out.append({"id": nid, "name": f.name, "type": "pattern", "suppressed": False,
                        "features": [by_name[n] for n in what if n in by_name], "pattern": pat})
        elif f.kind == "thread":
            got = (fillets or {}).get("thread:" + f.name)
            if got is None:        # its face and start are chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a thread: its face and start are picked in the rebuild")
                d["pending"] = f.name
                return d
            face, start = got[:2]
            t = f.thread
            out.append({"id": nid, "name": f.name, "type": "thread", "suppressed": False, "face": list(face),
                        "from": list(start), "designation": f"M{t['diameter']:g}x{t['pitch']:g}",
                        **({"length": repr(t["length"])} if "length" in t else {}),
                        "modeled": True, "continuous_flanks": True})
            if len(got) > 2:
                out[-1]["_source_profile_hand"] = got[2]
        elif f.kind == "mirror":
            got = (fillets or {}).get("mirror:" + f.name)
            if got is None:        # its plane and what it mirrors are chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a mirror: its plane and what it mirrors are picked in the rebuild")
                d["pending"] = f.name
                return d
            plane, what = got
            g = {"id": nid, "name": f.name, "type": "mirror", "suppressed": False, "plane": {"type": "custom", "plane": plane}}
            if what == "body":     # the body so far, mirrored and joined
                body = next((x["body_names"][0] for x in out if x.get("body_names")), None)
                g.update({"features": [], "bodies": [body] if body else [], "combine": True})
            else:                  # these features replayed on the other side
                by_name = {x["name"]: x["id"] for x in out}
                g["features"] = [by_name[n] for n in what if n in by_name]
            out.append(g)
        elif f.kind == "split":
            got = (fillets or {}).get("split:" + f.name)
            if got is None:        # its tool and the piece it keeps are chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a split: its tool and the piece it keeps are picked in the rebuild")
                d["pending"] = f.name
                return d
            tool, keep = got
            body = next((x["body_names"][0] for x in out if x.get("body_names")), None)
            if body is None:
                # Defer the split until the rebuild names the target body.
                d = pend_tail(out, nid)
                skip(f.name, "a split: the body to split is named later in the rebuild")
                d["pending"] = f.name
                return d
            g = {"id": nid, "name": f.name, "type": "split", "suppressed": False, "body": body,
                 "plane": {"type": "origin", "name": "XY"}}
            if "line" in tool:     # a line or a connected chain of the named sketch
                g.update({"sketch": ids[f.profile], "line": tool["line"]})
                if tool.get("curves"):
                    g["curves"] = tool["curves"]
            elif "tool" in tool:
                g["tool"] = tool["tool"]
            else:
                g["plane"] = {"type": "custom", "plane": tool["plane"]}
            out.append(g)
            if keep is not None:   # the other piece removed (SolidCraft names it "<body> (1)")
                nid += 1
                gone = body + " (1)" if keep == 0 else body
                out.append({"id": nid, "name": f.name + " (removed)", "type": "remove", "suppressed": False,
                            "bodies": [gone]})
        elif f.kind == "surfcut":
            # the cutting sheets imported (the first under the boundary surface's name where it
            # made it), the solid split by each in turn; the pieces all stay — the delete body
            # feature after it removes what SolidWorks removed
            at = next(i for i, y in enumerate(feats) if y is f)
            imp_nm = next((x.name for x in reversed(feats[:at]) if x.cls == "moNetBlend_c"),
                          None) or f.name + " surface"
            body = next((x["body_names"][0] for x in out if x.get("body_names")), None)
            for k, (txt, pt) in enumerate(f.sheets):
                nm_k = imp_nm if k == 0 else f"{imp_nm} ({k + 1})"
                out.append({"id": nid, "name": nm_k, "type": "import", "suppressed": False,
                            "file": nm_k + ".step", "step": txt})
                nid += 1
                out.append({"id": nid, "name": f.name if k == 0 else f"{f.name} ({k + 1})",
                            "type": "split", "suppressed": False, "body": body,
                            "plane": {"type": "origin", "name": "XY"},
                            "tool": {"body": nm_k, "point": list(pt)}})
                nid += 1
            nid -= 1   # the shared increment below counts the last one
        elif f.kind == "thicken":
            got = (fillets or {}).get("thicken:" + f.name)
            if got is None:
                d = pend_tail(out, nid)
                skip(f.name, "a thickened surface: its bodies are picked in the rebuild")
                d["pending"] = f.name
                return d
            out.append({"id": nid, "name": f.name + " (stitch)", "type": "stitch",
                        "suppressed": False, "bodies": [got["tool"]], "tolerance": "0"})
            nid += 1
            out.append({"id": nid, "name": f.name, "type": "combine", "suppressed": False,
                        "target": got["target"], "tools": [got["tool"]], "operation": got["op"],
                        "keep_tools": False})
        elif f.kind == "combine":
            got = (fillets or {}).get("combine:" + f.name)
            if got is None:       # the bodies it takes are chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a combine: its bodies are picked in the rebuild")
                d["pending"] = f.name
                return d
            out.append({"id": nid, "name": f.name, "type": "combine", "suppressed": False,
                        "target": got["target"], "tools": got["tools"], "operation": got["op"],
                        "keep_tools": False})
        elif f.kind == "deletebody":
            gone = (fillets or {}).get("deletebody:" + f.name)
            if gone is None:       # the body it removed is chosen in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, "a removed body: which body it removed is picked in the rebuild")
                d["pending"] = f.name
                return d
            out.append({"id": nid, "name": f.name, "type": "remove", "suppressed": False,
                        "bodies": gone if isinstance(gone, list) else [gone]})
        elif f.kind == "hole":
            through, flip = (fillets or {}).get("hole:" + f.name, (False, False))
            h = f.hole
            if f.points3d:
                # one SolidCraft hole per 3D placement point (the face isn't a sketch plane),
                # each on the axis the part's own solid gives it (_hole_point_axes)
                for k, (pt, a) in enumerate(f.hole_axes):
                    g = {"id": nid, "name": f.name if not k else f"{f.name} ({k + 1})", "type": "hole",
                         "suppressed": False, "diameter": param_name(f.name, "diameter"),
                         "direction": [-c for c in a] if flip else list(a),
                         "position": [c * 1000 for c in pt]}
                    if "depth" in h and not through:
                        g["depth"] = param_name(f.name, "depth")
                    if "cs_diameter" in h:
                        g["hole"] = {"type": "countersink", "cs_diameter": param_name(f.name, "cs_diameter"),
                                     "cs_angle": f"{h.get('cs_angle', 90)} deg"}
                    elif "cb_diameter" in h:
                        g["hole"] = {"type": "counterbore", "cb_diameter": param_name(f.name, "cb_diameter"),
                                     "cb_depth": param_name(f.name, "cb_depth")}
                    if "tip_angle" in h and "depth" in g:
                        g.setdefault("hole", {"type": "drilled"})["tip_angle"] = f"{h['tip_angle']} deg"
                    out.append(g)
                    nid += 1
                nid -= 1   # the shared increment below counts the last one
            else:
                sk = sk_of[f.profile]
                (_x, _y, nrm), t = sk.plane
                pids = [p for p in sorted(sk.points) if not (p == 1 and max(map(abs, sk.points[p])) < 1e-12)]
                # the hole points are the sketch's own points, not the ends or centres of curves
                # drawn in it (construction to place them)
                on_curve = {q for ln in sk.lines for q in ln} | {q for a in sk.arcs for q in a} | {c for c, _r in sk.circles}
                pids = [p for p in pids if p not in on_curve] or pids
                chosen = (fillets or {}).get("holepts:" + f.name)
                if chosen:
                    pids = [p for p in pids if p in chosen] or pids
                    if chosen <= set(sk.placed_points):
                        # the record marks these as the user's points, so all are drilled, wherever they lie
                        pids = [p for p in sorted(chosen) if p != _origin_point(sk)]
                # a point at the sketch's origin (a hole on a part's axis): SolidCraft's fixed origin point
                at_origin = _origin_point(sk) in chosen if chosen and chosen <= set(sk.placed_points) else not pids and 1 in sk.points
                g = {"id": nid, "name": f.name, "type": "hole", "suppressed": False,
                     "diameter": param_name(f.name, "diameter"),
                     "direction": [-c for c in nrm],
                     "position": [t[k] * 1000 + sk.points[pids[0]][0] * 1000 * sk.plane[0][0][k] +
                                  sk.points[pids[0]][1] * 1000 * sk.plane[0][1][k] for k in range(3)] if pids else
                     ([t[k] * 1000 for k in range(3)] if at_origin else [0, 0, 0]),
                     "points": {"sketch": ids[f.profile], "ids": [f"p{p}" for p in pids] + (["origin"] if at_origin else []),
                                **({"flip": True} if flip else {})}}
                if "depth" in h and not through:
                    g["depth"] = param_name(f.name, "depth")
                if "cs_diameter" in h:
                    g["hole"] = {"type": "countersink", "cs_diameter": param_name(f.name, "cs_diameter"),
                                 "cs_angle": f"{h.get('cs_angle', 90)} deg"}
                elif "cb_diameter" in h:
                    g["hole"] = {"type": "counterbore", "cb_diameter": param_name(f.name, "cb_diameter"),
                                 "cb_depth": param_name(f.name, "cb_depth")}
                if "tip_angle" in h and "depth" in g:
                    g.setdefault("hole", {"type": "drilled"})["tip_angle"] = f"{h['tip_angle']} deg"
                out.append(g)
        elif f.kind == "import":
            # the body as it was imported, the features after it built on it
            if f.import_step is None and f.import_body:
                from . import geometry
                f.import_step = geometry.body_step(f.import_body, f.name) or ""
            out.append({"id": nid, "name": f.name, "type": "import", "suppressed": False,
                        "file": f.name + ".step", "step": f.import_step or ""})
            first = False
        elif f.kind in ("draft", "moveface"):
            got = (fillets or {}).get(f.kind + ":" + f.name)
            if got is None:        # its faces (a draft's neutral plane and pull) are found in the design so far (verify)
                d = pend_tail(out, nid)
                skip(f.name, f"a {f.kind}: its faces are found in the design built so far")
                d["pending"] = f.name
                return d
            if f.kind == "draft" and isinstance(got, dict):
                normal = got["normal"]
                k = min(range(3), key=lambda i: abs(normal[i]))
                axis = [float(i == k) for i in range(3)]
                dot = sum(a * n for a, n in zip(axis, normal))
                x = [a - dot * n for a, n in zip(axis, normal)]
                ln = math.sqrt(sum(c * c for c in x))
                x = [c / ln for c in x]
                y = [normal[1] * x[2] - normal[2] * x[1], normal[2] * x[0] - normal[0] * x[2],
                     normal[0] * x[1] - normal[1] * x[0]]
                out.append({"id": nid, "name": f.name, "type": "draft", "suppressed": False,
                            "faces": [got["face"]], "angle": f"{round(f.draft_deg or 0, 9)} deg",
                            "neutral": {"type": "custom", "plane": {"origin": got["origin"],
                                        "x_dir": [round(v, 12) for v in x], "y_dir": [round(v, 12) for v in y]}},
                            "pull": got["pull"]})
            elif f.kind == "draft":
                faces, origin, pull = got
                a = [1.0, 0.0, 0.0] if abs(pull[0]) < 0.9 else [0.0, 1.0, 0.0]
                dot = sum(p * q for p, q in zip(a, pull))
                x = [p - dot * q for p, q in zip(a, pull)]
                ln = sum(c * c for c in x) ** 0.5
                x = [c / ln for c in x]
                y = [pull[1] * x[2] - pull[2] * x[1], pull[2] * x[0] - pull[0] * x[2], pull[0] * x[1] - pull[1] * x[0]]
                out.append({"id": nid, "name": f.name, "type": "draft", "suppressed": False,
                            "faces": [list(p) for p in faces], "angle": param_name(f.name, "D1"),
                            "neutral": {"type": "custom", "plane": {"origin": list(origin), "x_dir": x, "y_dir": y}},
                            "pull": list(pull)})
            else:
                faces, sign = got
                out.append({"id": nid, "name": f.name, "type": "offset_face", "suppressed": False,
                            "faces": [list(p) for p in faces],
                            "distance": param_name(f.name, "D1") if sign > 0 else "-" + param_name(f.name, "D1")})
        elif f.kind == "plane":
            (x, y, _n), t = f.frame
            base = {"type": "custom", "plane": {"origin": [c * 1000 for c in t], "x_dir": list(x), "y_dir": list(y)}}
            out.append({"id": nid, "name": f.name, "type": "construction_plane", "suppressed": False,
                        "plane": {"type": "offset", "base": base, "distance": "0"}})
        elif f.kind in ("sheetrule", "absorbed"):
            # These records supply settings or refer to geometry written elsewhere.
            pass
        else:
            # a kind no branch writes: it would leave the design silently short of the tree
            skip(f.name, f"kind {f.kind!r}: the design writer writes no feature for it")
        nid += 1
        if f.name == upto:
            break
    return design_tail(name, feats, _loose_curves(out, ids, sk_of), nid, fillets)


def _end_at_sketch_point(g: dict, feats: list, out: list) -> dict | None:
    """The extent of an extrude its feature ends at a point of an earlier sketch, following that
    point, where the point is written and lies exactly at the depth found; None where not."""
    f = next((f for f in feats if f.name == g["name"] and f.kind in ("boss", "cut")), None)
    ext = g["extent"]
    if f is None or f.end_type != 3 or not f.end_point or set(ext) != {"convention", "direction", "distance"} \
            or ext["direction"] not in ("positive", "negative"):
        return None
    before = {x["id"]: x for x in out[:next(n for n, x in enumerate(out) if x is g)] if x.get("type") == "sketch"}
    sources = [x.name for x in feats if x.fid == f.end_point[0] and x.kind == "sketch"]
    source = [x for x in before.values() if sources == [x["name"]]]
    own = before.get(g.get("sketch"))
    if len(source) != 1 or own is None or any(x["plane"].get("type") != "custom" for x in (own, source[0])):
        return None
    point = next((p for p in source[0]["sketch"]["points"] if p["id"] == f"p{f.end_point[1]}"), None)
    if point is None:
        return None
    to, start = source[0]["plane"]["plane"], own["plane"]["plane"]
    at = [to["origin"][k] + point["pos"][0] * to["x_dir"][k] + point["pos"][1] * to["y_dir"][k] for k in range(3)]
    x, y = start["x_dir"], start["y_dir"]
    normal = (x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0])
    run = sum((at[k] - start["origin"][k]) * normal[k] for k in range(3))
    if abs(run - float(ext["distance"]) * (1 if ext["direction"] == "positive" else -1)) > 1e-6:
        return None
    return {**ext, "distance": "0", "to": [round(v, 9) + 0.0 for v in at],
            "to_ref": {"type": "sketch_point", "sketch": source[0]["id"], "point": point["id"]}}


def design_tail(name: str, feats: list[Feature], out: list, nid: int, fillets: dict | None = None) -> dict:
    """The design from its features: the model parameters the sketches' dimensions, the
    extrudes' depths and the fillets' radii drive."""
    from . import imported_anchors
    imported_anchors.link(out, feats)
    written = {g["name"] for g in out}
    params = [dict(p) for f in feats if f.kind == "sketch" and f.name in written for p in f.sketch.params]
    by_name = {p["name"]: p for p in params}
    for f in feats:
        if f.kind != "sketch" or f.name not in written or not f.sketch.planes:
            continue
        origin = f.sketch.planes[0][2]
        if not origin.startswith("shared sketch: ") or "'s " not in origin:
            continue
        source = origin[len("shared sketch: "):].split("'s ", 1)[0]
        prefix, base = param_name(f.name, "D1")[:-2], param_name(source, "D1")[:-2]
        for p in params:
            if not p["name"].startswith(prefix):
                continue
            other = by_name.get(base + p["name"][len(prefix):])
            if other and p["expr"] == other["expr"] and p["unit"] == other["unit"]:
                p["expr"] = other["name"]
    params += [{"name": param_name(f.name, "D1"), "expr": repr(round(f.radius_mm, 9)), "model": True, "unit": "mm"}
               for f in feats if f.kind in ("fillet", "chamfer") and f.name in written and not f.full_round]
    by_param = {g["name"] for g in out if g.get("angle") == param_name(g["name"], "D1")}
    params += [{"name": param_name(f.name, "D1"), "expr": f"{round(f.draft_deg or 0, 9)} deg", "model": True, "unit": "deg"}
               for f in feats if f.kind == "draft" and f.name in written and f.name in by_param]
    params += [{"name": param_name(f.name, "D1"), "expr": repr(round(f.move_mm, 9)), "model": True, "unit": "mm"}
               for f in feats if f.kind == "moveface" and f.name in written]
    params += [{"name": param_name(f.name, "D1"), "expr": repr(round(f.thin_mm, 9)), "model": True, "unit": "mm"}
               for f in feats if f.kind == "rib" and f.name in written]
    params += [{"name": param_name(f.name, "D3"), "expr": f"{round(f.draft_deg, 9)} deg", "model": True, "unit": "deg"}
               for f in feats if f.kind == "rib" and f.draft_deg and f.name in written]
    halves = {c.get("param") for g in out if g.get("type") == "sketch" for c in g["sketch"]["constraints"]}
    params += [{"name": half, "expr": param_name(f.name, "D1") + " / 2", "model": True, "unit": "mm"}
               for f in feats if f.kind == "rib" and (half := param_name(f.name, "D1") + "_half") in halves]
    params += [{"name": param_name(f.name, f.chamfer_dim2), "expr": repr(round(f.chamfer_mm2, 9)), "model": True, "unit": "mm"}
               for f in feats if f.kind == "chamfer" and f.chamfer_mm2 is not None and f.name in written]
    params += [{"name": param_name(f.name, k), "expr": repr(v), "model": True, "unit": "mm"}
               for f in feats if f.kind == "hole" and f.name in written for k, v in f.hole.items()
               if k in ("diameter", "depth", "cs_diameter", "cb_diameter", "cb_depth")]
    params += [{"name": param_name(f.name, f.circle_dim or "D1"), "expr": repr(round(f.circle_mm, 9)),
                "model": True, "unit": "mm"} for f in feats if f.circle_mm is not None and f.name in written]
    converted_shells = set()
    shells = {f.name: f for f in feats if f.kind == "shell"}
    if shells:
        from .shell_cylinder import shell_cylinder
        for i, g in enumerate(out):
            if g["name"] in shells and g.get("type") == "extrude":
                converted = shell_cylinder(feats, out[:i], shells[g["name"]], 0, param_name)
                if converted:
                    params.extend(converted[2])
                    converted_shells.add(g["name"])
    for g in out:  # each extrude's depth as a model parameter, named after SolidWorks' D1@<feature>
        if g["name"] in converted_shells:
            continue
        ext = g.get("extent") if g.get("type") == "extrude" else None
        held = _end_at_sketch_point(g, feats, out) if ext else None
        if held:        # it has no depth of its own
            g["extent"] = held
        elif ext and not ext.get("through_all"):
            pname = param_name(g["name"], "D1")
            field = "to_offset" if "to_offset" in ext else "distance"
            params.append({"name": pname, "expr": ext[field], "model": True, "unit": "mm"})
            ext[field] = pname
            if "distance2" in ext:
                pname2 = param_name(g["name"], "D2")
                params.append({"name": pname2, "expr": ext["distance2"], "model": True, "unit": "mm"})
                ext["distance2"] = pname2
    drafts = {f.name: f.draft_deg_sides for f in feats if f.kind in ("boss", "cut") and f.draft_deg_sides}
    for g in out:  # each extrude's draft angles, D3 and D4
        for field, k, n in (("taper", "D3", 0), ("taper2", "D4", 1)):
            if g.get("type") == "extrude" and str(g["extent"].get(field, "")).lstrip("-") == param_name(g["name"], k):
                params.append({"name": param_name(g["name"], k), "expr": f"{round(drafts[g['name']][n], 9)} deg", "model": True, "unit": "deg"})
    used = {c.get('param') for g in out if g.get('type') == 'sketch' for c in g['sketch']['constraints']}
    for f in feats:
        pname = param_name(f.name, 'D1')
        if f.kind == 'boss' and f.depth_mm is not None and pname in used and not any(p['name'] == pname for p in params):
            params.append({'name': pname, 'expr': repr(round(f.depth_mm, 9)), 'model': True, 'unit': 'mm'})
    for p in list(params):
        derived = p['name'] + '_radius'
        if derived in used and not any(q['name'] == derived for q in params):
            params.append({'name': derived, 'expr': p['name'] + ' / 2', 'model': True, 'unit': 'mm'})
    from .thread_profiles import apply as apply_thread_profiles
    nid = apply_thread_profiles(feats, out, nid)
    d = {"format": "solidcraft/55", "name": name, "units": "mm", "params": params, "features": out, "next_id": nid}
    f = next((f for f in feats if f.kind == "sheetrule"), None)
    if f:
        rec = f.rule or {}
        thickness = f.thin_mm if f.thin_mm is not None else rec.get("thickness", 1.0)
        thickness = (fillets or {}).get("thickness:" + f.name, thickness)
        radius = f.radius_mm if f.radius_mm is not None else rec.get("bend_radius", 0.0)
        k = getattr(f, "k_factor", None)
        k = k if k is not None else rec.get("k_factor", 0.5)
        rule = {"name": f.name, "thickness": repr(round(thickness, 9)),
                "bend_radius": repr(round(max(radius, 0.001), 9)), "k_factor": repr(round(k, 9))}
        gap = next((g.hole["gap_mm"] for g in feats if g.kind == "sheetedge" and
                    g.hole.get("gap_mm") is not None), None)
        if gap is not None:
            rule.update({"gap": repr(round(gap, 9)), "corner_relief_shape": "tear"})
        d["sheet"] = {"rules": [rule], "active": f.name}
    from . import redundant
    redundant.mark(d["features"], d["params"])
    return d
