"""Mark sketch dimensions already determined by the other constraints.

The rank test follows the native writer's residuals. Unsupported constraints
leave the sketch unchanged.
"""
import math


def _mark(sketch):
    points, curves, cons = (sketch[k] for k in ("points", "curves", "constraints"))
    variables, at, radii = [], [], []
    for p in points:
        pos = p["pos"]
        at.append((None, pos) if p.get("fixed") else (len(variables), None))
        if not p.get("fixed"):
            variables.extend(pos)
    for c in curves:
        radii.append(len(variables) if c["type"] == "circle" else None)
        if c["type"] == "circle":
            variables.append(c["r"])

    def residual(v, k):
        def point(i):
            n, pos = at[i]
            return pos if n is None else v[n:n + 2]

        def line(i):
            c = curves[i]
            if c["type"] != "line":
                raise ValueError()
            a, b = point(c["a"]), point(c["b"])
            length = math.dist(a, b)
            return a, ((b[0] - a[0]) / length, (b[1] - a[1]) / length), length

        def circle(i):
            c = curves[i]
            if c["type"] == "circle":
                return point(c["c"]), v[radii[i]]
            if c["type"] == "arc":
                o = point(c["c"])
                return o, math.dist(o, point(c["a"]))
            raise ValueError()

        def off(p, l):
            a, u, _ = l
            return (p[1] - a[1]) * u[0] - (p[0] - a[0]) * u[1]

        def tangent_line(l, c):
            o, r = circle(c)
            line_curve, arc = curves[l], curves[c]
            touch = next((i for i in (line_curve["a"], line_curve["b"])
                          if arc["type"] == "arc" and i in (arc["a"], arc["b"])), None)
            return abs(off(o, line(l))) - r if touch is None else sum(
                (point(touch)[j] - o[j]) * line(l)[1][j] for j in range(2))

        t = k["type"]
        if t == "coincident":
            return [a - b for a, b in zip(point(k["p"]), point(k["q"]))]
        if t in ("horizontal", "vertical"):
            return [line(k["l"])[1][1 if t == "horizontal" else 0]]
        if t in ("horizontal_points", "vertical_points", "distance_x", "distance_y"):
            axis = int(t in ("horizontal_points", "distance_y"))
            return [point(k["p"])[axis] - point(k["q"])[axis]]
        if t in ("parallel", "collinear", "perpendicular", "angle"):
            a, u, _ = line(k["a"])
            b, w, _ = line(k["b"])
            cross, dot = u[0] * w[1] - u[1] * w[0], sum(x * y for x, y in zip(u, w))
            return {"parallel": [cross], "collinear": [cross, off(b, (a, u, 1))],
                    "perpendicular": [dot], "angle": [math.atan2(cross, dot)]}[t]
        if t == "equal":
            a, b = k["a"], k["b"]
            return [(line(a)[2] - line(b)[2]) if curves[a]["type"] == curves[b]["type"] == "line"
                    else circle(a)[1] - circle(b)[1]]
        if t == "concentric":
            return [a - b for a, b in zip(circle(k["a"])[0], circle(k["b"])[0])]
        if t == "midpoint":
            a, u, length = line(k["l"])
            return [point(k["p"])[j] - a[j] - u[j] * length / 2 for j in range(2)]
        if t == "point_on_curve":
            c = k["c"]
            if curves[c]["type"] == "line":
                return [off(point(k["p"]), line(c))]
            o, r = circle(c)
            return [math.dist(point(k["p"]), o) - r]
        if t == "tangent":
            a, b = k["a"], k["b"]
            if curves[a]["type"] == "line":
                return [tangent_line(a, b)]
            if curves[b]["type"] == "line":
                return [tangent_line(b, a)]
            (p, r), (q, s) = circle(a), circle(b)
            d = math.dist(p, q)
            return [min((d - r - s, d - abs(r - s)), key=abs)]
        if t == "distance":
            return [math.dist(point(k["p"]), point(k["q"]))]
        if t == "point_line_distance":
            return [off(point(k["p"]), line(k["l"]))]
        if t in ("diameter", "radius"):
            return [circle(k["c"])[1]]
        if t == "symmetric":
            a, b, l = point(k["p"]), point(k["q"]), line(k["l"])
            mid = tuple((x + y) / 2 for x, y in zip(a, b))
            return [off(mid, l), sum((b[j] - a[j]) * l[1][j] for j in range(2))]
        raise ValueError()

    def rows(k):
        try:
            base = residual(variables, k)
            result = [[0.0] * len(variables) for _ in base]
            v = list(variables)
            for i, original in enumerate(variables):
                v[i] = original + 1e-6
                up = residual(v, k)
                v[i] = original - 1e-6
                down = residual(v, k)
                v[i] = original
                for row, a, b in zip(result, up, down):
                    row[i] = (a - b) / 2e-6
            return result
        except (IndexError, KeyError, TypeError, ValueError, ZeroDivisionError):
            return []

    def add(basis, row):
        size = math.sqrt(sum(x*x for x in row))
        if size < 1e-9:
            return False
        row = list(row)
        for _ in range(2):
            for b in basis:
                along = sum(x*y for x, y in zip(row, b))
                row = [x - along*y for x, y in zip(row, b)]
        left = math.sqrt(sum(x*x for x in row))
        if left < 1e-5 * size:
            return False
        basis.append([x / left for x in row])
        return True

    geometry = []
    for i, c in enumerate(curves):
        if c["type"] == "arc":
            for row in rows({"type": "point_on_curve", "p": c["b"], "c": i}):
                add(geometry, row)
    for k in cons:
        if not k.get("param") and not k.get("driven"):
            for row in rows(k):
                add(geometry, row)
    basis, driving, result = list(geometry), [], []
    def number(item):
        try:
            return int(item[1]["param"].rsplit("_D", 1)[1])
        except (ValueError, IndexError):
            return math.inf
    for i, k in sorted(((i, k) for i, k in enumerate(cons) if k.get("param")), key=number):
        rr = rows(k)
        if not rr or not any(abs(x) > 1e-9 for x in rr[-1]):
            continue
        row = rr[-1]
        if add(basis, row):
            driving.append((i, k["param"]))
            continue
        driver = None
        for j, name in driving:
            other = cons[j]
            if abs(abs(k.get("value", 0)) - abs(other.get("value", 0))) >= 1e-9:
                continue
            group = {"diameter", "point_line_distance", "distance", "distance_x", "distance_y"}
            if k["type"] != other["type"] and not {k["type"], other["type"]} <= group:
                continue
            alone = list(geometry)
            other_rows = rows(other)
            if other_rows:
                add(alone, other_rows[-1])
                if not add(alone, row):
                    driver = name
                    break
        result.append((i, driver))
    return result


def mark(features, params):
    by_name = {p["name"]: p for p in params}
    for f in features:
        if f.get("type") != "sketch":
            continue
        sk = f["sketch"]
        for i, driver in _mark(sk):
            con = sk["constraints"][i]
            con["driven"] = True
            name = con.get("param")
            if driver and driver != name and name in by_name:
                by_name[name]["expr"] = driver
