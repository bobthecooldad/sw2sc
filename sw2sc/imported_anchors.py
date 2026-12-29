"""Link detached construction points to corroborated vertices of an imported body."""
import math
import re
from functools import lru_cache
from .nurbs import Curve, expand_knots

SKETCH_TOL_M = 1e-9
MATCH_TOL_MM = 1e-6


def candidates(sk):
    """Find detached construction-line ends related to recorded model-edge circles."""
    drawn = {p for line in sk.lines for p in line} | {p for arc in sk.arcs for p in arc}
    drawn.update(c for c, _ in sk.circles)
    drawn.update(p for c, m, _ in sk.ellipses for p in (c, m))
    drawn.update(p for a, b, c, _ in sk.conics for p in (a, b, c))
    drawn.update(p for spline in sk.splines for p in spline)
    drawn.update(sk.circle_markers)
    on_edge = set()
    for kind, groups in sk.relations:
        if kind != 12:
            continue
        for group in groups:
            points = [h for cls, h in group if cls == "point"]
            arcs = [h for cls, h in group if cls == "arc"]
            if len(points) != 1 or len(arcs) > 1 or len(group) != len(points) + len(arcs):
                continue
            h = points[0]
            if not 0 <= h < len(sk.raw_point_ids):
                continue
            pid = sk.raw_point_ids[h]
            if pid in drawn or sk.point_flags.get(pid) not in (1, 2) or pid not in sk.points:
                continue
            circles = []
            for i, rec in enumerate(sk.record_circles):
                if rec is None:
                    continue
                c, r, external = rec
                if external and c in sk.points and r in sk.points and abs(
                        math.dist(sk.points[pid], sk.points[c]) - math.dist(sk.points[r], sk.points[c])) < SKETCH_TOL_M:
                    circles.append(i)
            if len(circles) == 1 and (not arcs or arcs[0] == circles[0]):
                on_edge.add(pid)
    return [(a, b) for rec in sk.record_lines if rec is not None
            for a, b, external, construction in [rec]
            if a != b and not external and construction and a in on_edge and b in on_edge]


def middle(edge):
    """The length midpoint, using the same 64 chords as SolidCraft for splines."""
    degree, controls, knots = edge
    c = Curve(degree, knots, controls)
    lo, hi = c.domain
    pts = [c(lo + (hi - lo) * i / 64) for i in range(65)]
    lengths = [math.dist(a, b) for a, b in zip(pts, pts[1:])]
    left = sum(lengths) / 2
    if not math.isfinite(left) or left <= 1e-12:
        return None
    for i, length in enumerate(lengths):
        if left <= length:
            frac = left / length if length else 0
            return c(lo + (hi - lo) * (i + frac) / 64)
        left -= length
    return None


@lru_cache(maxsize=2)
def spline_edges(step):
    """Read complete non-rational spline edges from the converter's own STEP writer."""
    if len(step) > 128 * 1024 * 1024:
        return None
    points, vertices, edges, splines, solids = {}, {}, [], {}, 0
    refs = lambda s: [int(n) for n in re.findall(r"#(\d+)", s)]
    try:
        for line in step.splitlines():
            if not line.startswith("#") or "=" not in line:
                continue
            number, item = line[1:].split("=", 1)
            if item.startswith("SHELL_BASED_SURFACE_MODEL("):
                return None
            if item.startswith(("MANIFOLD_SOLID_BREP(", "BREP_WITH_VOIDS(")):
                solids += 1
            if item.startswith("CARTESIAN_POINT('',(") and item.endswith("));"):
                xyz = tuple(map(float, item[len("CARTESIAN_POINT('',("):-3].split(",")))
                if len(xyz) == 3 and all(map(math.isfinite, xyz)):
                    points[int(number)] = xyz
            elif item.startswith("VERTEX_POINT("):
                rs = refs(item)
                if len(rs) == 1:
                    vertices[int(number)] = rs[0]
            elif item.startswith("EDGE_CURVE("):
                rs = refs(item)
                if len(rs) == 3:
                    edges.append(rs)
            elif item.startswith("B_SPLINE_CURVE_WITH_KNOTS("):
                splines[int(number)] = item
        if solids != 1:
            return None
        pattern = re.compile(r"^B_SPLINE_CURVE_WITH_KNOTS\('',(\d+),\(([^()]*)\),\.UNSPECIFIED\.,\.F\.,\.F\.,\(([^()]*)\),\(([^()]*)\),\.UNSPECIFIED\.\);$")
        result, used = [], set()
        for a, b, cid in edges:
            if cid in used:
                continue
            used.add(cid)
            m = pattern.fullmatch(splines.get(cid, ""))
            if not m:
                continue
            degree, ps, ms, ks = m.groups()
            degree, ids = int(degree), refs(ps)
            ms, ks = list(map(int, ms.split(","))), list(map(float, ks.split(",")))
            if not 1 <= degree <= 7 or not degree < len(ids) <= 512 or len(ms) != len(ks):
                continue
            if any(not 0 < m <= 8 for m in ms) or not all(map(math.isfinite, ks)):
                continue
            if any(x >= y for x, y in zip(ks, ks[1:])) or sum(ms) != len(ids) + degree + 1:
                continue
            controls = [points[n] for n in ids]
            ends = points[vertices[a]], points[vertices[b]]
            if not ((math.dist(ends[0], controls[0]) < MATCH_TOL_MM and math.dist(ends[1], controls[-1]) < MATCH_TOL_MM)
                    or (math.dist(ends[1], controls[0]) < MATCH_TOL_MM and math.dist(ends[0], controls[-1]) < MATCH_TOL_MM)):
                continue
            result.append((degree, controls, expand_knots(ks, ms)))
        return result
    except (ValueError, KeyError):
        return None


def world(g, p):
    try:
        plane, (u, v) = g["plane"]["plane"], p["pos"]
        at = [plane["origin"][k] + u * plane["x_dir"][k] + v * plane["y_dir"][k] for k in range(3)]
        return at if all(map(math.isfinite, at)) else None
    except (KeyError, IndexError, TypeError, ValueError):
        return None


def project(g, edge):
    """Project controls only when the entire source spline lies in the sketch plane."""
    try:
        plane = g["plane"]["plane"]
        o, x, y = (plane[k] for k in ("origin", "x_dir", "y_dir"))
        dot = lambda a, b: sum(u * v for u, v in zip(a, b))
        if abs(dot(x, x) - 1) > 1e-8 or abs(dot(y, y) - 1) > 1e-8 or abs(dot(x, y)) > 1e-8:
            return None
        result = []
        for p in edge[1]:
            d = [p[k] - o[k] for k in range(3)]
            u, v = dot(d, x), dot(d, y)
            back = [o[k] + u * x[k] + v * y[k] for k in range(3)]
            if math.dist(back, p) > MATCH_TOL_MM:
                return None
            result.append([u, v])
        return result
    except (KeyError, IndexError, TypeError):
        return None


def link(out, feats):
    """Link both ends to midpoints of distinct edges of the one preceding imported solid."""
    for i, g in enumerate(out):
        if g.get("type") != "sketch" or "links" in g["sketch"] or g.get("plane", {}).get("type") != "custom":
            continue
        sk = next((f.sketch for f in feats if f.kind == "sketch" and f.name == g["name"]), None)
        pairs = candidates(sk) if sk else []
        if not pairs:
            continue
        source = next((v for v in reversed(out[:i]) if v.get("type") not in ("sketch", "construction_plane")), None)
        if not source or source.get("type") != "import" or not any(
                f.kind == "import" and f.name == source["name"] and f.import_body for f in feats):
            continue
        edges = spline_edges(source.get("step", ""))
        if edges is None:
            continue
        middles = [middle(edge) for edge in edges]
        points = {p["id"]: (i, p) for i, p in enumerate(g["sketch"]["points"]) if not p.get("fixed") and "link" not in p}
        links, linked = [], set()
        for a, b in pairs:
            pair = []
            for pid in (a, b):
                ident = f"p{pid}"
                at = world(g, points[ident][1]) if ident in points else None
                found = [n for n, m in enumerate(middles) if m is not None and at is not None and math.dist(m, at) < MATCH_TOL_MM]
                if len(found) != 1:
                    break
                uvs = project(g, edges[found[0]])
                if uvs is None:
                    break
                pair.append((points[ident][0], at, found[0], uvs))
            if len(pair) != 2 or pair[0][2] == pair[1][2]:
                continue
            for pi, at, edge, uvs in pair:
                if pi not in linked:
                    linked.add(pi)
                    links.append((pi, at, edge, uvs))
        if not links:
            continue
        records = []
        sk = g["sketch"]
        counters = {k: sk["counters"].get(k, 0) for k in ("j", "s", "k")}
        for pi, at, edge, uvs in links:
            for k in counters:
                counters[k] += 1
            jid = f"j{counters['j']}"
            curve, ids = len(sk["curves"]), []
            for n, uv in enumerate(uvs):
                ids.append(len(sk["points"]))
                sk["points"].append({"id": f"p_ref_{counters['j']}_{n}", "pos": uv, "fixed": True, "link": jid})
            sk["curves"].append({"id": f"s{counters['s']}", "type": "spline", "pts": ids, "control": True,
                                 "degree": edges[edge][0], "nurbs": {"knots": edges[edge][2]},
                                 "construction": True, "link": jid})
            sk["constraints"].append({"id": f"k{counters['k']}", "type": "point_along", "p": pi, "c": curve, "at": .5})
            records.append({"id": jid, "kind": "project", "source": {"type": "edge", "body": source["name"], "at": at}})
        sk["counters"].update(counters)
        g["sketch"]["links"] = records
