"""Sketch-plane alternatives for rounds which a solid fillet cannot build.

Only a pair of overlapping rounds in an axial revolve, or rounds at the
corners of a cut's straight sketch, are considered. The ordinary rebuild
search still checks the finished solid against the saved part.
"""
import math


def _circle_intersections(a, ra, b, rb):
    d = math.dist(a, b)
    if d <= 1e-9 or d >= ra + rb - 1e-9 or d <= abs(ra - rb) + 1e-9:
        return []
    u = [(b[i] - a[i]) / d for i in range(2)]
    x = (ra * ra - rb * rb + d * d) / (2 * d)
    h = math.sqrt(max(0., ra * ra - x * x))
    return [(a[0] + x*u[0] - s*h*u[1], a[1] + x*u[1] + s*h*u[0]) for s in (1, -1)]


def _pair(f, feature):
    if (f.kind != "fillet" or f.full_round or f.variable_radii_mm or not f.radius_mm
            or not math.isfinite(f.radius_mm) or len(f.edges) != 1):
        return None
    edge = f.edges[0]
    if len(edge) != 2 or any(k != "side" or fid != feature.fid for k, fid, _ in edge):
        return None
    try:
        names = tuple(feature.sketch.numbered[n] for _, _, n in edge)
        return names if names[0] != names[1] else None
    except KeyError:
        return None


def revolve_plan(rev, sketch, first, second, axis):
    """Find two overlapping rounds at a shoulder, neck and axial circle."""
    if not isinstance(axis, dict) or axis.get("type") != "sketch_axis" or axis.get("axis") != "y":
        return None
    # Face numbers refer to the revolve, and sketch numbering is independent
    # of the feature's own id.
    class Source:
        fid = rev.fid
    src = Source()
    src.sketch = sketch
    a, b = _pair(first, src), _pair(second, src)
    if not a or not b or len(set(a) & set(b)) != 1:
        return None
    neck = next(iter(set(a) & set(b)))
    shoulder = next(iter(set(a) - {neck}))
    arc = next(iter(set(b) - {neck}))
    def line(name):
        if not name.startswith("l") or not name[1:].isdigit() or int(name[1:]) < 1:
            return None
        i = int(name[1:]) - 1
        return sketch.lines[i] if 0 <= i < len(sketch.lines) else None
    sh, ne = line(shoulder), line(neck)
    if not sh or not ne or not arc.startswith("a") or not arc[1:].isdigit():
        return None
    i = int(arc[1:]) - 1
    if not 0 <= i < len(sketch.arcs):
        return None
    try:
        aa, ab, ac = sketch.arcs[i]
        pts = {p: tuple(x * 1000 for x in v) for p, v in sketch.points.items()}
        common = set(sh) & set(ne)
        far = set(ne) & {aa, ab}
        if len(common) != 1 or len(far) != 1:
            return None
        n0, n1 = next(iter(common)), next(iter(far))
        outer = next(p for p in sh if p != n0)
        if n0 == n1:
            return None
        q, n, end, center = pts[outer], pts[n0], pts[n1], pts[ac]
        r1, r2 = first.radius_mm, second.radius_mm
        if (min(r1, r2) <= 0 or abs(q[1]-n[1]) > 1e-7 or abs(n[0]-end[0]) > 1e-7
                or abs(center[0]) > 1e-7 or abs(abs(q[0]-n[0])-r1) > 1e-7):
            return None
        side = 1 if n[0] > 0 else -1
        direction = 1 if end[1] > n[1] else -1
        if n[0]*q[0] <= 0 or abs(end[1]-n[1]) <= r1 + 1e-7:
            return None
        radius = math.dist(center, end)
        if radius <= r2 or abs(math.dist(center, pts[aa])-radius) > 1e-6:
            return None
        # An ordinary second round would reach the neck before the first
        # round finishes. Its centre supplies the branch for the trimmed arc.
        radicand = (radius+r2)**2 - (abs(n[0])+r2)**2
        if radicand <= 0:
            return None
        ideal_y = center[1] - direction * math.sqrt(radicand)
        p = (n[0], n[1] + direction*r1)
        if direction * (p[1]-ideal_y) <= 1e-7:
            return None
        c1 = (q[0], n[1] + direction*r1)
        opts = _circle_intersections(p, r2, center, radius+r2)
        if not opts:
            return None
        c2 = min(opts, key=lambda v: math.dist(v, (side*(abs(n[0])+r2), ideal_y)))
        if side*c2[0] <= 0:
            return None
        t = tuple(center[k] + (c2[k]-center[k])*radius/(radius+r2) for k in range(2))
        return dict(shoulder=shoulder, neck=neck, arc=arc, outer=outer, neck_start=n0,
                    arc_end=n1, center=ac, p=p, c1=c1, c2=c2, t=t, r1=r1, r2=r2,
                    first=first.name, second=second.name)
    except (KeyError, IndexError, TypeError, ValueError, StopIteration):
        return None


def _point(sk, name, xy):
    sk["points"].append({"id": name, "pos": list(xy), "fixed": False})
    return len(sk["points"]) - 1


def _arc(sk, name, a, b, center):
    p, q, c = (sk["points"][i]["pos"] for i in (a, b, center))
    cross = (p[0]-c[0])*(q[1]-c[1]) - (p[1]-c[1])*(q[0]-c[0])
    if cross < 0:
        a, b = b, a
    sk["curves"].append({"id": name, "type": "arc", "a": a, "b": b, "c": center, "construction": False})
    sk["counters"]["a"] = max(sk["counters"].get("a", 0), int(name[1:]))
    return len(sk["curves"]) - 1


def _constraint(sk, **c):
    n = max((int(c["id"][1:]) for c in sk["constraints"] if c.get("id", "").startswith("k")
             and c["id"][1:].isdigit()), default=0) + 1
    sk["constraints"].append(dict(c, id="k" + str(n)))
    sk["counters"]["k"] = n


def _curve(sk, name):
    return next((i for i, c in enumerate(sk["curves"]) if c["id"] == name), None)


def apply_revolve(sk, loops, plan, param_name, source_sketch):
    """Replace the two rounds with constrained arcs in the revolve profile."""
    if not any(all(plan[k] in loop for k in ("shoulder", "neck", "arc")) for loop in loops):
        return None
    sh, ne, ar = (_curve(sk, plan[k]) for k in ("shoulder", "neck", "arc"))
    if None in (sh, ne, ar):
        return None
    curves = sk["curves"]
    q = next((i for i, p in enumerate(sk["points"]) if p["id"] == f"p{plan['outer']}"), None)
    if q is None:
        return None
    original_arc = curves[ar]
    neck_point = next((i for i in (original_arc["a"], original_arc["b"])
                       if sk["points"][i]["id"] == f"p{plan['arc_end']}"), None)
    if neck_point is None:
        return None
    # Keep the original shoulder and neck as construction geometry for the
    # tangent constraints and for the source's dimensions.
    curves[sh]["construction"] = curves[ne]["construction"] = True
    p = _point(sk, "round_end", plan["p"])
    c1 = _point(sk, "round_center_1", plan["c1"])
    c2 = _point(sk, "round_center_2", plan["c2"])
    t = _point(sk, "round_tangent", plan["t"])
    original_arc["a" if original_arc["a"] == neck_point else "b"] = t
    count = sk["counters"].get("a", 0)
    a_name, b_name = f"a{count+1}", f"a{count+2}"
    ai, bi = _arc(sk, a_name, q, p, c1), _arc(sk, b_name, p, t, c2)
    for index, name, r in ((ai, plan["first"], plan["r1"]), (bi, plan["second"], plan["r2"])):
        _constraint(sk, type="radius", c=index, param=param_name(name, "D1"), value=r)
    _constraint(sk, type="tangent", a=ai, b=sh)
    _constraint(sk, type="point_on_curve", p=p, c=ne)
    _constraint(sk, type="tangent", a=bi, b=ar)
    # An unhandled offset dimension may be the width of this shoulder.
    # The recorded value must identify that width uniquely among offsets.
    offsets = [(n, v) for n, cls, v, h in source_sketch.dims if cls == "sgSkOffsetDim" and not h]
    width = plan["r1"]
    matches = [(n, v) for n, v in offsets if abs(abs(v)*1000-width) < 1e-7]
    if len(matches) == 1:
        n, v = matches[0]
        shoulder = curves[sh]
        a, b = shoulder["a"], shoulder["b"]
        if sk["points"][a]["pos"][0] > sk["points"][b]["pos"][0]:
            a, b = b, a
        pname = param_name(source_sketch.name, n)
        # An inferred offset may already use this parameter for another
        # constraint. The shoulder supplies the measured distance here.
        sk["constraints"] = [c for c in sk["constraints"] if c.get("param") != pname]
        _constraint(sk, type="distance_x", p=a, q=b, param=pname, value=abs(v)*1000)
        if not any(p["name"] == pname for p in source_sketch.params):
            source_sketch.params.append(dict(name=pname, expr=repr(round(abs(v)*1000, 9)), model=True, unit="mm"))
    out = []
    for loop in loops:
        if plan["shoulder"] not in loop or plan["neck"] not in loop:
            out.append(loop)
            continue
        n = len(loop)
        start = next((i for i in range(n) if loop[i] == plan["shoulder"] and loop[(i+1)%n] == plan["neck"]), None)
        if start is not None:
            seq = loop[start:] + loop[:start]
            out.append([a_name, b_name] + seq[2:])
        else:
            start = next((i for i in range(n) if loop[i] == plan["neck"] and loop[(i+1)%n] == plan["shoulder"]), None)
            if start is None:
                return None
            seq = loop[start:] + loop[:start]
            out.append([b_name, a_name] + seq[2:])
    return out


def cut_plan(cut, sketch, fillet):
    """Find perpendicular, adjacent sketch lines at every selected cut edge."""
    if (fillet.kind != "fillet" or fillet.full_round or fillet.variable_radii_mm
            or not fillet.radius_mm or not math.isfinite(fillet.radius_mm) or fillet.radius_mm <= 0 or not fillet.edges
            or cut.kind != "cut" or cut.regions or cut.selected_loops is not None):
        return None
    r = fillet.radius_mm
    corners, used = [], set()
    try:
        for edge in fillet.edges:
            if any(k != "side" or fid != cut.fid for k, fid, _ in edge):
                return None
            names = tuple(sketch.numbered[n] for _, _, n in edge)
            if (len(names) != 2 or names[0] == names[1] or
                    any(not n.startswith("l") or not n[1:].isdigit() or int(n[1:]) < 1 for n in names)):
                return None
            lines = [sketch.lines[int(n[1:])-1] for n in names]
            common = set(lines[0]) & set(lines[1])
            if len(common) != 1 or used.intersection(names):
                return None
            corner = next(iter(common))
            p = tuple(1000*x for x in sketch.points[corner])
            units = []
            for line in lines:
                far = next(x for x in line if x != corner)
                q = tuple(1000*x for x in sketch.points[far])
                length = math.dist(p, q)
                if length <= r + 1e-7:
                    return None
                units.append(tuple((q[k]-p[k])/length for k in range(2)))
            u, v = units
            if abs(sum(u[k]*v[k] for k in range(2))) > 1e-8:
                return None
            ends = [tuple(p[k] + w[k]*r for k in range(2)) for w in units]
            center = tuple(p[k] + (u[k]+v[k])*r for k in range(2))
            corners.append((names, corner, ends, center))
            used.update(names)
    except (KeyError, IndexError, ValueError, StopIteration):
        return None
    return dict(corners=corners, radius=r, name=fillet.name) if corners else None


def apply_cut(sk, loops, plan, param_name):
    """Round the corners in the cut sketch while retaining its source lines."""
    import copy
    pairs = []
    for names, corner, ends, center in plan["corners"]:
        indexes = [_curve(sk, n) for n in names]
        if None in indexes or not any(
                any(loop[i] == names[0] and loop[(i+1) % len(loop)] == names[1]
                    or loop[i] == names[1] and loop[(i+1) % len(loop)] == names[0]
                    for i in range(len(loop))) for loop in loops):
            return None
        pairs.append((names, indexes, ends, center))
    curves = sk["curves"]
    remap = {}
    for _names, indexes, _ends, _center in pairs:
        for i in indexes:
            dup = copy.deepcopy(curves[i])
            dup["id"] = "original_" + dup["id"]
            dup["construction"] = True
            remap[i] = len(curves)
            curves.append(dup)
    for c in sk["constraints"]:
        keys = ["l"]
        if c["type"] in ("parallel", "tangent", "equal", "perpendicular"):
            keys += ["a", "b"]
        if c["type"] in ("radius", "diameter", "point_on_curve"):
            keys += ["c"]
        for key in keys:
            if c.get(key) in remap:
                c[key] = remap[c[key]]
    out = [list(loop) for loop in loops]
    for n, (names, indexes, ends, center) in enumerate(pairs):
        ps = [_point(sk, f"round_cut_{n}_{k}", xy) for k, xy in enumerate(ends)]
        cp = _point(sk, f"round_cut_center_{n}", center)
        for i, p in zip(indexes, ps):
            curve = curves[i]
            original = curves[remap[i]]
            shared = set((curve["a"], curve["b"])) & set((original["a"], original["b"]))
            # The corner is the endpoint shared by the two original lines.
            other = indexes[1] if i == indexes[0] else indexes[0]
            other_original = curves[remap[other]]
            corner = set((original["a"], original["b"])) & set((other_original["a"], other_original["b"]))
            if len(shared) != 2 or len(corner) != 1:
                return None
            j = next(iter(corner))
            curve["a" if curve["a"] == j else "b"] = p
        arcname = "a" + str(sk["counters"].get("a", 0) + 1)
        ai = _arc(sk, arcname, ps[0], ps[1], cp)
        _constraint(sk, type="radius", c=ai, param=param_name(plan["name"], "D1"), value=plan["radius"])
        for i, p in zip(indexes, ps):
            _constraint(sk, type="point_on_curve", p=p, c=remap[i])
            _constraint(sk, type="tangent", a=ai, b=remap[i])
        for loop in out:
            if all(name in loop for name in names):
                loop.append(arcname)
    return out
