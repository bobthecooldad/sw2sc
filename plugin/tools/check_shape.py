"""Compare a delivered model with the original's saved solid, by surface and by eye.

    python plugin/tools/check_shape.py PARTS... [--delivery FILE] [--images FOLDER] [--jsonl FILE]

Surfaces: both solids are laid over each other and each surface's distance to the other is
measured, both ways, with SolidCraft's inspect.compare. The limit is a length (0.01 mm), so unlike
a volume limit it does not grow with the part, and moving or turning a feature always shows.
Bodies are matched up first; a missing or extra body fails.

Pictures: both are drawn from the same eleven cameras, eight outside views and three cut through
the middle, in one colour, and compared pixel by pixel. --images keeps a sheet per part with the
original, the delivery and the differences side by side. Needs Pillow.

A part is verified when its surfaces and its pictures both agree. A check that could not be made
is never a pass. This says nothing about editability: use check_dimensions.py for that.
"""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import delivery_common as common
import step_geometry

TOLERANCE_MM = 0.01
WIDTH, HEIGHT = 640, 480
SPECKS = 10   # pixels: two meshes of one shape can leave a few odd ones along an edge
QUARTER = math.pi / 2
# A tiny yaw avoids a software rasterization singularity at exactly front-on.
# At the comparison resolution this is far below one pixel of movement.
CAMERAS = {"front": (1e-6, 0), "right": (QUARTER, 0), "back": (2 * QUARTER, 0), "left": (-QUARTER, 0),
           "top": (0, QUARTER - 1e-3), "bottom": (0, -QUARTER + 1e-3), "above": (0.7, 0.6), "below": (0.7 + 2 * QUARTER, -0.6)}
SECTIONS = {"cut x": ("x", 0), "cut y": ("y", 1), "cut z": ("z", 2)}


def box(bodies):
    boxes = [b["bbox"] for b in bodies if b.get("bbox")]
    if not boxes:
        raise common.CheckError("no body has a size")
    return ([min(b["min"][k] for b in boxes) for k in range(3)], [max(b["max"][k] for b in boxes) for k in range(3)])


def pair_bodies(ours, theirs):
    """Match bodies by where they are and how big they are, nearest pair first."""
    def gap(a, b):
        ends = [a["bbox"]["min"] + a["bbox"]["max"], b["bbox"]["min"] + b["bbox"]["max"]]
        middles = [a.get("center_of_mass") or [], b.get("center_of_mass") or []]
        return math.dist(*ends) + (math.dist(*middles) if len(middles[0]) == len(middles[1]) else 0.0)
    left = sorted(((gap(a, b), i, j) for i, a in enumerate(ours) for j, b in enumerate(theirs)))
    pairs, used_i, used_j = [], set(), set()
    for _g, i, j in left:
        if i not in used_i and j not in used_j:
            pairs.append((ours[i]["name"], theirs[j]["name"]))
            used_i.add(i)
            used_j.add(j)
    return pairs


def surfaces(cli, folder, design, reference, timeout=600):
    """(problems, largest distance in mm) between the delivery's bodies and the saved solid's,
    then the saved solid's bodies and the delivery's."""
    ours = common.evaluate(cli, common.write_design(folder / "shape.solidcraft", design))
    wrong = common.problems(ours)
    if wrong:
        return wrong, None, ours["bodies"], ours["bodies"]
    theirs = common.evaluate(cli, common.write_design(folder / "saved.solidcraft", reference))
    if common.problems(theirs) or not theirs["bodies"]:
        raise common.CheckError("the saved solid does not open")
    broken = [n for b in theirs["bodies"] if not b.get("closed") for n in b.get("notes") or []]
    if broken:  # faces were lost on the way in, so agreeing with it would prove nothing
        raise common.CheckError("the saved solid does not open as a solid: " + str(broken[0])[:200])
    if len(ours["bodies"]) != len(theirs["bodies"]):
        return [f"{len(ours['bodies'])} bodies, the original has {len(theirs['bodies'])}"], None, theirs["bodies"], ours["bodies"]
    both = json.loads(json.dumps(design))
    number = max([both.get("next_id") or 0] + [f["id"] + 1 for f in both["features"]])
    for f in reference["features"]:
        both["features"].append(dict(f, id=number, name=f"{common.REFERENCE_NAME} {number}"))
        number += 1
    both["next_id"] = number
    path = common.write_design(folder / "both.solidcraft", both)
    names = [b["name"] for b in ours["bodies"]]
    together = common.evaluate(cli, path)["bodies"]
    added = [b for b in together if b["name"] not in names]
    if len(set(names)) != len(names) or len(added) != len(theirs["bodies"]):
        raise common.CheckError("the two models' bodies cannot be told apart")
    lo, hi = box(theirs["bodies"])
    spacing = min(max(math.dist(lo, hi) / 200, 0.5), 1000.0)
    script = [{"command": "inspect.compare", "params": {"a": a, "b": b, "tolerance": TOLERANCE_MM,
                                                        "spacing": spacing, "measure_regions": False}}
              for a, b in pair_bodies(ours["bodies"], added)]
    (folder / "compare.json").write_text(json.dumps(script), encoding="utf-8")
    out = folder / "compared.json"
    proc = subprocess.run([cli, "run", str(folder / "compare.json"), "--in", path, "--results", "--quiet",
                           "--json-out", str(out)], capture_output=True, text=True, encoding="utf-8", timeout=timeout)
    if proc.returncode or not out.exists():
        raise common.CheckError("the surfaces could not be compared: " + proc.stderr[-300:].strip())
    results = json.loads(out.read_text(encoding="utf-8"))
    results = results.get("results", results) if isinstance(results, dict) else results
    if len(results) != len(script):
        raise common.CheckError("not every body was compared")
    details, largest = [], 0.0
    for step, row in zip(script, results):
        row = row.get("result", row)
        far = row["deviation"]["max_mm"]
        largest = max(largest, far)
        if row["a"].get("closed") != row["b"].get("closed"):
            details.append(f"{step['params']['a']}: one is a solid and the other an open surface")
        if not row["identical"]:
            worst = max((row["deviation"][k] for k in ("a_to_b", "b_to_a")), key=lambda d: d["max_mm"])
            details.append(f"{step['params']['a']}: surfaces up to {far:.3g} mm apart, near "
                           + "(" + ", ".join(f"{v:.2f}" for v in worst["at"]) + ")")
    return details, largest, theirs["bodies"], ours["bodies"]


def named_alike(reference, theirs, ours):
    """The original with each body named as the delivered body it matches. SolidCraft picks the
    hatching and colour of a cut face by the body's name, which says nothing about its shape."""
    imports = [f for f in reference["features"] if f["type"] == "import"]
    if len(imports) != 1 or len(theirs) != len(ours):
        return reference
    pairs = dict(pair_bodies([dict(b, name=j) for j, b in enumerate(theirs)], ours))
    return dict(reference, features=[dict(f, body_names=[pairs[j] for j in range(len(theirs))]) if f is imports[0] else f
                                     for f in reference["features"]])


def same_roundtrip_measurements(a, b):
    """The STEP export must also preserve the reference body's measured size."""
    try:
        return (a.get("closed") and b.get("closed")
                and all(math.isclose(a[k], b[k], rel_tol=1e-5, abs_tol=1e-4)
                        for k in ("volume_mm3", "area_mm2"))
                and all(math.dist(a["bbox"][k], b["bbox"][k]) <= TOLERANCE_MM for k in ("min", "max")))
    except (KeyError, TypeError, ValueError):
        return False


def roundtrip_surfaces(cli, folder, design, reference, theirs, ours):
    """Recheck an incompletely meshed reference after verifying its STEP boundary."""
    features = reference.get("features", [])
    if (len(theirs) != 1 or len(ours) != 1 or not theirs[0].get("closed") or not ours[0].get("closed")
            or len(features) != 1 or features[0].get("type") != "import"
            or not isinstance(features[0].get("step"), str)):
        return None
    try:
        compared = json.loads((folder / "compared.json").read_text(encoding="utf-8"))
        warnings = [w for row in compared for w in row.get("warnings", [])]
        if not warnings or not all(re.search(r"\b\d+ of its faces do not mesh\b", w) for w in warnings):
            return None
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            check_folder = Path(tmp)
            normalized = check_folder / "roundtrip.step"
            proc = subprocess.run([cli, "run", str(folder / "saved.solidcraft"), "--out", str(normalized), "--quiet"],
                                  capture_output=True, timeout=600)
            if proc.returncode or not normalized.exists():
                return None
            step = normalized.read_text(encoding="utf-8")
            if not step_geometry.same_boundaries(features[0]["step"], step):
                return None
            details, largest, normalized_bodies, _ = surfaces(cli, check_folder, design, common.import_design(step))
            checked = json.loads((check_folder / "compared.json").read_text(encoding="utf-8"))
            if (details or len(normalized_bodies) != 1 or not same_roundtrip_measurements(theirs[0], normalized_bodies[0])
                    or any(row.get("warnings") for row in checked) or largest is None or largest > TOLERANCE_MM):
                return None
            return largest
    except (OSError, ValueError, common.CheckError, subprocess.SubprocessError):
        return None


def plain(design):
    """The design without colours, materials or drawn sketches, so only shape can make a picture
    differ: the saved solid has no sketches to show."""
    d = {k: v for k, v in design.items() if k not in ("appearances", "materials", "user_materials")}
    sketches = [f["id"] for f in d["features"] if "sketch" in str(f.get("type", ""))]
    if sketches:
        d["visibility"] = dict(d.get("visibility") or {}, hidden_sketches=sketches, shown_sketches=[])
    d["features"] = [dict(f, step=re.sub(r"(?m)^#\d+\s*=\s*(STYLED_ITEM|MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION)\b.*\n", "", f["step"]))
                     if isinstance(f.get("step"), str) else f for f in d["features"]]
    return d


def draw(cli, model, image, lo, hi, view):
    middle = [(a + b) / 2 for a, b in zip(lo, hi)]
    yaw, pitch = CAMERAS.get(view, CAMERAS["above"])
    camera = {"target": middle, "yaw": yaw, "pitch": pitch, "distance": 1.25 * max(math.dist(lo, hi), 1e-3)}
    args = [cli, "snapshot", str(model), "--out", str(image), "--camera", json.dumps(camera), "--no-grid", "--no-axes", "--quality", "fine",
            "--width", str(WIDTH), "--height", str(HEIGHT)]
    if view in SECTIONS:
        axis, k = SECTIONS[view]
        # just off the middle, where symmetric parts have edges and seams; the kept side is named
        args += ["--section", f"{axis}={lo[k] + 0.4871 * (hi[k] - lo[k])!r}"]
    proc = subprocess.run(args, capture_output=True, text=True, encoding="utf-8", timeout=300)
    if proc.returncode or not Path(image).exists():
        raise common.CheckError(f"the {view} picture could not be drawn: {proc.stderr[-300:].strip()}")


def covered(picture):
    """Mask of the pixels drawn on: those unlike the background, which changes only downwards."""
    from PIL import Image, ImageChops
    picture = picture.convert("L")
    background = picture.crop((0, 0, 1, picture.height)).resize(picture.size, Image.NEAREST)
    return ImageChops.difference(picture, background).point(lambda v: 255 if v > 6 else 0)


def shared_outline(first, second):
    """Mask of the outline both pictures share to the pixel: what is drawn on is the same there.
    A round face's seam edge falls on one side of it in one model and on the other side in
    another, and two meshes of one curve shade a line's pixels unlike, so the outline may be
    darker or lighter in one. Where the outline itself has moved, what is drawn on differs."""
    from PIL import ImageChops, ImageFilter
    drawn = [covered(picture) for picture in (first, second)]
    edge = ImageChops.darker(*[ImageChops.subtract(d.filter(ImageFilter.MaxFilter(3)), d.filter(ImageFilter.MinFilter(5)))
                               for d in drawn])
    return ImageChops.subtract(edge, ImageChops.difference(*drawn).filter(ImageFilter.MaxFilter(3)))


def differing(first, second):
    """Mask of the pixels of either picture that the other has nowhere within one pixel, apart from
    how dark an outline both share is drawn. Edge smoothing passes, and an outline that has moved
    shows even between faces of one shade."""
    from PIL import ImageChops, ImageFilter
    first, second = first.convert("L"), second.convert("L")

    def beyond(one, other):
        return ImageChops.lighter(ImageChops.subtract(one, other.filter(ImageFilter.MaxFilter(3))),
                                  ImageChops.subtract(other.filter(ImageFilter.MinFilter(3)), one))
    mask = ImageChops.lighter(beyond(first, second), beyond(second, first)).point(lambda v: 255 if v > 24 else 0)
    return ImageChops.subtract(mask, shared_outline(first, second))


def pictures(cli, folder, design, reference, bodies, jobs=3, keep=None):
    """{view: share of the picture that differs}, for the views that do."""
    try:
        from PIL import Image, ImageDraw
    except ImportError:
        raise common.CheckError("comparing pictures needs Pillow (pip install pillow)") from None
    lo, hi = box(bodies)
    models = {"original": common.write_design(folder / "picture-original.solidcraft", plain(reference)),
              "delivered": common.write_design(folder / "picture-delivered.solidcraft", plain(design))}
    views = [*CAMERAS, *SECTIONS]
    with ThreadPoolExecutor(max(1, jobs)) as pool:
        list(pool.map(lambda job: draw(cli, models[job[0]], folder / f"{job[0]}-{job[1]}.png", lo, hi, job[1]),
                      [(who, view) for who in models for view in views]))
    sheet = Image.new("RGB", (3 * WIDTH, len(views) * (HEIGHT + 24)), "white") if keep else None
    out = {}
    for row, view in enumerate(views):
        pair = [Image.open(folder / f"{who}-{view}.png").convert("RGB") for who in models]
        mask = differing(*pair)
        pixels = mask.histogram()[255]
        if pixels > SPECKS:
            out[view] = pixels / (WIDTH * HEIGHT)
        if sheet:
            top = row * (HEIGHT + 24)
            marked = pair[1].convert("L").convert("RGB")
            marked.paste((230, 0, 0), mask=mask)
            pen = ImageDraw.Draw(sheet)
            for i, (label, picture) in enumerate(zip(("original", "delivered", "differences"), (*pair, marked))):
                pen.text((i * WIDTH + 8, top + 6), f"{view}: {label}", fill="black")
                sheet.paste(picture, (i * WIDTH, top + 24))
    if sheet:
        Path(keep).parent.mkdir(parents=True, exist_ok=True)
        sheet.save(keep)
    return out


def check(cli, folder, design, reference, jobs=3, keep=None):
    details, largest, bodies, ours = surfaces(cli, folder, design, reference)
    roundtrip = False
    if details:
        measured = roundtrip_surfaces(cli, folder, design, reference, bodies, ours)
        if measured is not None:
            details, largest, roundtrip = [], measured, True
    seen = pictures(cli, folder, design, named_alike(reference, bodies, ours), bodies, jobs, keep)
    details += [f"{view} picture: {share:.3%} differs" for view, share in seen.items()]
    result = {"status": "failed" if details else "verified", "details": details,
              "largest_distance_mm": largest, "views": len(CAMERAS) + len(SECTIONS), "views_differing": sorted(seen)}
    if roundtrip:
        result["surface_check"] = "STEP boundary and round-trip surfaces"
    return result


def check_part(part, cli, folder, args):
    design = common.read_design(args.delivery) if args.delivery else common.convert(part, folder)
    keep = None
    if args.images:
        digest = hashlib.sha256(str(Path(part).resolve()).encode("utf-8")).hexdigest()[:8]
        keep = args.images / f"{re.sub(r'[^A-Za-z0-9._-]+', '_', Path(part).stem)}-{digest}.png"
    result = check(cli, folder, design, common.saved_solid(part, folder), args.jobs, keep)
    return dict(result, images=str(keep)) if keep else result


def main():
    parser = common.arguments(__doc__)
    parser.add_argument("--images", type=Path, help="keep a sheet of pictures per part here")
    return common.run(parser, parser.parse_args(), check_part)


if __name__ == "__main__":
    sys.exit(main())
