"""Change every dimension of a delivered model and check that the model follows it.

    python plugin/tools/check_dimensions.py PARTS... [--delivery FILE] [--jsonl FILE] [--jobs N]

The dimensions come from a fresh read of the source file, never from the delivery's own summary.
Each must exist as a parameter with the source value, and a small change to it must rebuild
without errors and move the solid. Outcomes per dimension:

    responds         the solid changed and rebuilt cleanly
    hidden           the body changed at the feature the dimension belongs to, and a later one hides it
    shared           follows the same dimension of another copy of its sketch, which responds
    reference        written as a reference dimension: its sketch's other dimensions and relations
                     fix it, so it cannot be edited on its own
    missing          decoded from the source, but not a parameter of the delivery
    unlinked         a parameter that no sketch or feature uses
    wrong_value      the parameter does not hold the source value
    breaks           every change tried makes a feature or sketch fail
    no_effect        the change rebuilds but the solid stays as it was
    sketch_only      the distance to a sketch point outside the profile changes as requested
    reference_only   no effect, and the source's own records settle every profile curve without it
    unread           SolidWorks lists it for a sketch, but it was not decoded from the source
    outdated         decoded with another value than SolidWorks lists

The last two do not trust the reader: the part file lists each sketch's dimensions with the values
SolidWorks shows (its KeyWords stream), and every one must be read and agree as far as it is
rounded there. Depths, radii and holes in that list are not compared.

A part is verified when every dimension responds where it is used, is a reference, or is shared with a
dimension that responds, and the delivery holds no import the source lacks. Agreement here says nothing about the shape: use check_shape.py for that.
"""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import copy
import html
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import delivery_common as common
import source_freedom
from sw2sc.design import param_name
from sw2sc.swfile import SwFile

ACCEPTED = {"responds", "hidden", "reference_only", "reference", "shared", "sketch_only"}
UNITS_MM = (1, 25.4, 10, 1000, 304.8)
HOLE_SIZES = ("diameter", "depth", "cs_diameter", "cb_diameter", "cb_depth")


def angle_kept_as_distance(sketch, dim):
    """Whether a dimension stored under a distance's class is an angle: it names two lines of the
    source sketch that are not parallel, so have no distance, and lie at exactly its value."""
    handles = {tuple(h) for h in dim[3]} if len(dim) > 3 else set()
    if dim[1] == "sgAnglDim" or len(handles) != 2 or any(kind != "sgLineHandle" for kind, _h in handles) \
            or not 0 < dim[2] < math.pi:
        return False
    curve_of = {(kind, h): cid for kind, h, cid in sketch.get("curve_of", [])}
    at = {p[0]: p[1:3] for p in sketch.get("points", [])}
    ways = []
    for _kind, h in handles:
        cid = curve_of.get(("line", h)) or ""
        if not cid.startswith("l") or not 0 < int(cid[1:]) <= len(sketch["lines"]):
            return False
        a, b = (at.get(p) for p in sketch["lines"][int(cid[1:]) - 1])
        if a is None or b is None or math.dist(a, b) < 1e-9:
            return False
        ways.append(math.atan2(b[1] - a[1], b[0] - a[0]))
    turn = ways[1] - ways[0]
    return abs(math.sin(turn)) > 1e-9 and any(abs(math.remainder(s * turn - dim[2], math.pi)) < 1e-9 for s in (1, -1))


def source_dimensions(source):
    """[(parameter, value, unit, sketch name or None, dim)] in mm or degrees. A value of None
    means the source leaves the parameter's value open (an extrude that ends on geometry)."""
    out = []
    for f in source:
        kind, name = f.get("kind"), f.get("name")
        if kind == "sketch":
            for dim in (f.get("sketch") or {}).get("dims", []):
                if len(dim) < 3 or not dim[0] or not isinstance(dim[2], (int, float)):
                    continue
                angle = dim[1] == "sgAnglDim" or angle_kept_as_distance(f["sketch"], dim)
                value = math.degrees(dim[2]) if angle else dim[2] * 1000
                out.append((param_name(name, dim[0]), value, "deg" if angle else "mm", name, dim))
            sketch = f.get("sketch") or {}
            out += [(param_name(name, nm), n, "count", name, None) for nm, n in (sketch.get("counts") or {}).items()
                    if all(nm != dim[0] for dim in sketch.get("dims", []))]
        elif kind in ("boss", "cut") and f.get("depth_mm") and not f.get("through_all"):
            blind = not any(f.get(k) for k in ("both_ways", "end_plane", "end_point", "end_face", "depth_sides_mm"))
            out.append((param_name(name, "D1"), f["depth_mm"] if blind else None, "mm", None, None))
        elif kind in ("fillet", "chamfer") and f.get("radius_mm") is not None:
            out.append((param_name(name, "D1"), f["radius_mm"], "mm", None, None))
            if kind == "chamfer" and f.get("chamfer_mm2") is not None:
                out.append((param_name(name, f.get("chamfer_dim2") or "D3"), f["chamfer_mm2"], "mm", None, None))
        elif kind == "moveface" and f.get("move_mm") is not None:
            out.append((param_name(name, "D1"), f["move_mm"], "mm", None, None))
        elif kind == "hole":
            out += [(param_name(name, k), v, "mm", None, None) for k, v in (f.get("hole") or {}).items()
                    if k in HOLE_SIZES and isinstance(v, (int, float))]
    return out


def listed_dimensions(keywords):
    """{parameter: value as shown} for every sketch dimension in the file's own list, or None."""
    if not keywords:
        return None
    out = {}
    for name, body in re.findall(r'<Sketch id="[^"]*" Name="([^"]*)"[^>/]*>(.*?)</Sketch>', keywords, re.S):
        for dim, text in re.findall(r'<Dimension Name="(D[0-9]+)">([^<]*)</Dimension>', body):
            out[param_name(html.unescape(name), dim)] = html.unescape(text)
    return out


def shown_as(text, value, size):
    """Whether a value is the one shown, as far as that is rounded; size is that of its last digit's unit."""
    text = re.sub(r"<[^>]*>|[0-9]+ ?[xX] ", " ", text)
    numbers = re.findall(r"[0-9]*[.,]?[0-9]+", text)
    # a note typed after the value runs into it: in `0.631/2" pipe` the value is 0.63
    numbers += [n[:-1] for n in re.findall(r"([0-9]*[.,][0-9]{2,})/[0-9]", text)]
    for number in numbers:
        whole, _dot, part = number.replace(",", ".").partition(".")
        if abs(abs(value) / size - float(f"{whole or 0}.{part or 0}")) <= 0.5001 * 10 ** -len(part) + 1e-9:
            return True
    return False


def misread(expected, listed):
    """{parameter: (outcome, note)} for each listed dimension the reading lacks or has otherwise.
    The list does not name its unit: it is the one most lengths agree in."""
    read = {name: (value, unit) for name, value, unit, sketch, _dim in expected if sketch is not None}
    agree = {size: {n for n, text in listed.items() if n in read and shown_as(text, read[n][0], 1 if read[n][1] in ("deg", "count") else size)}
             for size in UNITS_MM}
    right = max(agree.values(), key=len)
    return {n: ("outdated", f"SolidWorks shows {text}, read as {read[n][0]:g} {read[n][1]}") if n in read else
            ("unread", f"SolidWorks shows {text}") for n, text in listed.items() if n not in right}


def users(design):
    """Names of the parameters something in the design refers to."""
    names = {p.get("name") for p in design.get("params", [])}
    used = set()

    def walk(value):
        if isinstance(value, dict):
            for v in value.values():
                walk(v)
        elif isinstance(value, list):
            for v in value:
                walk(v)
        elif isinstance(value, str):
            if value in names:
                used.add(value)
            elif value.lstrip("-") in names:
                used.add(value.lstrip("-"))
            elif re.fullmatch(r"[\w.\s+*/()-]+", value):
                # worked out from it in the field itself ("Fillet1_D1 - 0.0001")
                used.update(n for n in names if _mentions(value, n))
    walk([f for f in design.get("features", []) if not f.get("suppressed") and f.get("type") != "import"])
    # a parameter also counts when a used one is worked out from it (a radius from a diameter)
    while True:
        more = {n for p in design.get("params", []) if p.get("name") in used
                for n in names - used if _mentions(p.get("expr"), n)}
        if not more:
            return used
        used |= more


def _mentions(expr, name):
    import re
    return isinstance(expr, str) and re.search(rf"(?<!\w){re.escape(name)}(?!\w)", expr) is not None


def fingerprint(report):
    return [(b.get("volume_mm3") or 0.0, b.get("area_mm2") or 0.0,
             tuple(b.get("center_of_mass") or ()),
             tuple((b.get("bbox") or {}).get("min", ())) + tuple((b.get("bbox") or {}).get("max", ())))
            for b in report.get("bodies", [])]


def moved(before, after):
    """Whether two fingerprints differ by more than arithmetic noise."""
    if len(before) != len(after):
        return True
    for (v0, a0, c0, b0), (v1, a1, c1, b1) in zip(before, after):
        if abs(v1 - v0) > 1e-9 * max(abs(v0), 1.0) or abs(a1 - a0) > 1e-9 * max(abs(a0), 1.0):
            return True
        if len(c0) != len(c1) or len(b0) != len(b1):
            return True
        if any(abs(x - y) > 1e-6 for x, y in zip(c0 + b0, c1 + b1)):
            return True
    return False


def corners(step):
    """What of a solid's outline a symmetrical change moves though its volume, area and middle stay:
    its corners, and the middle and radius of its round edges, from the text of a STEP file. A
    corner where a round edge only meets itself is left out: where a circle starts is no shape."""
    rows = dict(re.findall(r"#(\d+)\s*=\s*([A-Z_0-9]+\s*\(.*?\))\s*;", step, re.S))
    refs = lambda n: re.findall(r"#(\d+)", rows.get(n, ""))  # noqa: E731
    kind = lambda n: rows.get(n, "").split("(")[0].strip()  # noqa: E731

    def point(n):
        return tuple(float(x) for x in re.search(r"\(\s*([-+.\dEe]+(?:\s*,\s*[-+.\dEe]+)*)\s*\)", rows[n]).group(1).split(","))
    at, rings = {}, set()
    for n in rows:
        if kind(n) != "EDGE_CURVE":
            continue
        first, last, curve = refs(n)[:3]
        while kind(curve) in ("SURFACE_CURVE", "SEAM_CURVE"):
            curve = refs(curve)[0]
        key = curve
        if kind(curve) == "CIRCLE":
            key = (*point(refs(refs(curve)[0])[0]), float(re.search(r"([-+.\dEe]+)\s*\)$", rows[curve]).group(1)))
            rings.add(key)
        for v in (first, last):
            at.setdefault(v, []).append(key)
    return [(*point(refs(v)[0]), 0.0) for v, on in at.items() if len(set(on)) == len(on)] + sorted(rings)


def outline_moved(before, after):
    """Whether two lists of corners differ by more than arithmetic noise."""
    def apart(one, two):
        near = {}
        for q in two:
            near.setdefault(tuple(round(x, 3) for x in q[:3]), []).append(q)
        steps = [(i, j, k) for i in (-0.001, 0, 0.001) for j in (-0.001, 0, 0.001) for k in (-0.001, 0, 0.001)]
        return any(not any(all(abs(x - y) < 1e-5 for x, y in zip(p, q)) for d in steps
                           for q in near.get(tuple(round(round(x, 3) + s, 3) for x, s in zip(p, d)), ())) for p in one)
    return apart(before, after) or apart(after, before)


def outline(cli, path, changes=None):
    """`corners` of the design with parameters changed, or None where it can't be written."""
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder) / "outline.step"
        args = [cli, "run", "--in", str(path), "--out", str(out), "--quiet"]
        for name, expr in (changes or {}).items():
            args += ["--param", f"{name}={expr}"]
        done = subprocess.run(args, capture_output=True, timeout=180)
        return corners(out.read_text("utf-8", "replace")) if done.returncode == 0 and out.exists() else None


def own_body(design, name):
    """(the design up to the first feature that uses the parameter's sketch, or the feature that has
    the parameter itself; that feature's name), None where that is the last one anyway."""
    features = design.get("features", [])
    holder = next((n for n, f in enumerate(features) if f.get("type") != "import" and not f.get("suppressed")
                   and name in users({"params": design.get("params", []), "features": [f]})), None)
    if holder is None:
        return None
    if features[holder].get("type") == "sketch":
        fid = features[holder].get("id")

        def names(value):
            return any(v == fid and k == "sketch" or names(v) for k, v in value.items()) if isinstance(value, dict) \
                else any(names(v) for v in value) if isinstance(value, list) else False
        holder = next((n for n in range(holder + 1, len(features)) if names(features[n]) and not features[n].get("suppressed")), None)
    if holder is None or holder == len(features) - 1:
        return None
    cut = copy.deepcopy(design)
    cut["features"] = cut["features"][:holder + 1]
    return cut, features[holder].get("name")


def unused_probe(design, name):
    """The design with an extrude of the circles of the sketch holding the parameter, where no
    feature uses that sketch: nothing else would show that the dimension drives it. None otherwise."""
    features = design.get("features", [])
    holder = next((f for f in features if f.get("type") == "sketch"
                   and any(c.get("param") == name for c in f["sketch"].get("constraints", []))), None)
    if holder is None:
        return None
    fid = holder.get("id")

    def names(value):
        return any(v == fid and k == "sketch" or names(v) for k, v in value.items()) if isinstance(value, dict) \
            else any(names(v) for v in value) if isinstance(value, list) else False
    curves = [c for c in holder["sketch"].get("curves", []) if not c.get("construction")]
    if any(f is not holder and names(f) for f in features) or not curves \
            or any(c.get("type") != "circle" for c in curves):
        return None
    probe = copy.deepcopy(design)
    probe["features"].append({"id": 1 + max(f.get("id", 0) for f in features), "name": "unused sketch probe",
                              "type": "extrude", "suppressed": False, "operation": "new_body", "sketch": fid,
                              "profiles": {"type": "curves", "loops": [[c["id"]] for c in curves]},
                              "extent": {"convention": "total_distance", "direction": "positive", "distance": "1"},
                              "body_names": ["unused sketch probe"]})
    return probe


def look_closer(cli, folder, path, design, name, value, unit):
    """(outcome, note) for a change the finished solid's measures don't show: a symmetrical one, or
    one a later feature hides. The body has to move, and every feature up to there to hold."""
    step = 1 if unit == "count" else 1.0 if unit == "deg" else max(abs(value) * 0.01, 0.05)
    change = {name: f"{value + step!r}" + (" deg" if unit == "deg" else "")}
    before, after = outline(cli, path), outline(cli, path, change)
    if before and after and outline_moved(before, after):
        return "responds", "its corners moved, its volume and middle did not"
    probe = unused_probe(design, name)
    if probe is not None:
        probed = common.write_design(folder / f"probe_{name}.solidcraft", probe)
        try:
            base, changed = common.evaluate(cli, probed), common.evaluate(cli, probed, change)
        except common.CheckError:
            return None
        if not common.problems(base) and not common.problems(changed) and moved(fingerprint(base), fingerprint(changed)):
            return "responds", "it moves its sketch, which no feature uses"
    found = own_body(design, name)
    if found is None:
        return None
    cut = common.write_design(folder / f"until_{name}.solidcraft", found[0])
    try:
        base, changed = common.evaluate(cli, cut), common.evaluate(cli, cut, change)
    except common.CheckError:
        return None
    if common.problems(base) or common.problems(changed) or not base.get("bodies"):
        return None
    before, after = outline(cli, cut), outline(cli, cut, change)
    if moved(fingerprint(base), fingerprint(changed)) or before and after and outline_moved(before, after):
        return "hidden", f"it moves the body {found[1]} makes; a later feature hides it"
    # a depth that runs well past the material shows only once it is far smaller, where a later
    # feature may no longer find the edge it names: ask the feature that has the depth
    if unit == "mm" and sketch_of(design, name) is None:
        for new in (value * 0.5, value * 0.1):
            try:
                changed = common.evaluate(cli, cut, {name: f"{new!r}"})
            except common.CheckError:
                continue
            if not common.problems(changed) and moved(fingerprint(base), fingerprint(changed)):
                return "hidden", f"past the material here; at {new:g} it moves the body {found[1]} makes"
    return None


def sketch_of(design, name):
    """The sketch feature with a constraint that drives the parameter, or None."""
    return next((f for f in design.get("features", []) if f.get("type") == "sketch"
                 and any(c.get("param") == name for c in f["sketch"].get("constraints", []))), None)


def try_change(cli, path, name, value, unit, before, depth=False):
    """(outcome, note) of moving one parameter a little up, then down. A value may reach past the
    material without showing, so it is also tried much smaller before it counts as no effect."""
    step = 1 if unit == "count" else 1.0 if unit == "deg" else max(abs(value) * 0.01, 0.05)
    suffix = " deg" if unit == "deg" else ""
    errors, still = [], False
    # past a little: what already reaches beyond the material shows only once it is well inside it
    further = [value * 0.8, value * 0.65, value * 0.5] if unit != "count" else []
    fine = []
    if unit != "count":
        small = 1e-3 if unit == "deg" else 1e-4
        medium = min(step, max(abs(value) * 1e-4, small * 10))
        fine = [value + sign * delta for delta in (small, medium) for sign in (1, -1)]
    for new in fine + [value + step, value - step] + further + ([value * 0.1] if depth else []):
        if value and new * value <= 0:
            continue
        try:
            report = common.evaluate(cli, path, {name: f"{new!r}{suffix}"})
        except common.CheckError as exc:  # the CLI refuses a value its sketch cannot solve for
            errors.append(f"{new:g}{suffix}: {str(exc)[:160]}")
            continue
        wrong = common.problems(report)
        if wrong:
            errors.append(f"{new:g}{suffix}: {wrong[0][:160]}")
        elif moved(before, fingerprint(report)):
            return "responds", ("the other way fails at " + errors[0] if errors else "")
        else:
            still = True
    if still:
        return "no_effect", f"{value:g}{suffix} was changed, the solid was not"
    return "breaks", "; ".join(errors)


def isolated_distance_responds(cli, path, source, design, name, sketch, dim, value):
    """Check a dimension on a loose point in the only profile of a blind extrusion.

    A loose point in a hole placement or in a sketch used to place another
    feature is not eligible. The distance in the delivered sketch itself must
    follow an edit, measured between the same two source point identities.
    """
    solid = [f for f in source if f["kind"] not in ("plane", "sketch", "absorbed")]
    if sum(f["kind"] == "sketch" for f in source) != 1 or len(solid) != 1 or not sketch or not dim:
        return False
    boss = solid[0]
    if (boss["kind"] != "boss" or boss.get("profile") != sketch or boss.get("end_type") != 0
            or boss.get("end_point") or boss.get("from_face") or boss.get("through_all")):
        return False
    record = next((f["sketch"] for f in source if f["kind"] == "sketch" and f["name"] == sketch), None)
    pair = source_freedom.non_profile_point_distance(record, dim[0]) if record else None
    feature = sketch_of(design, name)
    if not pair or not feature or feature.get("name") != sketch:
        return False
    moving, anchor = (f"p{i}" for i in pair)
    target = feature["sketch"]
    points = target["points"]
    indexes = {i for i, p in enumerate(points) if p["id"] in (moving, anchor)}
    constraints = [c for c in target["constraints"] if c.get("param") == name]
    if len(indexes) != 2 or len(constraints) != 1:
        return False
    constraint = constraints[0]
    if constraint.get("type") != "distance" or {constraint.get("p"), constraint.get("q")} != indexes:
        return False
    if any(p.get("kind", {}).get("center") == moving for p in target.get("patterns", [])):
        return False

    recipe = json.dumps([{"command": "sketch.inspect", "params": {"sketch": feature["id"]}}])
    new = value + max(abs(value) * 0.01, 0.05)

    def positions(overrides):
        try:
            reply = subprocess.run([cli, "run", "-", "--in", path, "--quiet", "--results", *overrides],
                                   input=recipe, capture_output=True, text=True, encoding="utf-8", timeout=90)
            if reply.returncode:
                return None
            result = json.loads(reply.stdout)
            view, = result["results"] if isinstance(result, dict) else result
            if view.get("failing"):
                return None
            at = {p["id"]: p["at"] for p in view["points"]}
            return at[moving], at[anchor]
        except (OSError, subprocess.TimeoutExpired, KeyError, TypeError, ValueError):
            return None

    before, after = positions([]), positions(["--param", f"{name}={new!r}"])
    return bool(before and after and math.dist(before[1], after[1]) <= 1e-6
                and math.isclose(math.dist(*before), value, abs_tol=1e-6)
                and math.isclose(math.dist(*after), new, abs_tol=1e-6))


def auxiliary_distance_responds(cli, path, design, name, sketch, dim, value):
    """Check a source distance that can change on auxiliary points alone."""
    pair = source_freedom.auxiliary_distance(sketch, dim[0]) if sketch and dim else None
    feature = sketch_of(design, name)
    if not pair or not feature or feature.get("name") != sketch["name"]:
        return False
    target = feature["sketch"]
    points = target["points"]
    ids = [f"p{p}" for p in pair]
    indexes = [next((i for i, p in enumerate(points) if p["id"] == n), None) for n in ids]
    if None in indexes:
        return False
    constraints = [c for c in target["constraints"] if c.get("param") == name]
    if len(constraints) != 1 or constraints[0].get("type") != "distance" \
            or {constraints[0].get("p"), constraints[0].get("q")} != set(indexes):
        return False
    touching = [c for c in target["curves"] if any(c.get(k) in indexes for k in ("a", "b", "c"))]
    if any(not c.get("construction") for c in touching):
        return False
    lines = {c["id"] for c in touching}

    def uses(value, bound=False):
        if isinstance(value, dict):
            bound = bound or any(value.get(k) == feature["id"] for k in ("sketch", "profile", "path"))
            return any(uses(v, bound) for v in value.values())
        if isinstance(value, list):
            return any(uses(v, bound) for v in value)
        return bound and isinstance(value, str) and value in lines

    if any(uses(f) for f in design["features"] if f is not feature and not f.get("suppressed")):
        return False

    def references_sketch(value):
        if isinstance(value, dict):
            return (any(value.get(k) == feature["id"] for k in ("sketch", "profile", "path", "path_sketch"))
                    or any(references_sketch(v) for v in value.values()))
        return isinstance(value, list) and any(references_sketch(v) for v in value)

    # A standalone construction sketch has no solid to move. Its solver may
    # move additional construction points to maintain horizontal or vertical
    # relations while changing the measured distance.
    standalone = (not any(source_freedom.profile(sketch))
                  and all(c.get("construction") for c in target["curves"])
                  and not any(references_sketch(f) for f in design["features"]
                              if f is not feature and not f.get("suppressed")))
    recipe = json.dumps([{"command": "sketch.inspect", "params": {"sketch": feature["id"]}}])

    def positions(overrides):
        try:
            reply = subprocess.run([cli, "run", "-", "--in", path, "--quiet", "--results", *overrides],
                                   input=recipe, capture_output=True, text=True, encoding="utf-8", timeout=90)
            if reply.returncode:
                return None
            result = json.loads(reply.stdout)
            view, = result["results"] if isinstance(result, dict) else result
            return None if view.get("failing") else {p["id"]: p["at"] for p in view["points"]}
        except (OSError, subprocess.TimeoutExpired, KeyError, TypeError, ValueError):
            return None

    before = positions([])
    if not before or any(p not in before for p in ids) or not math.isclose(math.dist(*(before[p] for p in ids)), value, abs_tol=1e-6):
        return False
    step = max(abs(value) * 0.01, 0.05)
    for new in (value + step, value - step):
        after = positions(["--param", f"{name}={new!r}"])
        if (after and before.keys() == after.keys()
                and math.isclose(math.dist(*(after[p] for p in ids)), new, abs_tol=1e-6)
                and (standalone or all(math.dist(before[p], after[p]) <= 1e-6 for p in before if p not in ids))):
            return True
    return False


def internal_circle_responds(cli, path, source, design, name, sketch, dim, value):
    """Verify a circle that separates two regions selected by the same feature."""
    if not sketch or not dim:
        return False
    users_of_sketch = [f for f in source if f.get("profile") == sketch["name"]]
    if len(users_of_sketch) != 1 or users_of_sketch[0].get("kind") not in ("boss", "cut"):
        return False
    if any(f.get("path") == sketch["name"] or sketch["name"] in (f.get("sections") or []) for f in source):
        return False
    pair = source_freedom.internal_circle(sketch, dim[0], users_of_sketch[0])
    feature = sketch_of(design, name)
    if not pair or not feature or feature.get("name") != sketch["name"]:
        return False
    inner, outer = pair
    users_of_delivery = [f for f in design["features"] if f is not feature and not f.get("suppressed")
                         and f.get("sketch") == feature["id"]]
    if len(users_of_delivery) != 1 or users_of_delivery[0].get("type") != "extrude":
        return False
    if any(f.get("path_sketch") == feature["id"] for f in design["features"]):
        return False
    profiles = users_of_delivery[0].get("profiles") or {}
    loops = profiles.get("loops", [])
    if profiles.get("type") != "curves" or profiles.get("sides") or profiles.get("holes") \
            or [inner] not in loops or [outer] not in loops:
        return False
    target = feature["sketch"]
    constraints = [c for c in target["constraints"] if c.get("param") == name]
    if len(constraints) != 1 or constraints[0].get("type") not in ("radius", "diameter"):
        return False
    con = constraints[0]
    if target["curves"][con["c"]].get("id") != inner:
        return False
    enclosing = next((c for c in target["curves"] if c.get("id") == outer), None)
    circle = target["curves"][con["c"]]
    if not enclosing or enclosing.get("type") != "circle" or circle.get("type") != "circle" \
            or enclosing.get("c") != circle.get("c") or enclosing.get("r", 0) <= circle.get("r", 0):
        return False
    recipe = json.dumps([{"command": "sketch.inspect", "params": {"sketch": feature["id"]}}])

    def inspect(overrides):
        try:
            reply = subprocess.run([cli, "run", "-", "--in", path, "--quiet", "--results", *overrides],
                                   input=recipe, capture_output=True, text=True, encoding="utf-8", timeout=90)
            if reply.returncode:
                return None
            result = json.loads(reply.stdout)
            view, = result["results"] if isinstance(result, dict) else result
            if view.get("failing"):
                return None
            return ({p["id"]: p["at"] for p in view["points"]},
                    {c["id"]: c.get("radius") for c in view["curves"]})
        except (OSError, subprocess.TimeoutExpired, KeyError, TypeError, ValueError):
            return None

    before = inspect([])
    if not before or before[1].get(inner) is None:
        return False
    factor = 2 if con["type"] == "diameter" else 1
    if not math.isclose(before[1][inner] * factor, value, abs_tol=1e-6):
        return False
    step = max(abs(value) * 0.01, 0.05)
    for new in (value + step, value - step):
        if new <= 0 or new / factor >= before[1][outer]:
            continue
        after = inspect(["--param", f"{name}={new!r}"])
        if not after or before[0].keys() != after[0].keys() or before[1].keys() != after[1].keys():
            continue
        if (math.isclose(after[1][inner] * factor, new, abs_tol=1e-6)
                and all(math.dist(before[0][p], after[0][p]) <= 1e-6 for p in before[0])
                and all(before[1][c] == after[1][c] for c in before[1] if c != inner)):
            return True
    return False


def extra_imports(source, design):
    """Imported solids the source does not have. The delivery's own summary is not consulted."""
    if any(f.get("kind") == "import" for f in source):
        return []
    return [f"{f.get('name')}: imported solid, but the source has no import" for f in design.get("features", [])
            if f.get("type") == "import" and not f.get("suppressed")]


def check(cli, folder, source, design, jobs=3, listed=None):
    """listed: the file's own list of its sketch dimensions; None where there is none to compare."""
    # a whole number SolidWorks does not list is what is left of a pattern since deleted
    expected = [e for e in source_dimensions(source) if e[2] != "count" or listed is None or e[0] in listed]
    path = common.write_design(folder / "dimensions.solidcraft", design)
    base = common.evaluate(cli, path)
    details = common.problems(base) + extra_imports(source, design)
    if not base.get("bodies"):
        details.append("the delivery has no body")
    # SolidCraft 0.71 reports each value in its parameter's unit too, as `display_value`; before it,
    # `value` alone, an angle's in radians
    values = {p["name"]: p["display_value"] if p.get("display_value") is not None
              else math.degrees(p["value"]) if p.get("unit") == "deg" and p.get("value") is not None
              else p.get("value") for p in base.get("params", [])}
    units = {p["name"]: p.get("unit") for p in base.get("params", [])}
    if values and any(v is None for v in values.values()):
        details.append("a parameter has no value")
    linked, before = users(design), fingerprint(base)
    sketches = {f.get("name"): f.get("sketch") for f in source if f.get("kind") == "sketch"}
    held = {c.get("param") for f in design.get("features", []) if f.get("type") == "sketch"
            for c in f["sketch"].get("constraints", []) if c.get("driven")}
    repeated = {n for n, k in Counter(e[0] for e in expected).items() if k > 1}

    def judge(item):
        name, value, unit, sketch, dim = item
        if name in repeated:
            return name, "missing", "two source dimensions share this name"
        if name not in values:
            return name, "missing", ""
        if name in held:
            return name, "reference", ""
        if name not in linked:
            return name, "unlinked", ""
        now = values[name]
        if now is None:
            return name, "breaks", "no value"
        if units[name] is not None and unit != "count" and (units[name] == "deg") != (unit == "deg"):
            return name, "wrong_value", f"the source has {unit}, the delivery {units[name]}"
        if value is not None and abs(abs(now) - abs(value)) > 1e-6 * max(abs(value), 1.0):
            return name, "wrong_value", f"source {value:g}, delivered {now:g} {unit}"
        outcome, note = try_change(cli, path, name, now, unit, before, depth=sketch is None)
        if outcome == "no_effect":
            outcome, note = look_closer(cli, folder, path, design, name, now, unit) or (outcome, note)
        if outcome == "no_effect" and isolated_distance_responds(cli, path, source, design, name, sketch, dim, now):
            outcome, note = "sketch_only", "the distance to a sketch point outside the profile follows the edit"
        if outcome == "no_effect" and dim and auxiliary_distance_responds(cli, path, design, name, sketches.get(sketch), dim, now):
            outcome, note = "sketch_only", "the auxiliary distance follows the edit with the profile unchanged"
        if outcome == "no_effect" and dim and internal_circle_responds(cli, path, source, design, name, sketches.get(sketch), dim, now):
            outcome, note = "sketch_only", "the circle moves between two regions selected by the same feature"
        if outcome == "no_effect" and dim and source_freedom.shapes_nothing(sketches.get(sketch) or {}, dim[0]):
            outcome = "reference_only"
        return name, outcome, note

    with ThreadPoolExecutor(max(1, jobs)) as pool:
        results = list(pool.map(judge, expected))
    # a sketch two features use has a parameter in each copy that follows the first: one dimension,
    # which the first answers for where the copy's own profile does not reach it
    follows = {p.get("name"): p.get("expr") for p in design.get("params", [])}
    answers = {n for n, outcome, _t in results if outcome == "responds"}
    results = [(n, "shared", f"follows {follows[n]}") if outcome == "no_effect" and follows.get(n) in answers
               else (n, outcome, note) for n, outcome, note in results]
    wrong = misread(expected, listed or {})
    results = [(n, *wrong.pop(n)) if n in wrong else (n, outcome, note) for n, outcome, note in results]
    results += [(n, *found) for n, found in wrong.items()]
    counts = Counter(outcome for _n, outcome, _t in results)
    bad = [f"{name}: {outcome}" + (f" ({note})" if note else "")
           for name, outcome, note in results if outcome not in ACCEPTED]
    return {"status": "failed" if details or bad else "verified", "details": details + bad,
            "expected": len(results), "listed": None if listed is None else len(listed), "counts": dict(counts),
            "dimensions": {name: outcome for name, outcome, _t in results}}


def check_part(part, cli, folder, args):
    source = common.source_features(part)
    design = common.read_design(args.delivery) if args.delivery else common.convert(part, folder)
    listed = listed_dimensions(SwFile(str(part)).xml("swXmlContents/KeyWords"))
    result = check(cli, folder, source, design, args.jobs, listed)
    if listed is None:
        result["status"] = "failed"
        result["details"].append("the file has no list of its dimensions to compare the reading with")
    return result


def main():
    parser = common.arguments(__doc__)
    return common.run(parser, parser.parse_args(), check_part)


if __name__ == "__main__":
    sys.exit(main())
