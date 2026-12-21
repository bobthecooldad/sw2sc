"""Read sheet feature settings and selections from named records.

Only selections backed by the feature records are retained. Missing information
stays in the tree as an unresolved feature.
"""
from __future__ import annotations

import html
import re
import struct


ABSORBED = {
    "moSketchBend_c", "moOneBend_c", "moSheetMetal_c", "moFlatPattern_c",
    "moTemplateFlatPattern_c", "moUiBend_c", "moSMEnvTableFeat_c",
    "moPerBodySheetMetalDataNew_c",
}


def edge_stop(named, index, size):
    """Include a flange's own bend and profile records when looking for its edges."""
    following = named[index + 1:]
    for j, (_k, record, _name) in enumerate(following):
        if record.cls == "moProfileFeature_c":
            nxt = next((r for _i, r, _n in following[j + 1:] if r.cls != "moProfileFeature_c"), None)
            if j > 0 and nxt is not None and nxt.cls not in ABSORBED:
                return record.offset
        elif record.cls not in ABSORBED:
            return record.offset
    return size


CLASSES = ABSORBED | {
    "moTemplateSheetMetal_c", "moSMBaseFlange_c", "moEdgeFlange_c",
    "moSM3dBend_c", "moUnFold_c", "moFold_c", "moBreakCornerFeat_c",
    "moCornerFeat_c", "moSolidToSheetMetal_c", "moThicken_c",
}


def own_dims(kw: str, name: str) -> list[tuple[str, str]]:
    """Read only the named feature's dimensions, including empty elements."""
    for m in re.finditer(r"<Feature\b([^>]*)>", kw):
        n = re.search(r'\bName="([^"]*)"', m[1])
        if not n or html.unescape(n[1]) != name:
            continue
        if m[1].rstrip().endswith("/"):
            return []
        end = kw.find("</Feature>", m.end())
        if end < 0:
            return []
        return [(k, html.unescape(v).strip()) for k, v in re.findall(
            r'<Dimension Name="([^"]+)">([^<]*)</Dimension>', kw[m.end():end])]
    return []


def _rule(f):
    if f.thin_mm and f.radius_mm and f.k_factor is not None:
        return {"thickness": f.thin_mm, "bend_radius": f.radius_mm, "k_factor": f.k_factor}
    return None


def _number(t, signed=False):
    m = re.search(r"-?\d+(?:\.\d+)?" if signed else r"\d+(?:\.\d+)?", t)
    return float(m[0]) if m else None


def _positive(v):
    return v if v is not None and v > 0 else None


def _nonnegative(v):
    return v if v is not None and v >= 0 else None


def _sheet_edges(b, start, end, out, tags):
    """Decode pairs of sheet faces, retaining the recorded edge category."""
    from .sketchread import _FACE_REF
    from .sketchread import profile_loops

    by_id = {f.fid: f for f in out if f.fid}
    sheets = {fid for fid, f in by_id.items()
              if f.kind in ("sheetbase", "sheetedge", "sheettab", "sheetconvert")}

    def plate(fid):
        f = by_id.get(fid)
        if not f or f.kind not in ("sheetbase", "sheettab") or not f.profile:
            return False
        sk = next((x.sketch for x in out if x.name == f.profile and x.sketch), None)
        return bool(sk and profile_loops(sk))

    pairs, face, side_first, last_side, what = [], None, None, None, None
    counts = {}
    for m in _FACE_REF.finditer(b, start, min(end, len(b))):
        tag = struct.unpack("<H", m[1])[0]
        fid, v = struct.unpack("<I", m[3])[0], struct.unpack("<I", m[4])[0]
        if fid in sheets:
            counts[fid] = counts.get(fid, 0) + 1
        if fid not in by_id:
            last_side = None
            continue
        ref = ("side", fid, v)
        kind = (tags or {}).get(tag)
        if plate(fid) and kind in ("moEndFaceSurfIdRep_c", "moFromSktEntSurfIdRep_c") and side_first is None:
            side_first = kind == "moFromSktEntSurfIdRep_c"
        if side_first and plate(fid):
            if kind == "moFromSktEntSurfIdRep_c":
                last_side = ref
            elif kind == "moEndFaceSurfIdRep_c" and last_side and last_side[1] == fid:
                if what in (None, "side"):
                    what = "side"
                    pairs.append((ref, last_side))
                last_side = None
            else:
                last_side = None
            continue
        if kind == "moThinOffsetSurfIdRep_c" or (kind == "moEndFaceSurfIdRep_c" and plate(fid)):
            face = ref
            continue
        at = None
        if kind == "moThinClosingSurfIdRep_c":
            at = (("end", fid, v), "closing")
        elif kind == "moEndFaceSurfIdRep_c":
            at = (("end", fid, v), "end")
        elif kind == "moFromSktEntSurfIdRep_c" and plate(fid):
            at = (ref, "side")
        if face and at and face[1] == at[0][1] and what in (None, at[1]):
            what = at[1]
            pairs.append((face, at[0]))
        face = None
    if pairs and what:
        unique = list(dict.fromkeys(pairs))
        repeated = [p for p in unique if pairs.count(p) > 1]
        return repeated or unique, what
    if counts:
        fid = max(counts, key=lambda k: (counts[k], -k))
        return [(("side", fid, 0), ("end", fid, 0))], "any"
    return [], None


def _rip_sketches(out):
    used = {f.profile for f in out if f.profile}
    candidates = []
    for f in reversed(out):
        if f.kind == "sketch":
            if f.name not in used and f.sketch:
                candidates.append(f)
        elif f.kind not in ("absorbed", "sheetrule"):
            break
    candidates.reverse()

    def segments(f):
        sk = f.sketch
        return [tuple(sorted(tuple(round(v * 1e6) for v in sk.points[p]) for p in line))
                for line in sk.lines if all(p in sk.points for p in line)]

    segs = [segments(f) for f in candidates]
    return [f.name for i, f in enumerate(candidates) if segs[i] and not all(
        any(len(other) < len(segs[i]) and s in other for other in segs) for s in segs[i])]


def read(cls, name, offset, end, b, unit, kw, out, last_sketch, tags=None, edge_end=None, bend_groups=None):
    """Read a supported sheet record. Prior rule values may be updated in place."""
    if cls not in CLASSES:
        return None
    from .features import Feature, _kw_angle, _kw_length

    dims = own_dims(kw, name)
    length = lambda s: _kw_length(s, b, offset, end, unit)
    f = Feature("absorbed", name, offset, cls,
                reason=f"{cls}: made by the flange before it, or the flat pattern; no solid of its own")
    if cls == "moTemplateSheetMetal_c":
        f = Feature("sheetrule", name, offset, cls)
        for k, v in dims:
            if not re.fullmatch(r"D\d+", k):
                if f.thin_mm is None:
                    f.thin_mm = _positive(length(v))
            elif v.startswith("R"):
                f.radius_mm = _nonnegative(length(v[1:]))
            elif "°" not in v:
                n = _number(v)
                if n is not None and 0 <= n <= 1:
                    f.k_factor = n
        if f.thin_mm is None or f.radius_mm is None:
            f.kind, f.reason = "tbd", "sheet metal's thickness or bend radius not read"
        f.rule = _rule(f)
    elif cls == "moSheetMetal_c":
        if not any(x.cls == cls for x in out):
            thick = radius = None
            for _k, v in dims:
                if v.startswith("R"):
                    radius = _nonnegative(length(v[1:]))
                elif "°" not in v and thick is None:
                    thick = _positive(length(v))
            rule = next((x for x in out if x.kind == "sheetrule"), None)
            if rule:
                if thick is not None:
                    if rule.thin_mm is not None and abs(thick - rule.thin_mm) > 1e-9:
                        rule.alt_thin_mm = rule.thin_mm
                    rule.thin_mm = thick
                if radius is not None:
                    rule.radius_mm = radius
                rule.rule = _rule(rule)
            elif thick is not None and radius is not None:
                f.kind, f.reason, f.thin_mm, f.radius_mm = "sheetrule", "", thick, radius
    elif cls == "moSMBaseFlange_c":
        f = Feature("sheetbase", name, offset, cls, profile=last_sketch.name if last_sketch else None)
        for k, v in dims:
            if k in ("D1", "D2") and f.depth_mm is None:
                f.depth_mm = _positive(length(v))
        if any(x.kind in ("sheetbase", "sheetconvert") for x in out):
            f.kind = "sheettab"
        elif any(x.kind in ("boss", "import") for x in out):
            f.kind, f.reason = "tbd", "a base flange on a body that isn't sheet metal"
        if f.kind != "tbd" and not f.profile:
            f.kind, f.reason = "tbd", "base flange's sketch not read"
    elif cls == "moEdgeFlange_c":
        f = Feature("sheetedge", name, offset, cls)
        named_height = any(k == "D7" for k, _ in dims)
        for k, v in dims:
            if "°" in v:
                if f.angle_deg == 360:
                    f.angle_deg = _number(v, True) or 360
            elif v.startswith("R"):
                f.radius_mm = _positive(length(v[1:]))
            elif named_height and k in ("D6", "D8"):
                val = _positive(length(v))
                if val is not None:
                    f.hole["offset_mm" if k == "D6" else "gap_mm"] = val
            elif (not named_height or k == "D7") and f.depth_mm is None:
                f.depth_mm = _positive(length(v))
        f.edges, at = _sheet_edges(b, offset, edge_end if edge_end is not None else end, out, tags)
        if at:
            f.hole["edge_at"] = at
        if f.depth_mm is None and 0 < f.angle_deg <= 180 and f.edges:
            f.hole["height"] = "measured"
        elif f.depth_mm is None or not 0 < f.angle_deg <= 180 or not f.edges:
            f.kind, f.reason = "tbd", "edge flange's height, angle or edge not read"
    elif cls == "moSM3dBend_c":
        f = Feature("sheetfold", name, offset, cls, profile=last_sketch.name if last_sketch else None)
        for _k, v in dims:
            if "°" in v and f.angle_deg == 360:
                f.angle_deg = _number(v, True) or 360
            elif v.startswith("R"):
                f.radius_mm = _nonnegative(length(v[1:]))
        sk = last_sketch.sketch if last_sketch else None
        if not 0 < f.angle_deg < 180 or not sk or not any(
                i not in sk.construction for i in range(len(sk.lines))):
            f.kind, f.reason = "tbd", "sketched bend's angle or line not read"
    elif cls in ("moUnFold_c", "moFold_c", "moCornerFeat_c"):
        kind = {"moUnFold_c": "sheetunfold", "moFold_c": "sheetrefold", "moCornerFeat_c": "sheetclose"}[cls]
        f = Feature(kind, name, offset, cls)
    elif cls == "moBreakCornerFeat_c":
        f = Feature("sheetcorner", name, offset, cls)
        if dims:
            v = dims[0][1]
            f.radius_mm = _positive(length(v[1:] if v.startswith("R") else v))
            if not v.startswith("R"):
                f.chamfer_deg = 45
        if f.radius_mm is None:
            f.kind, f.reason = "tbd", "break corner's size not read"
    elif cls == "moSolidToSheetMetal_c":
        f = Feature("sheetconvert", name, offset, cls)
        if not any(x.kind == "sheetrule" for x in out):
            f.kind, f.reason = "tbd", "solid made sheet metal with no sheet metal settings read"
        else:
            f.rips = _rip_sketches(out)
    elif cls == "moThicken_c":
        f = Feature("thicken", name, offset, cls)
        if dims:
            f.kind, f.reason = "tbd", "surface thickened by a thickness: not converted yet"
    elif cls == "moOneBend_c":
        previous = next((x for x in reversed(out) if x.cls != cls), None)
        if previous and previous.kind == "sheetconvert" and not previous.bends_unread:
            if bend_groups is not None and len(bend_groups) == 1:
                side_a, side_b, end_a, end_b = bend_groups[0]
                previous.edges.append((side_a, side_b))
                previous.edge_ends.append((end_a, end_b))
            else:
                # One unread bend leaves the whole selection to be found from the faces.
                previous.edges.clear()
                previous.edge_ends.clear()
                previous.bends_unread = True
    return f


def _width(sk):
    xs = [sk.points[p][0] for line in sk.lines for p in line if p in sk.points]
    return (max(xs) - min(xs)) * 1000 if xs and max(xs) - min(xs) > 1e-6 else None


def _profile_bases(sk):
    xs = [sk.points[p][0] for line in sk.lines for p in line if p in sk.points]
    if not xs or max(xs) - min(xs) <= 1e-6:
        return []
    ys = []
    for a, b in sk.lines:
        if a not in sk.points or b not in sk.points:
            continue
        u, v = sk.points[a], sk.points[b]
        if abs(u[1] - v[1]) < 1e-9 and abs(u[0] - v[0]) > 1e-6 and all(abs(y - u[1]) >= 1e-9 for y in ys):
            ys.append(u[1])
    return [[[1000 * (origin[k] + x * axes[0][k] + y * axes[1][k]) for k in range(3)]
             for x in (min(xs), max(xs))]
            for axes, origin, _how in sk.planes for y in ys]


def finalize(out):
    """Resolve sheet profile bookkeeping and alternative planes after reading."""
    used = {p for f in out for p in (f.profile, f.path) if p}
    for f in out:
        if f.kind == "sheetconvert":
            f.rips = [r for r in f.rips if r not in used]
    plate = any(f.kind == "sheetbase" for f in out)
    if not plate and not any(f.kind == "sheetconvert" for f in out):
        return
    if not plate:
        for i, f in enumerate(out):
            if f.kind != "sheetedge":
                continue
            profiles = []
            for g in out[i + 1:]:
                if g.kind not in ("absorbed", "sketch"):
                    break
                if g.sketch and g.name not in used:
                    profiles.append(g.sketch)
            if len(profiles) == 1:
                bases = _profile_bases(profiles[0])
                if bases:
                    f.hole["profile_bases"] = bases
    for i, f in enumerate(out):
        if not plate or f.kind != "sketch" or f.name in used:
            continue
        previous = next((g for g in reversed(out[:i]) if g.cls != "moProfileFeature_c"), None)
        if previous and previous.cls == "moEdgeFlange_c":
            f.kind, f.reason = "absorbed", "the edge flange's profile sketch: the flange is built from its edge"
    if plate:
        for i, f in enumerate(out):
            if f.kind != "sheetedge":
                continue
            widths = []
            for g in out[i + 1:]:
                if g.kind != "absorbed":
                    break
                if g.sketch:
                    width = _width(g.sketch)
                    if width is not None:
                        widths.append(width)
            if f.hole.get("edge_at") != "any":
                if len(widths) == len(f.edges):
                    f.hole["profile_widths"] = widths
            elif widths:
                if len(widths) > 1 and f.edges:
                    f.edges = [f.edges[0]] * len(widths)
                f.hole["edge_lengths"] = widths
    tabs = {f.profile for f in out if f.kind == "sheettab" and f.profile}
    for f in out:
        if f.kind != "sketch" or not f.sketch or not (plate or f.name in tabs):
            continue
        sk = f.sketch
        kept = []
        for p, origin, how in sk.planes:
            face = how.startswith("face it is on")
            if face and any(h.startswith("face it is on") and q[2] == p[2]
                            and all(a == -b for a, b in zip(q[0], p[0])) for q, _, h in kept):
                continue
            kept.append((p, origin, how))
        sk.planes = kept
        for axes, origin, how in list(kept):
            if how.startswith("face it is on") or (f.name in tabs and how.startswith(
                    "plane of the feature using it: face the sketch is on")):
                turned = (tuple(-v for v in axes[0]), tuple(-v for v in axes[1]), axes[2])
                sk.add_plane((turned, origin), how + ", turned half round")
