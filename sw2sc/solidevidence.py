"""Correcting and augmenting the feature tree from the part's own saved solid: the surface a
surface cut used, a rib's wall, a hole's placement, the tagged faces, and the sketch corrections
the saved geometry decides. Split out of features.py."""
from __future__ import annotations

import math
import re

from .features import _name, TOL
from .sketchread import _loops


def _absorb_surface_inputs(feats: list) -> list:
    """A decoded surface cut's inputs: the boundary surface it used is absorbed (its geometry is
    the cut's sheet, imported from the solid), and so is a 3D sketch that made the surface's
    curves when nothing solid stands between it and the boundary surface."""
    for i, f in enumerate(feats):
        if f.kind != "surfcut":
            continue
        for j in range(i - 1, -1, -1):
            g = feats[j]
            if g.kind in ("boss", "cut", "revolve", "revcut", "sweep", "sweepcut", "loft", "loftcut", "import"):
                break
            if g.kind == "tbd" and g.cls == "moNetBlend_c":
                g.kind, g.reason = "absorbed", "its surface is the cut's sheet, imported from the solid"
                for k in range(j - 1, -1, -1):
                    h = feats[k]
                    if h.kind in ("boss", "cut", "revolve", "revcut", "sweep", "sweepcut", "loft", "loftcut", "import"):
                        break
                    if h.kind == "tbd" and h.cls == "mo3DProfileFeature_c":
                        h.kind, h.reason = "absorbed", "its curves made the surface the cut uses"
                        break
                break
    return feats


def _cut_sheet(sw, fid: int, name: str) -> list:
    """A surface cut's cutting sheets [(STEP text, a point on it in mm)]: the saved solid's
    faces tagged kind 53 with the cut's feature id (the cut's own imprint), one extended
    one-face sheet per face (geometry.cut_sheets). Empty when they aren't there."""
    from . import geometry, parasolid
    srcs = geometry.parasolid_sources(sw)
    if not srcs:
        return []
    try:
        part = parasolid.read(srcs[0][1])
    except Exception:  # noqa: BLE001
        return []
    N = part.nodes
    names: dict = {}
    ids = []
    for face in part.of_type("FACE"):
        a, hops = face.f.get("attributes_groups"), 0
        while a and a in N and hops < 64:
            hops += 1
            at = N[a]
            if at.name != "ATTRIBUTE":
                break
            d = at.f.get("definition")
            if d not in names:
                dn = N.get(d)
                idn = N.get(dn.f.get("identifier")) if dn else None
                v = idn.f.get("string") if idn else None
                names[d] = "".join(v) if isinstance(v, list) else (v or "")
            if names[d] == "FACE_ID_2001":
                vals = []
                for p in at.f.get("fields") or []:
                    nv = N.get(p)
                    if nv and nv.name == "INT_VALUES":
                        vals += list(nv.f.get("values") or [])
                if len(vals) >= 2 and vals[0] == 53 and vals[1] == fid:
                    ids.append(face.index)
            a = at.f.get("next")
    if not ids:
        return []
    return geometry.cut_sheets(part, ids, name)


def _face_points(N: dict, face) -> list:
    """The points of a face's vertices (metres), loop by loop, fin by fin."""
    out = []
    lp, hops = face.f.get("loop"), 0
    while lp and lp in N and N[lp].name == "LOOP" and hops < 256:
        hops += 1
        first = N[lp].f.get("fin")
        fin, n = first, 0
        while fin and fin in N and n < 4096:
            n += 1
            vx = N.get(N[fin].f.get("vertex"))
            pt = N.get(vx.f.get("point")) if vx else None
            if pt and pt.f.get("pvec"):
                out.append(tuple(pt.f["pvec"]))
            fin = N[fin].f.get("forward")
            if fin == first:
                break
        lp = N[lp].f.get("next")
    return out


def _hole_planes(sw, feats) -> None:
    """Plane candidates for a hole's placement sketch from the hole itself in the part's solid
    (the idea ported from cadkit-kernel crates/ck-swedit/src/hole.rs, MIT OR Apache-2.0: the
    sketch's normal is the hole's axis, a standard axis where it is one, at the hole's entry):
    the cylinders tagged with the hole's feature id give its axes and a point on each (Parasolid
    writes it at the entry face on the samples read). Each frame square to a standard axis that is
    a hole axis, set so that a sketch point lies on a hole axis, is scored by how many of the
    sketch's points lie on one; the best go first (a hole on a model face: FTC 09's Hole1 had only
    the Front plane, its plate lying in XZ)."""
    holes = [f for f in feats if f.kind == "hole" and f.profile]
    if not holes:
        return
    tagged = _tagged_faces(sw)
    if not tagged:
        return
    sk_of = {f.name: f.sketch for f in feats if f.kind == "sketch" and f.sketch}
    dot = lambda a, c: sum(p * q for p, q in zip(a, c))  # noqa: E731
    cross = lambda a, c: (a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0])  # noqa: E731
    units = [tuple(float(i == k) * sg for i in range(3)) for k in range(3) for sg in (1.0, -1.0)]
    for h in holes:
        sk = sk_of.get(h.profile)
        if sk is None or not sk.points:
            continue
        cyls = [fl for (_kind, fid, _loc), faces in sorted(tagged.items()) if fid == h.fid
                for typ, fl in faces if typ == "CYLINDER" and isinstance(fl, dict) and fl.get("axis")]
        axes = []
        for c in cyls:
            a = tuple(float(round(x)) for x in c["axis"])
            if max(map(abs, c["axis"])) > 1 - 1e-9 and (a, c["pvec"]) not in axes:
                axes.append((a, c["pvec"]))
        if not axes:
            continue

        def on_axis(w):
            for a, pv in axes:
                d = tuple(w[i] - pv[i] for i in range(3))
                if math.sqrt(max(0.0, dot(d, d) - dot(d, a) ** 2)) < 1e-6:
                    return True
            return False
        scored = []
        for a, pv in axes:
            for n in (a, tuple(-x for x in a)):
                for x in units:
                    if abs(dot(x, n)) > 1e-9:
                        continue
                    y = cross(n, x)
                    for u, v in sk.points.values():
                        t = tuple(pv[i] - u * x[i] - v * y[i] for i in range(3))
                        hits = sum(on_axis(tuple(t[i] + p * x[i] + q * y[i] for i in range(3))) for p, q in sk.points.values())
                        scored.append((hits, (x, y, n), t))
        best = max(s[0] for s in scored)
        # ties: first the frame whose origin is the world origin moved along the axis (a sketch
        # on a face keeps its standard plane's origin); at most four, as the search tries every
        # plane of every sketch together
        top = sorted((s for s in scored if s[0] == best),
                     key=lambda s: math.sqrt(max(0.0, dot(s[2], s[2]) - dot(s[2], s[1][2]) ** 2)))
        for _hits, fr, t in reversed(top[:4]):
            sk.add_plane((fr, t), "the hole's own axis in the solid (after cadkit-kernel's hole.rs)", first=True)


def _hole_point_axes(sw, feats) -> None:
    """Each 3D-placed hole point's axis from the hole's own cylinders in the part's solid (the
    tags of _tagged_faces, as in _hole_planes): the point lies on the axis line of the hole
    drilled there, and the cylinder's radius is the hole's. The axis is oriented into the
    material by the wall face's trimmed extent (its edge charts run from the entry at the point
    to the wall's far end); the rebuild's flip pick settles the rest. A sketch point no tagged
    cylinder of the hole's radius holds drills no hole in the solid (a construction point): it
    is left out, and the solid's own count decides in the rebuild. No axis is guessed."""
    holes = [f for f in feats if f.kind == "hole" and f.points3d]
    if not holes:
        return
    tagged = _tagged_faces(sw)
    dot = lambda a, c: sum(p * q for p, q in zip(a, c))  # noqa: E731
    for h in holes:
        cyls = [fl for (_kind, fid, _loc), faces in sorted(tagged.items()) if fid == h.fid
                for typ, fl in faces if typ == "CYLINDER" and isinstance(fl, dict) and fl.get("axis")]
        axes = []
        for pt in h.points3d:
            for c in cyls:
                a, pv = c["axis"], c["pvec"]
                d = tuple(pt[i] - pv[i] for i in range(3))
                if math.sqrt(max(0.0, dot(d, d) - dot(d, a) ** 2)) >= 1e-6:
                    continue
                if "diameter" in h.hole and abs(c.get("radius", 0.0) - h.hole["diameter"] / 2000) > 1e-5:
                    continue   # not this hole's wall (a radius that isn't the hole's)
                ss = [dot(tuple(q[i] - pt[i] for i in range(3)), a)
                      for q in (c.get("edge_points") or []) + (c.get("face_points") or [])]
                ss = [s for s in ss if abs(s) > 1e-9]
                if not ss:
                    continue   # no trimmed extent to orient by: another wall of the hole may
                far = max(ss, key=abs)
                axes.append((pt, a if far > 0 else tuple(-x for x in a)))
                break
        if axes:
            h.hole_axes = axes
        else:
            h.kind, h.reason = "tbd", "hole's placement: no point's cylinder found in the solid"


def _saved_circular_edges(sw) -> list:
    """Circular edges in the part's own saved solid, with their loop orientation."""
    from . import geometry, parasolid, xtgeom
    out = []
    for _name, data in geometry.parasolid_sources(sw):
        try:
            bodies = xtgeom.Converter(parasolid.read(data)).bodies()
        except Exception:  # noqa: BLE001
            continue
        for body in bodies:
            for shell in body.outer + body.voids:
                for face in shell.faces:
                    for loop in face.loops:
                        for edge, orientation in loop.edges:
                            if edge.curve[0] == "circle" and edge.start and edge.end:
                                out.append(edge)
    return out


def _correct_sketch_from_saved(sk: Sketch, edges: list) -> None:
    """Resolve a repeated sketch's ambiguous centres and arc senses from its saved circular edges."""
    if not sk.planes:
        return
    (x, y, normal), origin = sk.planes[0][0], sk.planes[0][1]
    dot = lambda a, b: sum(u * v for u, v in zip(a, b))  # noqa: E731

    def world(p):
        return tuple(origin[i] + p[0] * x[i] + p[1] * y[i] for i in range(3))

    def point_id(p):
        q = [p[i] - origin[i] for i in range(3)]
        uv = (dot(q, x), dot(q, y))
        pid = min(sk.points, key=lambda k: math.dist(sk.points[k], uv))
        return pid if math.dist(sk.points[pid], uv) <= 5e-5 else None

    for n, (a, b, ctr) in enumerate(list(sk.arcs)):
        centre = world(sk.points[ctr])
        radius = math.dist(sk.points[a], sk.points[ctr])
        choices = set()
        for edge in edges:
            _kind, c, normal2, _axis, r = edge.curve[:5]
            if math.dist(centre, c) > 1e-6 or abs(radius - r) > 1e-6 or abs(dot(c, normal) - dot(origin, normal)) > 5e-5:
                continue
            ends = [world(sk.points[p]) for p in (a, b)]
            saved = [edge.start.point, edge.end.point]
            if math.dist(saved[0], saved[1]) < TOL or not any(min(math.dist(p, q) for q in saved) <= 5e-5 for p in ends):
                continue
            forward = edge.same_sense == (dot(normal2, normal) > 0)
            start, end = saved if forward else saved[::-1]
            first, last = point_id(start), point_id(end)
            if first is not None and last is not None and first != last:
                choices.add((first, last))
        if len(choices) == 1:
            a2, b2 = next(iter(choices))
            sk.arcs[n] = (a2, b2, ctr)

    full = []
    for edge in edges:
        if math.dist(edge.start.point, edge.end.point) >= TOL:
            continue
        centre = edge.curve[1]
        radius = edge.curve[4]
        pid = point_id(centre)
        if pid is None:
            continue
        if any(p != pid and abs(math.dist(sk.points[p], sk.points[pid]) - radius) <= 1e-6 for p in sk.points):
            full.append((centre, pid, radius))
    for n, (ctr, radius) in enumerate(list(sk.circles)):
        centre = world(sk.points[ctr])
        if any(math.dist(centre, c) <= 1e-6 and abs(radius - r) <= 1e-6 for c, _p, r in full):
            continue
        best = {}
        for c, pid, r in full:
            best[(pid, r)] = min(best.get((pid, r), float("inf")), math.dist(centre, c))
        if not best:
            continue
        (pid, r), distance = min(best.items(), key=lambda item: item[1])
        if sum(abs(d - distance) <= 1e-9 for d in best.values()) == 1:
            sk.circles[n] = (pid, r)


def _select_boss_loops(sw, feats: list, targets: set[str]) -> None:
    """Select contours whose geometry belongs to each repeated feature's own saved side faces."""
    tagged = _tagged_faces(sw)
    if not tagged:
        return
    sketches = {f.name: f.sketch for f in feats if f.kind == "sketch" and f.sketch}
    for f in feats:
        if f.kind not in ("boss", "cut") or f.profile not in targets:
            continue
        sk = sketches.get(f.profile)
        if not sk or not sk.planes:
            continue
        loops = [ids for ids, _poly in _loops(sk)]
        if len(loops) < 2:
            continue
        (x, y, _normal), origin = sk.planes[0][0], sk.planes[0][1]
        world = lambda p: tuple(origin[i] + p[0] * x[i] + p[1] * y[i] for i in range(3))  # noqa: E731
        own = [(key, kind, surface) for key, surfaces in tagged.items() if key[1] == f.fid and key[0] in (74, 83)
               for kind, surface in surfaces]
        selected = []
        for ids in loops:
            evidence = False
            if len(ids) == 1 and ids[0].startswith("c"):
                n = int(ids[0][1:]) - 1
                if n < len(sk.circles):
                    ctr, radius = sk.circles[n]
                    centre = world(sk.points[ctr])
                    for _key, kind, surface in own:
                        if kind != "CYLINDER" or abs(surface.get("radius", 0) - radius) > 1e-6:
                            continue
                        axis = surface.get("axis")
                        if not axis:
                            continue
                        delta = [surface["pvec"][i] - centre[i] for i in range(3)]
                        along = sum(delta[i] * axis[i] for i in range(3))
                        off = math.sqrt(max(0.0, sum(v * v for v in delta) - along * along))
                        if off <= 1e-6:
                            evidence = True
                            break
            else:
                points = set()
                for curve in ids:
                    n = int(curve[1:]) - 1
                    if curve.startswith("l") and n < len(sk.lines):
                        points.update(sk.lines[n])
                    elif curve.startswith("a") and n < len(sk.arcs):
                        points.update(sk.arcs[n][:2])
                for _key, _kind, surface in own:
                    for p in surface.get("face_points", []):
                        if any(math.dist(world(sk.points[q]), p) <= 5e-5 for q in points if q in sk.points):
                            evidence = True
                            break
                    if evidence:
                        break
            if evidence:
                selected.append(ids)
        if selected and len(selected) < len(loops):
            f.selected_loops = selected


def _correct_repeated_sketches(sw, feats: list) -> None:
    uses = {}
    for f in feats:
        if f.kind in ("boss", "cut") and f.profile:
            uses[f.profile] = uses.get(f.profile, 0) + 1
    targets = {name for name, count in uses.items() if count > 1}
    if not targets:
        return
    edges = _saved_circular_edges(sw)
    if not edges:
        return
    for f in feats:
        if f.kind == "sketch" and f.name in targets and f.sketch:
            _correct_sketch_from_saved(f.sketch, edges)
    _select_boss_loops(sw, feats, targets)


def _shared_sketches(out: list) -> None:
    """A sketch used by a second feature is written again as `SketchN<k>`: no points and no plane
    reference of its own, only which of SketchN's contours it takes (moContourChooser_c, not
    read). It is given SketchN's geometry and planes; the rebuild check says if that holds.
    SolidWorks makes it as the feature is made, so its id is the feature's and one, and its record
    comes after the feature's: the sketch before that one in the records is another feature's."""
    import copy
    solid = ("boss", "cut", "revolve", "revcut")
    copies = {f.name for f in out if f.kind == "sketch" and re.match(r"^.*<\d+>$", f.name)}
    by_id = {f.fid: f for f in out if f.fid and f.kind != "sketch"}
    owner = {f.name: by_id.get(f.fid - 1) for f in out if f.kind == "sketch" and f.name in copies and f.fid}
    real = None
    for f in out:
        if f.kind == "sketch" and f.name not in copies:
            real = f.name
        elif f.kind in solid and real and owner.get(f.profile) not in (None, f):
            f.profile = real
    base = {f.name: f.sketch for f in out if f.sketch and f.sketch.points}
    moves = []
    for f in out:
        made = owner.get(f.name) if f.kind == "sketch" else None
        if made is not None and made.kind in solid and f.name.rsplit("<", 1)[0] in base:
            made.profile = f.name
            moves.append((f, made))
    for f in out:
        s = f.sketch
        m = re.match(r"^(.*)<\d+>$", f.name)
        if not s or s.points or s.planes or not m or m.group(1) not in base:
            continue
        src = base[m.group(1)]
        new = copy.deepcopy(src)
        new.name, new.offset, new.end, new.used = s.name, s.offset, s.end, False
        new.planes = [(x, t, f"shared sketch: {src.name}'s {how}") for x, t, how in src.planes]
        f.sketch = new
        if owner.get(f.name) is not None:
            continue
        index = out.index(f)
        for previous in reversed(out[:index]):
            if previous.kind in ("boss", "cut") and previous.profile == m.group(1):
                previous.profile = f.name
                moves.append((f, previous))
                break
    for sketch, feature in moves:
        out.remove(sketch)
        out.insert(out.index(feature), sketch)


def _face_edge_points(N: dict, face) -> list:
    """Points marking where a face is trimmed (metres): the chart points of its intersection-
    curve edges and the centres of its circular edges (a hole wall's two ends)."""
    out = []
    lp, hops = face.f.get("loop"), 0
    while lp and lp in N and N[lp].name == "LOOP" and hops < 256:
        hops += 1
        first = N[lp].f.get("fin")
        fin, n = first, 0
        while fin and fin in N and n < 4096:
            n += 1
            e = N.get(N[fin].f.get("edge"))
            cv = N.get(e.f.get("curve")) if e else None
            if cv:
                if cv.f.get("chart"):
                    ch = N.get(cv.f["chart"])
                    if ch:
                        out += [tuple(p) for p in ch.f.get("hvec") or []]
                elif cv.name == "CIRCLE" and (cv.f.get("pvec") or cv.f.get("centre")):
                    out.append(tuple(cv.f.get("pvec") or cv.f["centre"]))
            fin = N[fin].f.get("forward")
            if fin == first:
                break
        lp = N[lp].f.get("next")
    return out


def _tagged_faces(sw) -> dict:
    """The faces of the part's own solid by the tag SolidWorks puts on each (with help from
    cadkit-kernel: the Parasolid attribute `FACE_ID_2001`, integers [kind, feature id, stamp, 0,
    local index, ...]; as read on our own samples, kind 40 an end, 74 a boss's side, 83 a cut's
    side, 72 a fillet's face): (kind, feature id, local) -> [(surface type, its fields)], metres."""
    from . import geometry, parasolid
    srcs = geometry.parasolid_sources(sw)
    if not srcs:
        return {}
    try:
        part = parasolid.read(srcs[0][1])
    except Exception:  # noqa: BLE001
        return {}
    N = part.nodes
    names = {}
    out: dict = {}
    for face in part.of_type("FACE"):
        surf = N.get(face.f.get("surface"))
        if not surf:
            continue
        a, hops = face.f.get("attributes_groups"), 0
        while a and a in N and hops < 64:
            hops += 1
            at = N[a]
            if at.name != "ATTRIBUTE":
                break
            d = at.f.get("definition")
            if d not in names:
                dn = N.get(d)
                idn = N.get(dn.f.get("identifier")) if dn else None
                v = idn.f.get("string") if idn else None
                names[d] = "".join(v) if isinstance(v, list) else (v or "")
            if names[d] == "FACE_ID_2001":
                vals = []
                for p in at.f.get("fields") or []:
                    nv = N.get(p)
                    if nv and nv.name == "INT_VALUES":
                        vals += list(nv.f.get("values") or [])
                if len(vals) >= 5:
                    out.setdefault((vals[0], vals[1], vals[4]), []).append(
                        (surf.name, dict(surf.f, face_points=_face_points(N, face),
                                         edge_points=_face_edge_points(N, face))))
            a = at.f.get("next")
    return out


