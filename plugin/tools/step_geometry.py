"""Conservative comparison of the surfaces and trims in two simple STEP solids.

Used only to corroborate a STEP round trip when the display mesher cannot mesh
some faces. Unsupported STEP entities or representations cause the check to fail.
"""
from collections import Counter
import math
import re


def fields(text):
    """Split a STEP argument list, respecting nested lists and quoted strings."""
    result, start, depth, quoted, i = [], 0, 0, False, 0
    while i < len(text):
        c = text[i]
        if c == "'":
            if quoted and i + 1 < len(text) and text[i + 1] == "'":
                i += 2
                continue
            quoted = not quoted
        elif not quoted:
            if c == "(":
                depth += 1
            elif c == ")":
                depth -= 1
            elif c == "," and depth == 0:
                result.append(text[start:i])
                start = i + 1
        i += 1
    if quoted or depth != 0:
        raise ValueError("unbalanced STEP arguments")
    return result + [text[start:]]


def arguments(entity):
    k = entity.index("(")
    if not entity.endswith(")"):
        raise ValueError("incomplete STEP entity")
    return entity[:k], fields(entity[k + 1:-1])


def reference(value):
    if not re.fullmatch(r"#\d+", value):
        raise ValueError("expected STEP reference")
    return value[1:]


def references(value):
    return re.findall(r"#(\d+)", value)


def entities(text):
    if len(text) > 16 * 1024 * 1024 or "SI_UNIT(.MILLI.,.METRE.)" not in text:
        raise ValueError("expected a bounded millimetre STEP file")
    rows = re.findall(r"(?m)^#(\d+)\s*=\s*(.*?);\s*$", text)
    if len(rows) != len(re.findall(r"(?m)^#\d+\s*=", text)) or len(dict(rows)) != len(rows):
        raise ValueError("unsupported STEP record layout")
    result = dict(rows)
    if sum(v.startswith("MANIFOLD_SOLID_BREP(") for v in result.values()) != 1:
        raise ValueError("expected one manifold solid")
    if any(v.startswith("BREP_WITH_VOIDS(") for v in result.values()):
        raise ValueError("unsupported solid with voids")
    if any("CONVERSION_BASED_UNIT(" in v for v in result.values()):
        raise ValueError("unsupported converted units")
    solid = next(v for v in result.values() if v.startswith("MANIFOLD_SOLID_BREP("))
    _, a = arguments(solid)
    kind, shell = arguments(result[reference(a[1])])
    face_ids = references(shell[1])
    actual = {k for k, v in result.items() if v.startswith("ADVANCED_FACE(")}
    if kind != "CLOSED_SHELL" or len(set(face_ids)) != len(face_ids) or set(face_ids) != actual:
        raise ValueError("unsupported STEP shell")
    return result


def near(a, b):
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return math.isclose(a, b, rel_tol=1e-11, abs_tol=1e-9)
    if isinstance(a, tuple) and isinstance(b, tuple):
        return len(a) == len(b) and all(near(x, y) for x, y in zip(a, b))
    return a == b


def coordinates(es, value, expected):
    kind, a = arguments(es[reference(value)])
    if kind != expected or len(a) != 2 or not a[1].startswith("("):
        raise ValueError("unsupported STEP coordinate")
    xyz = tuple(map(float, a[1][1:-1].split(",")))
    if len(xyz) != 3 or not all(map(math.isfinite, xyz)):
        raise ValueError("invalid STEP coordinate")
    return xyz


def axis(es, value):
    kind, a = arguments(es[reference(value)])
    if kind != "AXIS2_PLACEMENT_3D":
        raise ValueError("unsupported STEP placement")
    p = coordinates(es, a[1], "CARTESIAN_POINT")
    d = coordinates(es, a[2], "DIRECTION")
    size = math.sqrt(sum(x * x for x in d))
    if not size:
        raise ValueError("invalid STEP direction")
    return p, tuple(x / size for x in d)


def spline(es, key, seen=()):
    if key in seen:
        raise ValueError("cyclic STEP geometry")
    kind, a = arguments(es[key])
    if kind not in ("B_SPLINE_SURFACE_WITH_KNOTS", "B_SPLINE_CURVE_WITH_KNOTS", "CARTESIAN_POINT"):
        raise ValueError("unsupported STEP spline")
    if a and a[0].startswith("'"):
        a = a[1:]
    # An unknown self-intersection flag does not change the spline geometry.
    flag = 6 if kind == "B_SPLINE_SURFACE_WITH_KNOTS" else 4
    if kind != "CARTESIAN_POINT" and len(a) > flag and a[flag] in (".F.", ".U."):
        a[flag] = ".U."
    def expand(value):
        parts, start = [], 0
        for m in re.finditer(r"#\d+|[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[Ee][-+]?\d+)?", value):
            parts.append(value[start:m.start()])
            token = m[0]
            parts.append(spline(es, token[1:], seen + (key,)) if token.startswith("#") else float(token))
            start = m.end()
        return tuple(parts + [value[start:]])
    return kind, tuple(expand(x) for x in a)


def surface(es, value):
    kind, a = arguments(es[reference(value)])
    if kind == "B_SPLINE_SURFACE_WITH_KNOTS":
        return spline(es, reference(value))
    if kind not in ("PLANE", "CYLINDRICAL_SURFACE", "CONICAL_SURFACE", "TOROIDAL_SURFACE", "SPHERICAL_SURFACE"):
        raise ValueError("unsupported STEP surface")
    p, d = axis(es, a[1])
    dot = lambda x, y: sum(i * j for i, j in zip(x, y))
    sign = next((1 if x > 0 else -1 for x in d if abs(x) > 1e-10), 1)
    unsigned = tuple(sign * x for x in d)
    if kind == "PLANE":
        return kind, (unsigned, dot(p, unsigned))
    if kind == "SPHERICAL_SURFACE":
        return kind, (p, float(a[2]))
    if kind == "CYLINDRICAL_SURFACE":
        return kind, (unsigned, tuple(x - dot(p, unsigned) * y for x, y in zip(p, unsigned)), float(a[2]))
    if kind == "CONICAL_SURFACE":
        radius, angle = map(float, a[2:])
        if not 0 < angle < math.pi / 2:
            raise ValueError("unsupported cone angle")
        return kind, (tuple(x - radius / math.tan(angle) * y for x, y in zip(p, d)), d, angle)
    return kind, (p, unsigned, *map(float, a[2:]))


def vertex(es, value):
    kind, a = arguments(es[reference(value)])
    if kind != "VERTEX_POINT":
        raise ValueError("unsupported STEP vertex")
    return coordinates(es, a[1], "CARTESIAN_POINT")


def edge_shape(es, value):
    kind, a = arguments(es[value])
    if kind != "EDGE_CURVE" or a[4] not in (".T.", ".F."):
        raise ValueError("unsupported STEP edge")
    pts = (vertex(es, a[1]), vertex(es, a[2]))
    ends = tuple(sorted(pts))
    sense = (1 if a[4] == ".T." else -1) * (1 if pts == ends else -1)
    curve = reference(a[3])
    kind, c = arguments(es[curve])
    if kind == "SURFACE_CURVE":
        curve = reference(c[1])
        kind, c = arguments(es[curve])
    if kind == "LINE":
        p = coordinates(es, c[1], "CARTESIAN_POINT")
        vk, vector = arguments(es[reference(c[2])])
        if vk != "VECTOR":
            raise ValueError("unsupported line vector")
        d = coordinates(es, vector[1], "DIRECTION")
        size = sum(x * x for x in d)
        if not size:
            raise ValueError("invalid line direction")
        for point in ends:
            delta = tuple(x - y for x, y in zip(point, p))
            t = sum(x * y for x, y in zip(delta, d)) / size
            if math.dist(delta, tuple(t * x for x in d)) > 1e-7:
                raise ValueError("line does not meet its vertices")
        shape = (kind,)
    elif kind == "B_SPLINE_CURVE_WITH_KNOTS":
        if near(ends[0], ends[1]):
            raise ValueError("closed spline trim is ambiguous")
        shape = (kind, spline(es, curve), sense)
    elif kind == "CIRCLE":
        p, d = axis(es, c[1])
        sign = next((1 if x > 0 else -1 for x in d if abs(x) > 1e-10), 1)
        shape = (kind, p, tuple(sign * x for x in d), float(c[2]), sign * sense if not near(*ends) else 0)
    else:
        raise ValueError("unsupported STEP curve")
    return ends, shape


def face_shapes(text):
    es = entities(text)
    faces = []
    for entity in es.values():
        if not entity.startswith("ADVANCED_FACE("):
            continue
        _, a = arguments(entity)
        face_surface = surface(es, a[2])
        if a[3] not in (".T.", ".F."):
            raise ValueError("unsupported face orientation")
        edges, ids = [], []
        for bound in references(a[1]):
            kind, b = arguments(es[bound])
            if kind not in ("FACE_BOUND", "FACE_OUTER_BOUND"):
                raise ValueError("unsupported face bound")
            kind, loop = arguments(es[reference(b[1])])
            if kind == "VERTEX_LOOP":
                pt = vertex(es, loop[1])
                if face_surface[0] == "CONICAL_SURFACE" and near(pt, face_surface[1][0]):
                    continue  # A cone's apex can also be written as a seam.
                edges.append(("vertex", pt))
                ids.append(None)
                continue
            if kind != "EDGE_LOOP":
                raise ValueError("unsupported face loop")
            for oriented in references(loop[1]):
                kind, e = arguments(es[oriented])
                if kind != "ORIENTED_EDGE" or e[4] not in (".T.", ".F."):
                    raise ValueError("unsupported oriented edge")
                key = reference(e[3])
                edges.append(edge_shape(es, key))
                ids.append((key, e[4]))
        counts = Counter(k for item in ids if item is not None for k in [item[0]])
        for key, count in counts.items():
            if count > 1 and sorted(s for item in ids if item is not None for k, s in [item] if k == key) != [".F.", ".T."]:
                raise ValueError("ambiguous repeated edge")
        # A seam is traversed in both directions on the same face.
        boundary = []
        for edge, item in zip(edges, ids):
            if item is None or counts[item[0]] == 1:
                boundary.append(edge)
        if not boundary:
            raise ValueError("empty face boundary")
        # Removing a periodic face's seam can split one STEP loop into two
        # geometric boundaries. Group the remaining edges by their endpoints.
        def endpoints(edge):
            return (edge[1],) if edge[0] == "vertex" else edge[0]
        components = []
        for edge in boundary:
            touching = [i for i, group in enumerate(components)
                        if any(near(p, q) for p in endpoints(edge) for other in group for q in endpoints(other))]
            merged = [edge]
            for i in reversed(touching):
                merged.extend(components.pop(i))
            components.append(merged)
        faces.append((face_surface, a[3], tuple(tuple(group) for group in components)))
    if not faces:
        raise ValueError("no STEP faces")
    return faces


def same_shapes(a, b):
    remaining = list(b)
    for item in a:
        matches = [i for i, other in enumerate(remaining) if near(item, other)]
        if len(matches) != 1:
            return False
        remaining.pop(matches[0])
    return not remaining


def same_loops(a, b):
    remaining = list(b)
    for loop in a:
        matches = [i for i, other in enumerate(remaining) if same_shapes(loop, other)]
        if len(matches) != 1:
            return False
        remaining.pop(matches[0])
    return not remaining


def same_boundaries(original, exported):
    """True only for uniquely matching surfaces and their 3D boundary curves."""
    try:
        a, b = face_shapes(original), face_shapes(exported)
        if len(a) != len(b):
            return False
        remaining = list(b)
        for surf, sense, edges in a:
            matches = [i for i, (s, t, e) in enumerate(remaining)
                       if sense == t and near(surf, s) and same_loops(edges, e)]
            if len(matches) != 1:
                return False
            remaining.pop(matches[0])
        return not remaining
    except (ValueError, TypeError, KeyError, IndexError, OverflowError, ZeroDivisionError, RecursionError):
        return False
