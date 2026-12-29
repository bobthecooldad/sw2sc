"""A coaxial blind cut and two equal rim rounds can leave a sharp inner shell.

The exact offset of the two rounds vanishes when their radius equals the wall
thickness. A cylindrical cavity then represents the shell without asking the
kernel to build a zero-radius inner torus.
"""
import math


def _dot(a, b):
    return sum(x*y for x, y in zip(a, b))


def _sub(a, b):
    return [x-y for x, y in zip(a, b)]


def _cross(a, b):
    return [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]]


def _circle_extrude(g, by_id):
    ext = g.get("extent", {})
    if (g.get("type") != "extrude" or g.get("suppressed") or ext.get("convention") != "total_distance"
            or ext.get("direction") not in ("positive", "negative") or
            any(k in ext for k in ("start_offset", "taper", "taper2", "through_all"))):
        return None
    sk = by_id.get(g.get("sketch"))
    if not sk or sk.get("plane", {}).get("type") != "custom":
        return None
    plane, data = sk["plane"]["plane"], sk["sketch"]
    loops = g.get("profiles", {}).get("loops")
    if not loops or len(loops) != 1 or len(loops[0]) != 1:
        return None
    curves = data["curves"]
    matches = [(i, c) for i, c in enumerate(curves) if c["id"] == loops[0][0] and c["type"] == "circle"
               and not c.get("construction")]
    if len(matches) != 1:
        return None
    ci, circle = matches[0]
    pos = data["points"][circle["c"]]["pos"]
    if math.hypot(*pos) > 1e-7:
        return None
    x, y, origin = plane["x_dir"], plane["y_dir"], plane["origin"]
    normal = _cross(x, y)
    if abs(_dot(normal, normal)-1) > 1e-7:
        return None
    if ext["direction"] == "negative":
        normal = [-v for v in normal]
    return sk, origin, normal, circle["r"], ci


def shell_cylinder(feats, out, shell, nid, param_name):
    """Return a constrained cavity for the uniquely identified source sequence."""
    if shell.kind != "shell" or not shell.thin_mm or shell.thin_mm <= 0 or not shell.mirror_face:
        return None
    at = next((i for i, f in enumerate(feats) if f.name == shell.name), 0)
    operations = [f for f in feats[:at] if f.kind not in ("sketch", "plane", "absorbed")]
    if [f.kind for f in operations] != ["boss", "fillet", "cut"]:
        return None
    boss, fil, cut = operations
    t = shell.thin_mm
    if (shell.mirror_face != ("end", cut.fid, 1) or fil.full_round or fil.variable_radii_mm
            or not fil.radius_mm or abs(fil.radius_mm-t) > 1e-7 or len(fil.edges) != 2
            or not boss.depth_mm or boss.depth_mm <= 2*t or not cut.depth_mm or abs(cut.depth_mm-t) > 1e-7
            or boss.mid_plane or cut.mid_plane or boss.through_all or cut.through_all
            or any(boss.draft_deg_sides) or any(cut.draft_deg_sides) or boss.both_ways or cut.both_ways):
        return None
    ends = set()
    for edge in fil.edges:
        if len(edge) != 2 or any(fid != boss.fid for _, fid, _ in edge):
            return None
        if {k for k, _, _ in edge} != {"side", "end"}:
            return None
        ends.add(next(v for k, _, v in edge if k == "end"))
    if ends != {0, 1}:
        return None
    by_id = {g["id"]: g for g in out}
    by_name = {g["name"]: g for g in out}
    if any(f.name not in by_name for f in operations):
        return None
    bg, fg, cg = (by_name[f.name] for f in operations)
    if (bg.get("operation") != "new_body" or cg.get("operation") != "cut" or fg.get("suppressed")
            or fg.get("type") != "fillet" or fg.get("radius") != param_name(fil.name, "D1")):
        return None
    try:
        bs, origin, axis, r, ci = _circle_extrude(bg, by_id)
        _cs, co, ca, cr, _ = _circle_extrude(cg, by_id)
    except (TypeError, KeyError, ValueError):
        return None
    if not (r > 0 and 0 < cr < r-t-1e-7 and _dot(_sub(co, origin), _sub(co, origin)) < 1e-12
            and _dot(_sub(ca, axis), _sub(ca, axis)) < 1e-12):
        return None
    points = fg.get("edges") or []
    if len(points) != 2:
        return None
    distances = []
    for p in points:
        v = _sub(p, origin)
        along = _dot(v, axis)
        radial = _sub(v, [along*x for x in axis])
        if abs(math.sqrt(_dot(radial, radial))-r) > 1e-5:
            return None
        distances.append(along)
    if any(abs(a-b) > 1e-5 for a, b in zip(sorted(distances), (0, boss.depth_mm))):
        return None
    data = bs["sketch"]
    dims = [c for c in data["constraints"] if c.get("c") == ci and c.get("type") in ("diameter", "radius")
            and c.get("param") and not c.get("driven")]
    if len(dims) != 1:
        return None
    dim = dims[0]
    thickness = param_name(shell.name, "D1")
    radius = param_name(shell.name, "cavity_radius")
    expr = dim["param"] + (" / 2" if dim["type"] == "diameter" else "") + " - " + thickness
    boss_depth = param_name(boss.name, "D1")
    direction = bg["extent"]["direction"]
    offset = ("-" if direction == "negative" else "") + thickness
    import copy
    sketch = {"id": nid, "name": shell.name + " cavity", "type": "sketch", "suppressed": False,
              "plane": copy.deepcopy(bs["plane"]), "sketch": {
                  "points": [{"id": "origin", "pos": [0, 0], "fixed": True}],
                  "curves": [{"id": "c1", "type": "circle", "c": 0, "r": r-t, "construction": False}],
                  "constraints": [{"id": "k1", "type": "radius", "c": 0, "param": radius, "value": r-t}],
                  "counters": {"c": 1, "k": 1}}}
    feature = {"id": nid+1, "name": shell.name, "type": "extrude", "suppressed": False,
               "sketch": nid, "operation": "cut", "profiles": {"type": "curves", "loops": [["c1"]]},
               "extent": {"convention": "total_distance", "direction": direction, "start_offset": offset,
                          "distance": boss_depth + " - 2 * " + thickness}}
    params = [{"name": thickness, "expr": repr(t), "model": True, "unit": "mm"},
              {"name": radius, "expr": expr, "model": True, "unit": "mm"}]
    return sketch, feature, params
