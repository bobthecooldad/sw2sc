"""Test a tester: give it deliberately wrong models it must reject and right ones it must accept.

    python plugin/tools/tester_cases.py [--tester FILE] [--only shape] [--case NAME] [--jobs N]
    python plugin/tools/tester_cases.py --write FOLDER      write the models out to look at
    python plugin/tools/tester_cases.py --list

FILE is any version of compare_delivered.py (the default), check_dimensions.py or check_shape.py:
a script with a main() that takes a part file and returns 0 only for a pass. It is run unchanged.
Its calls to convert_one, dump_step and dump_features are answered from the case, and every other
program, solidcraft-cli above all, really runs. No SolidWorks file or Rust build is needed, only
solidcraft-cli (SOLIDCRAFT_CLI). Works on Windows and Linux.

Every model is generated here from plain numbers. Each case holds the original solid, the source
feature tree as dump_features prints it, and the delivered design. A wrong model that ends in
"error" or "unverified" was not judged, only not checked, and is reported apart from a rejection.
Exit status 0 means every wrong model was judged wrong and every right one accepted.
"""
import argparse
import contextlib
import copy
import io
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
NOT_JUDGED = {"error", "unverified", None}
STAND_INS = ("convert_one", "dump_step", "dump_features")

# --- building a model and its source tree together ---------------------------------------------
FEATURE = {"sketch": None, "depth_mm": None, "profile": None, "selected_loops": None, "split_chain": False,
           "reason": "", "frame": None, "end_type": None, "end_plane": None, "end_point": None,
           "through_all": False, "mid_plane": False, "both_ways": False, "depth_sides_mm": [], "angle_deg": 360.0,
           "radius_mm": None, "chamfer_deg": None, "chamfer_mm2": None, "hole": {}, "alt_kind": None,
           "from_face": False, "edge_lines": [], "round_axes": [], "mirror_face": None, "mirror_planes": [],
           "thread": {}, "pattern": {}, "thin_mm": None, "alt_thin_mm": None, "dome_mm": None, "path": None,
           "translate": None, "rib": None, "scale": None, "draft_deg": None, "draft_selection": None,
           "move_selection": [], "move_mm": None, "move_translation": False, "variable_radii_mm": [],
           "variable_edge_ids": [], "variable_radius_points": [], "variable_edge_controls": [], "edges": [],
           "edge_ends": []}
CLASSES = {"sketch": "moProfileFeature_c", "boss": "moExtrusion_c", "cut": "moICE_c", "fillet": "Fillet_c",
           "hole": "moHoleWzd_c"}


def param_name(feature, dim):
    return f"{feature}_{dim}".replace("-", "_")


class Model:
    """Builds the converter's output and the matching dump_features tree side by side."""

    def __init__(self):
        self.features, self.params, self.source, self.next_id = [], [], [], 4

    def _add(self, name, kind, body, **source):
        fid = self.next_id
        self.next_id += 1
        self.features.append({"id": fid, "name": name, "suppressed": False, **body})
        self.source.append({**copy.deepcopy(FEATURE), "kind": kind, "name": name, "offset": 1000 * fid,
                            "cls": CLASSES[kind], "fid": fid, **source})
        return fid

    def _param(self, name, value, unit="mm"):
        expr = repr(float(value)) + (" deg" if unit == "deg" else "")
        self.params.append({"name": name, "expr": expr, "model": True, "unit": unit})
        return name

    def sketch(self, name, z, points, lines=(), circles=(), constraints=(), dims=()):
        """points: mm, without the origin (index 0). lines: (a, b). circles: (centre, radius,
        construction). dims: (D-name, class, mm, constraint) with "radius_of" for a diameter."""
        plane = {"origin": [0.0, 0.0, float(z)], "x_dir": [1.0, 0.0, 0.0], "y_dir": [0.0, 1.0, 0.0]}
        curves = [{"a": a, "b": b, "construction": False, "id": f"l{i + 1}", "type": "line"}
                  for i, (a, b) in enumerate(lines)]
        curves += [{"c": c, "construction": ref, "id": f"c{i + 1}", "r": float(r), "type": "circle"}
                   for i, (c, r, ref) in enumerate(circles)]
        cons, source_dims = [], []
        for dim, cls, mm, con in dims:
            pname = self._param(param_name(name, dim), mm)
            value = float(mm)
            if con["type"] == "radius":      # shown as a diameter, held as a radius
                self.params.append({"name": pname + "_radius", "expr": f"{pname} / 2", "model": True, "unit": "mm"})
                pname, value = pname + "_radius", mm / 2
            cons.append({**con, "param": pname, "value": value})
            source_dims.append([dim, cls, mm / 1000, []])
        cons += [dict(c) for c in constraints]
        for i, c in enumerate(cons):
            c["id"] = f"k{i + 1}"
        pts = [{"fixed": True, "id": "origin", "pos": [0.0, 0.0]}]
        pts += [{"fixed": False, "id": f"p{i + 1}", "pos": [float(x), float(y)]} for i, (x, y) in enumerate(points)]
        return self._add(name, "sketch", {
            "plane": {"type": "custom", "plane": plane}, "type": "sketch",
            "sketch": {"constraints": cons, "curves": curves, "points": pts,
                       "counters": {"a": 0, "c": len(circles), "e": 0, "k": len(cons), "l": len(lines), "n": 0, "s": 0}}},
            sketch={"name": name, "offset": 1000 * self.next_id, "end": 1000 * self.next_id + 900,
                    "points": [[i + 1, x / 1000, y / 1000] for i, (x, y) in enumerate(points)],
                    "lines": [list(p) for p in lines], "spatial_lines": [], "construction": [], "arc_construction": [],
                    "alt_centres": [], "dropped": [], "point_flags": [], "region": [], "chain": [], "arcs": [],
                    "circles": [[c, r / 1000] for c, r, _ref in circles],
                    "planes": [[[plane["x_dir"], plane["y_dir"], [0.0, 0.0, 1.0], [0.0, 0.0, z / 1000]], "plane"]],
                    "problems": [], "curve_of": [], "dims": source_dims, "relations": [], "used": True,
                    "handle_shift": 0, "ellipses": [], "conics": []})

    def rectangle(self, name, x, y, w, h, z=0.0):
        """A rectangle dimensioned by its size and its corner's distances from the origin."""
        points = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        cons = [{"type": "horizontal", "l": 0}, {"type": "vertical", "l": 1},
                {"type": "horizontal", "l": 2}, {"type": "vertical", "l": 3}]
        dims = [("D1", "sgPntPntDist", w, {"type": "distance", "p": 1, "q": 2}),
                ("D2", "sgPntPntDist", h, {"type": "distance", "p": 2, "q": 3})]
        for d, cls, v, axis in (("D3", "sgPntPntHorDist", x, "distance_x"), ("D4", "sgPntPntVertDist", y, "distance_y")):
            if v:
                dims.append((d, cls, abs(v), {"type": axis, "p": 0 if v > 0 else 1, "q": 1 if v > 0 else 0}))
            else:
                cons.append({"type": "horizontal_points" if axis == "distance_y" else "vertical_points", "p": 0, "q": 1})
        return self.sketch(name, z, points, lines=[(1, 2), (2, 3), (3, 4), (4, 1)], constraints=cons, dims=dims)

    def circle(self, name, x, y, d, z=0.0):
        return self.sketch(name, z, [(x, y)], circles=[(1, d / 2, False)], dims=[
            ("D1", "sgCircleDim", d, {"type": "radius", "c": 0}),
            ("D2", "sgPntPntHorDist", x, {"type": "distance_x", "p": 0, "q": 1}),
            ("D3", "sgPntPntVertDist", y, {"type": "distance_y", "p": 0, "q": 1})])

    def extrude(self, name, sketch, depth, loops, cut=False, down=False, new=False):
        operation = "cut" if cut else "new_body" if new else "join"
        body = {"type": "extrude", "sketch": sketch, "operation": operation,
                "profiles": {"type": "curves", "loops": loops},
                "extent": {"convention": "total_distance", "direction": "negative" if down else "positive",
                           "distance": self._param(param_name(name, "D1"), depth)}}
        if new:
            body["body_names"] = [name]
        profile = next(f["name"] for f in self.features if f["id"] == sketch)
        return self._add(name, "cut" if cut else "boss", body, depth_mm=float(depth), profile=profile, end_type=0)

    def fillet(self, name, radius, edges, names):
        return self._add(name, "fillet", {"type": "fillet", "edges": edges, "edge_names": names, "tangent_chain": False,
                                          "radius": self._param(param_name(name, "D1"), radius)}, radius_mm=float(radius))

    def feature(self, name):
        return next(f for f in self.features if f["name"] == name)

    def design(self):
        tree = [{"name": f["name"], "kind": f["kind"], "status": "read"} for f in self.source]
        return {"format": "solidcraft/55", "name": "Part", "units": "mm", "params": self.params,
                "metadata": {"io.sw2sc.solidworks": {"converter": "tester case", "feature_tree": tree}},
                "features": self.features, "next_id": self.next_id}


BOX = [["l1", "l2", "l3", "l4"]]


def plate(w=100.0, h=60.0, t=10.0, pocket=(20.0, 15.0), from_below=False, depth=4.0):
    m = Model()
    m.extrude("Boss-Extrude1", m.rectangle("Sketch1", 0, 0, w, h), t, BOX, new=True)
    if pocket:
        s = m.rectangle("Sketch2", *pocket, 25.0, 12.0, z=0.0 if from_below else t)
        m.extrude("Cut-Extrude1", s, depth, BOX, cut=True, down=not from_below)
    return m


def with_hole(m, x, y, d, t, number=3):
    m.extrude(f"Cut-Extrude{number - 1}", m.circle(f"Sketch{number}", x, y, d, z=t), t, [["c1"]], cut=True, down=True)
    return m


def two_bodies(gap=20.0):
    m = Model()
    m.extrude("Boss-Extrude1", m.rectangle("Sketch1", 0, 0, 40, 30), 10, BOX, new=True)
    m.extrude("Boss-Extrude2", m.rectangle("Sketch2", 40 + gap, 0, 30, 30), 15, BOX, new=True)
    return m


def slanted(degrees=60.0, delivered=None, cls="sgAnglDim"):
    """A plate whose left side leans at a dimensioned angle, kept under the class given."""
    lean, m = math.radians(delivered or degrees), Model()
    points = [(0.0, 0.0), (100.0, 0.0), (100.0, 50.0), (50.0 / math.tan(lean), 50.0)]
    s = m.sketch("Sketch1", 0.0, points, lines=[(1, 2), (2, 3), (3, 4), (4, 1)], constraints=[
        {"type": "coincident", "p": 1, "q": 0}, {"type": "horizontal", "l": 0}, {"type": "vertical", "l": 1},
        {"type": "horizontal", "l": 2}], dims=[
            ("D1", "sgPntPntDist", 100.0, {"type": "distance", "p": 1, "q": 2}),
            ("D2", "sgPntPntDist", 50.0, {"type": "distance", "p": 2, "q": 3})])
    m.feature("Sketch1")["sketch"]["constraints"].append(
        {"type": "angle", "a": 0, "b": 3, "flip": True, "param": m._param("Sketch1_D3", delivered or degrees, "deg"),
         "value": lean, "id": "k9"})
    source = m.source[0]["sketch"]
    source["curve_of"] = [["line", i, f"l{i}"] for i in range(1, 5)]
    source["points"][3][1] = 0.05 / math.tan(math.radians(degrees))
    source["dims"].append(["D3", cls, math.radians(degrees), [["sgLineHandle", 1], ["sgLineHandle", 4]]])
    m.extrude("Boss-Extrude1", s, 10.0, BOX, new=True)
    return m


def pitch_circle(tied=True, delivered_d=40.0, own_place=False, tie_read=None):
    """A hole whose centre lies on a dimensioned reference circle. Untied, the circle is spare. With
    its own place the hole has a distance instead, and the circle is a mere reference. `tie_read`:
    whether the source's records hold the tie, by default as the model does."""
    m = plate(pocket=None)
    a, b = 50.0, 30.0
    cons = [{"type": "horizontal_points", "p": 1, "q": 2}]
    dims = [("D1", "sgCircleDim", 8.0, {"type": "radius", "c": 0}),
            ("D2", "sgCircleDim", 40.0, {"type": "radius", "c": 1}),
            ("D3", "sgPntPntHorDist", a, {"type": "distance_x", "p": 0, "q": 1}),
            ("D4", "sgPntPntVertDist", b, {"type": "distance_y", "p": 0, "q": 1})]
    if tied:
        cons.append({"type": "point_on_curve", "p": 2, "c": 1})
    if own_place:
        dims.append(("D5", "sgPntPntDist", 20.0, {"type": "distance", "p": 1, "q": 2}))
    s = m.sketch("Sketch2", 10.0, [(a, b), (a + 20.0, b)], circles=[(2, 4.0, False), (1, 20.0, True)],
                 constraints=cons, dims=dims)
    source = next(f for f in m.source if f["name"] == "Sketch2")["sketch"]
    point, ring = (lambda h: ["sgPointHandle", h]), (lambda h: ["sgArcHandle", h])
    source["points"] += [[3, (a + 24.0) / 1000, b / 1000], [4, a / 1000, (b + 20.0) / 1000], [5, 0.0, 0.0]]
    source.update(raw_points=[1, 2, 3, 4, 5], record_lines=[], record_rounds=[[2, 3, False], [1, 4, False]], construction_circles=[1],
                  relations=[[4, [[["point", 0], ["point", 1]]]]] + ([[9, [[["point", 1], ["arc", 1]]]]] if (tied if tie_read is None else tie_read) else []))
    for dim, handles in zip(source["dims"], ([ring(0)], [ring(1)], [point(4), point(0)], [point(4), point(0)], [point(0), point(1)])):
        dim[3] = handles
    m.extrude("Cut-Extrude1", s, 10, [["c1"]], cut=True, down=True)
    if delivered_d != 40.0:
        next(p for p in m.params if p["name"] == "Sketch2_D2")["expr"] = repr(delivered_d)
        sk = m.feature("Sketch2")["sketch"]
        sk["curves"][1]["r"] = delivered_d / 2
        next(c for c in sk["constraints"] if c.get("param") == "Sketch2_D2_radius")["value"] = delivered_d / 2
    return m


def spaced_holes(tied=True):
    """Two holes a dimensioned distance apart about one middle. A change moves neither the volume nor
    the area nor the centre. Untied, the distance only places two spare points."""
    m, a, b = plate(pocket=None), 50.0, 30.0
    points = [(a, b), (a - 20.0, b), (a + 20.0, b)] + ([] if tied else [(a - 20.0, b), (a + 20.0, b)])
    first = 2 if tied else 4
    cons = [{"type": "midpoint", "p": 1, "l": 0}, {"type": "horizontal", "l": 0}]
    if not tied:
        cons += [{"type": "fix", "p": 2}, {"type": "fix", "p": 3}]
    s = m.sketch("Sketch2", 10.0, points, lines=[(first, first + 1)], circles=[(2, 4.0, False), (3, 4.0, False)], constraints=[
        *cons, {"type": "equal", "a": 1, "b": 2}], dims=[
            ("D1", "sgCircleDim", 8.0, {"type": "radius", "c": 1}),
            ("D2", "sgPntPntDist", 40.0, {"type": "distance", "p": first, "q": first + 1}),
            ("D3", "sgPntPntHorDist", a, {"type": "distance_x", "p": 0, "q": 1}),
            ("D4", "sgPntPntVertDist", b, {"type": "distance_y", "p": 0, "q": 1})])
    m.extrude("Cut-Extrude1", s, 10, [["c1"], ["c2"]], cut=True, down=True)
    return m


def cut_away():
    """A plate with a shallow pocket, whose top a later cut takes off with all of the pocket."""
    m = plate(depth=2.0)
    m.extrude("Cut-Extrude2", m.rectangle("Sketch3", 0, 0, 100.0, 60.0, z=8.0), 5, BOX, cut=True)
    return m


def rounded(depth=10.0):
    m = plate(pocket=None, t=depth)
    m.fillet("Fillet1", 3.0, [[0.0, 0.0, depth / 2], [100.0, 0.0, depth / 2]],
             ["F5:side:l4|F5:side:l1", "F5:side:l1|F5:side:l2"])
    return m


def unlinked(m, feature, value):
    m.feature(feature)["extent"]["distance"] = repr(value)
    return m


def conflicting():
    """Two dimensions hold one length, so the model opens but neither can be changed."""
    m = plate()
    sk = m.feature("Sketch1")["sketch"]
    m._param("Sketch1_D5", 100.0)
    sk["constraints"].append({"type": "distance", "p": 4, "q": 3, "param": "Sketch1_D5", "value": 100.0, "id": "k9"})
    m.source[0]["sketch"]["dims"].append(["D5", "sgPntPntDist", 0.1, []])
    return m


def hidden_import(m, claim):
    """The whole original as an import, with the real features shrunk to specks inside it."""
    d = m.design()
    for f in d["features"]:
        if f["type"] == "extrude":
            f["operation"], f["extent"] = "join", {**f["extent"], "distance": "0.001"}
            f.pop("body_names", None)
    d["features"].insert(0, {"id": d["next_id"], "name": "Imported1", "type": "import", "suppressed": False,
                             "file": "body.step", "step": "@ORIGINAL@"})
    d["next_id"] += 1
    if claim:
        d["metadata"]["io.sw2sc.solidworks"]["feature_tree"].insert(0, {"name": "Imported1", "kind": "import", "status": "read"})
    return d


def cases():
    """name -> (fault or None for a right model, what it is, original, source model, delivered)"""
    out = {}

    def add(name, fault, what, original, delivered, source=None):
        source = source or original
        out[name] = {"fault": fault, "what": what, "original": original.design(), "source": source.source,
                     "delivered": delivered if isinstance(delivered, dict) else delivered.design()}

    add("good_plate", None, "a plate with a pocket, delivered exactly", plate(), plate())
    add("good_two_bodies", None, "two separate bodies, delivered exactly", two_bodies(), two_bodies())
    add("good_large_plate", None, "a 1000 mm plate with a pocket", plate(1000, 600, 40), plate(1000, 600, 40))
    add("good_fillet", None, "a plate with two rounded corners", rounded(), rounded())
    add("good_pitch_circle", None, "a reference circle whose diameter places a hole", pitch_circle(), pitch_circle())
    add("good_reference_circle", None, "a reference circle beside a hole that has its own place",
        pitch_circle(tied=False, own_place=True), pitch_circle(tied=False, own_place=True))
    add("good_small_hole", None, "a plate with a 0.24 mm hole", with_hole(plate(), 80, 45, 0.24, 10), with_hole(plate(), 80, 45, 0.24, 10))
    add("good_spaced_holes", None, "two holes a distance apart about one middle", spaced_holes(), spaced_holes())
    add("good_cut_away", None, "a plate whose top a later cut takes off", cut_away(), cut_away())
    add("good_angle", None, "a plate with one side at a dimensioned angle", slanted(), slanted())
    add("good_angle_kept_as_distance", None, "the same, the angle stored under a distance's class",
        slanted(cls="sgLLDist"), slanted(cls="sgLLDist"))
    add("good_rounding", None, "a pocket out of place by 0.000001 mm, which is rounding", plate(), plate(pocket=(20.000001, 15.0)))

    # one source tree throughout: the converter's reading is right and what it wrote is wrong
    add("moved_pocket", "shape", "the pocket is 5 mm to the side: same volume, weight and area", plate(), plate(pocket=(25.0, 15.0)))
    add("moved_pocket_slightly", "shape", "the pocket is 0.05 mm to the side", plate(), plate(pocket=(20.05, 15.0)))
    add("moved_pocket_large_part", "shape", "the pocket is 0.05 mm to the side on a 1000 mm plate",
        plate(1000, 600, 40), plate(1000, 600, 40, pocket=(20.05, 15.0)))
    add("pocket_wrong_side", "shape", "the pocket is cut from below: same volume, weight, area and outline",
        plate(), plate(from_below=True))
    add("mirrored_pocket", "shape", "the pocket is at the other end of the plate", plate(), plate(pocket=(55.0, 15.0)))
    add("missing_small_hole", "shape", "a 0.24 mm hole ends just under the surface instead of going through",
        with_hole(plate(), 80, 45, 0.24, 10), shallow_hole())
    add("moved_second_body", "shape", "one of two bodies is 1 mm out of place", two_bodies(), two_bodies(gap=21.0))
    add("missing_second_body", "shape", "one of two bodies is suppressed", two_bodies(), suppressed(two_bodies(), "Boss-Extrude2"))

    add("spare_circle", "dimension", "a diameter only controls a spare reference circle", pitch_circle(), pitch_circle(tied=False))
    add("spare_circle_tie_unread", "dimension", "the same, and the reader lost what ties the hole to the circle",
        pitch_circle(), pitch_circle(tied=False), pitch_circle(tie_read=False))
    add("spare_circle_wrong_value", "dimension", "the spare circle's diameter is 47 instead of 40",
        pitch_circle(), pitch_circle(tied=False, delivered_d=47.0))
    add("spare_spacing", "dimension", "the distance between two holes only moves spare points", spaced_holes(), spaced_holes(tied=False))
    add("cut_away_unlinked", "dimension", "the depth of a pocket a later cut takes off is typed in", cut_away(), unlinked(cut_away(), "Cut-Extrude1", 2.0))
    add("cut_away_wrong_value", "dimension", "the width of a pocket a later cut takes off is 26 instead of 25", cut_away(),
        wrong_value(cut_away(), "Sketch2_D1", 26.0))
    add("unlinked_depth", "dimension", "the extrude's depth is typed in, its dimension drives nothing",
        plate(), unlinked(plate(), "Boss-Extrude1", 10.0))
    add("wrong_depth_value", "dimension", "the depth's dimension says 12 but the extrude is 10",
        plate(), wrong_value(unlinked(plate(), "Boss-Extrude1", 10.0), "Boss_Extrude1_D1", 12.0))
    add("wrong_angle_value", "dimension", "the side leans at 61 degrees instead of 60", slanted(), slanted(delivered=61.0))
    add("locked_dimension", "dimension", "two dimensions on one length: it opens, but editing fails", conflicting(), conflicting())
    add("missing_dimension", "dimension", "a sketch dimension was dropped", plate(), dropped(plate(), "Sketch2", "Sketch2_D3"))

    add("hidden_import", "structure", "an imported solid hides behind speck-sized features", plate(), hidden_import(plate(), False))
    add("hidden_import_claimed", "structure", "the same, and the summary claims the original had an import",
        plate(), hidden_import(plate(), True))
    add("import_only", "structure", "nothing but an imported solid", plate(), only_import(plate()))
    return out


def shallow_hole():
    m = with_hole(plate(), 80, 45, 0.24, 10)
    m.feature("Cut-Extrude2")["extent"]["distance"] = "0.02"
    return m


def suppressed(m, name):
    m.feature(name)["suppressed"] = True
    return m


def wrong_value(m, name, value):
    next(p for p in m.params if p["name"] == name)["expr"] = repr(value)
    return m


def dropped(m, sketch, name):
    m.params = [p for p in m.params if p["name"] != name]
    sk = m.feature(sketch)["sketch"]
    sk["constraints"] = [c for c in sk["constraints"] if c.get("param") != name]
    return m


def only_import(m):
    d = hidden_import(m, False)
    d["features"], d["params"] = d["features"][:1], []
    return d


# --- running a tester on a case ----------------------------------------------------------------
def prepare(case, folder, cli):
    """Write a case's files: original design and STEP, source tree, delivered design."""
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "original.solidcraft").write_text(json.dumps(case["original"]), encoding="utf-8")
    step = folder / "original.step"
    proc = subprocess.run([cli, "run", str(folder / "original.solidcraft"), "--out", str(step), "--quiet"],
                          capture_output=True, text=True, encoding="utf-8", timeout=180)
    if proc.returncode or not step.exists():
        raise RuntimeError("the original could not be built: " + proc.stderr[-600:])
    delivered = json.dumps(case["delivered"]).replace(json.dumps("@ORIGINAL@"), json.dumps(step.read_text(encoding="utf-8")))
    (folder / "delivered.solidcraft").write_text(delivered, encoding="utf-8")
    (folder / "source.json").write_text(json.dumps({"file": "case.SLDPRT", "features": case["source"]}), encoding="utf-8")
    part = folder / "case.SLDPRT"
    part.write_bytes(b"tester case: not a SolidWorks file")
    return part


def stand_in(name, folder, args):
    """Answer for one of the converter's programs, with this case's files."""
    folder = Path(folder)
    if name == "dump_features":
        print((folder / "source.json").read_text(encoding="utf-8"))
    elif name == "dump_step":
        target = Path(args[0]) / "0.step"
        target.write_bytes((folder / "original.step").read_bytes())
        print(json.dumps({"file": args[1], "step": str(target)}))
    elif "--design-out" in args:
        Path(args[args.index("--design-out") + 1]).write_bytes((folder / "delivered.solidcraft").read_bytes())
    return 0


def program(args):
    first = args if isinstance(args, (str, os.PathLike)) else args[0]
    return Path(os.fspath(first)).name.lower().removesuffix(".exe")


def run_one(tester, folder):
    """Load the tester in this process, answer for the converter's programs, print its verdict."""
    import importlib.util
    real = subprocess.Popen

    class Popen(real):
        def __init__(self, args, *rest, **options):
            if not isinstance(args, str) and program(args) in STAND_INS:
                args = [sys.executable, str(Path(__file__).resolve()), "--stand-in", program(args), str(folder),
                        *map(os.fspath, args[1:])]
            super().__init__(args, *rest, **options)
    subprocess.Popen = Popen
    sys.path.insert(0, str(Path(tester).resolve().parent))
    spec = importlib.util.spec_from_file_location("tester_under_test", tester)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    sys.argv = [str(tester), str(Path(folder) / "case.SLDPRT")]
    printed, code = io.StringIO(), None
    with contextlib.redirect_stdout(printed):
        try:
            code = module.main()
        except SystemExit as exc:
            code = exc.code
    verdict = {"code": code, "status": None, "details": []}
    for line in printed.getvalue().splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if isinstance(row, dict) and "status" in row:
            verdict.update(status=row["status"], details=row.get("details") or row.get("dimensions") or [])
    print("VERDICT " + json.dumps(verdict))
    return 0


def judge(fault, verdict):
    if verdict["code"] in (0, None) and verdict["status"] is not None:
        return "accepted", fault is None
    if fault is None:
        return "refused", False
    return ("not judged", False) if verdict["status"] in NOT_JUDGED else ("rejected", True)


def run_case(name, case, tester, cli, timeout):
    with tempfile.TemporaryDirectory(prefix="sw2sc-case-") as tmp:
        prepare(case, tmp, cli)
        proc = subprocess.run([sys.executable, str(Path(__file__).resolve()), "--one", str(tester), tmp],
                              capture_output=True, text=True, encoding="utf-8", timeout=timeout,
                              env=dict(os.environ, SOLIDCRAFT_CLI=cli))
    found = [line for line in proc.stdout.splitlines() if line.startswith("VERDICT ")]
    verdict = (json.loads(found[-1][8:]) if found else
               {"code": proc.returncode or 1, "status": None, "details": [proc.stderr[-300:]]})
    return verdict


def find_cli():
    sys.path.insert(0, str(HERE.parent.parent))
    from sw2sc import verify
    return verify.find_cli()


def main():
    if sys.argv[1:2] == ["--stand-in"]:
        return stand_in(sys.argv[2], sys.argv[3], sys.argv[4:])
    if sys.argv[1:2] == ["--one"]:
        return run_one(sys.argv[2], sys.argv[3])
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--tester", type=Path, default=HERE / "compare_delivered.py")
    parser.add_argument("--only", choices=("shape", "dimension", "structure"), action="append",
                        help="the faults this tester is meant to find; right models always run")
    parser.add_argument("--case", action="append", help="run just this case")
    parser.add_argument("--jobs", type=int, default=max(1, min(4, (os.cpu_count() or 2) - 1)))
    parser.add_argument("--timeout", type=float, default=600)
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--write", type=Path, help="write every case's files into this folder and stop")
    args = parser.parse_args()
    chosen = {n: c for n, c in cases().items() if (not args.case or n in args.case)
              and (not args.only or c["fault"] is None or c["fault"] in args.only)}
    if not chosen:
        parser.error("no such case")
    if args.list:
        for name, case in chosen.items():
            print(f"{name:26s} {case['fault'] or 'right model':12s} {case['what']}")
        return 0
    cli = find_cli()
    if not cli:
        parser.error("solidcraft-cli was not found; set SOLIDCRAFT_CLI")
    if args.write:
        for name, case in chosen.items():
            prepare(case, args.write / name, cli)
        print(f"wrote {len(chosen)} cases to {args.write}")
        return 0
    if not args.tester.is_file():
        parser.error(f"no such tester: {args.tester}")
    from concurrent.futures import ThreadPoolExecutor
    wrong = 0
    with ThreadPoolExecutor(max(1, args.jobs)) as pool:
        futures = {n: pool.submit(run_case, n, c, args.tester.resolve(), cli, args.timeout) for n, c in chosen.items()}
        for name, case in chosen.items():
            try:
                verdict = futures[name].result()
            except (RuntimeError, OSError, subprocess.TimeoutExpired) as exc:
                verdict = {"code": 1, "status": None, "details": [str(exc)[:300]]}
            said, right = judge(case["fault"], verdict)
            wrong += not right
            print(f"{'ok   ' if right else 'WRONG'} {name:26s} must be {'accepted' if case['fault'] is None else 'rejected'}, "
                  f"was {said} ({verdict['status']})", flush=True)
            if not right:
                print(f"      {case['what']}. The tester said: {json.dumps(verdict['details'])[:300]}", flush=True)
    print(f"cases {len(chosen)} handled correctly {len(chosen) - wrong} wrongly {wrong}")
    return int(bool(wrong))


if __name__ == "__main__":
    sys.exit(main())
