"""The feature tree of a SolidWorks part, read from its feature stream (F-006).

Reads `Contents/Config-0-ResolvedFeatures` with the object numbering of sw2sc.archive and
returns the features in order: sketches (points, lines, arcs, circles and the plane they are
on), extrudes and cut-extrudes (their sketch and depth), and every other feature as a TBD
entry with its name, so it keeps its place in the tree. See docs/clean-room.md for each layout
and logs/working-log.md for how it was found.

Only what has been checked is decoded; a feature is marked `"tbd"` with the reason otherwise.
Lengths come out in millimetres, positions in the part's model space.
"""
from __future__ import annotations

import json
import html
import math
import re
import struct
from dataclasses import dataclass, field, replace
from itertools import takewhile

from . import archive, combines, lofts, ribs, sheetread, written_faces

STREAM = "Contents/Config-0-ResolvedFeatures"
_CONFIG_STREAM = re.compile(r"^Contents/Config-(\d+)-ResolvedFeatures$")


def feature_stream(sw) -> str | None:
    """The name of the feature-tree stream: `Contents/Config-0-ResolvedFeatures`, or else the
    part's only `Contents/Config-N-ResolvedFeatures` (a part whose one configuration carries
    another number). With several and no Config-0,
    which one is the tree isn't known here: None."""
    if STREAM in sw.streams:
        return STREAM
    names = [n for n in sw.streams if _CONFIG_STREAM.match(n)]
    return names[0] if len(names) == 1 else None
SKETCH = "moProfileFeature_c"
BOSS = "moExtrusion_c"
REVOLVE = "moRevolution_c"
REVCUT = "moRevCut_c"
FILLET = "Fillet_c"
CHAMFER = "Chamfer_c"
SHEET_FLAT = {"moSheetMetal_c", "moFlatPattern_c", "moTemplateFlatPattern_c", "moUiBend_c"}


def _helix_dimensions(b, start, end, kw):
    """Read a helix between its circle and profile sketches.

    Its height, pitch and turns must be uniquely named parameters and agree.
    An incomplete helix is distinct from the absence of a helix.
    """
    if b"moHelix_c" not in b:
        return False, None
    hits = []
    for _kind, name, typ in _kw_features(kw):
        if typ != "Helix/Spiral":
            continue
        encoded = name.encode("utf-16le")
        if not 0 < len(encoded) // 2 <= 255:
            continue
        key = b"\xff\xfe\xff" + bytes([len(encoded) // 2]) + encoded
        p = b.find(key, start, end)
        while p >= 0:
            if p >= start + 2 and b[p-1] & 0x80:
                hits.append(p + len(key))
            p = b.find(key, p + len(key), end)
    if not hits:
        return False, None
    if len(hits) != 1:
        return True, None
    # A parameter value must be wholly inside this feature interval.
    params = b[hits[0]:end]
    values = []
    for name in ("D3", "D4", "D5"):
        key = b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
        pos = b.find(key, hits[0], end)
        if pos < 0 or b.find(key, pos + len(key), end) >= 0:
            return True, None
        values.append(_param_value(params, pos - hits[0]))
    height, pitch, turns = values
    if (any(v is None or not math.isfinite(v) or v <= 0 for v in values)
            or turns > 1000 or abs(height - pitch * turns) > max(1e-10, height * 1e-8)):
        return True, None
    return True, (pitch * 1000, turns)


def _helix_circle(sk):
    """A helix axis requires a single nonconstruction circle in the path sketch."""
    return (len(sk.circles) == 1 and 0 not in sk.construction_circles
            and sk.circles[0][0] in sk.points and math.isfinite(sk.circles[0][1]) and sk.circles[0][1] > 0
            and all(i in sk.construction for i in range(len(sk.lines)))
            and not (sk.arcs or sk.splines or sk.ellipses or sk.conics or sk.spatial_lines))


def _is_flat_pattern_sketch(previous):
    """A flat-pattern record owns the sketches that follow it until the next feature."""
    last = next((f for f in reversed(previous) if f.cls != SKETCH), None)
    return last is not None and last.cls in SHEET_FLAT


def _has_thin_extrude_record(recs, index, end, previous):
    """Sheet cuts can carry the same record for the sheet's wall thickness."""
    if any(f.kind in ("sheetrule", "sheetbase", "sheetconvert") for f in previous):
        return False
    return any(r.cls == "moThinOffsetSurfIdRep_c" for r in
               takewhile(lambda r: r.offset < end, recs[index + 1:]))


def _unread_ids(edge_tags, feats) -> set:
    """The feature ids the fillets' and chamfers' references name that no read feature has."""
    read_ids = {f.fid for f in feats if f.kind != "tbd"}
    return {fd for _f, tagged, alt in edge_tags for refs in (tagged, alt) for _t, fd, *_r in refs} - read_ids


def _apply_end_faces(edge_tags, blends, extrudes=frozenset(), unread=frozenset()) -> None:
    """Tell end faces from sides in every fillet and chamfer by the whole file's class tags."""
    from .sketchread import region_end_tags, resolve_end_faces
    parts = [refs for _f, tagged, alt in edge_tags for refs in (tagged, alt)]
    regional = region_end_tags([r for refs in parts for r in refs])
    named = [ends | regional for ends in resolve_end_faces(parts, blends, extrudes, unread)]
    for n, (f, tagged, alt) in enumerate(edge_tags):
        def groups(refs, ends):
            faces = [("end" if t in ends and v < 2 and fd not in blends else "side", fd, v) for t, fd, v, _n in refs]
            return [tuple(faces[i:i + 2]) for i in range(0, len(faces), 4)], \
                   [tuple(faces[i + 2:i + 4]) for i in range(0, len(faces), 4)]
        if tagged:
            f.edges, f.edge_ends = groups(tagged, named[2 * n])
        if alt and f.edge_alternatives:
            f.edge_alternatives = [groups(alt, named[2 * n + 1])]
            if f.edge_alternatives[0] == (f.edges, f.edge_ends):
                f.edge_alternatives = []


def _variable_edge_refs(b, recs, start, end, own, fids, count):
    """Variable fillets list an own face then two selected faces per edge.

    The later radius records do not yet identify which end of the edge each
    radius controls. Keep the own-face number for that association.
    """
    if not 0 < count <= 4096:
        return []
    groups, current = [], None
    for m in _FACE_REF.finditer(b, start, end):
        tag = struct.unpack("<H", m.group(1))[0]
        fd = struct.unpack("<I", m.group(3))[0]
        v, nxt = struct.unpack("<II", m.group(4) + m.group(5))
        if fd not in fids or v >= 0x8000:
            continue
        if fd == own:
            if current is not None:
                if len(current[1]) != 2:
                    return []
                groups.append(current)
            if not 1 <= v <= count:
                return []
            current = (v, [])
        elif current is not None:
            current[1].append((tag, fd, v, nxt))
            if len(groups) == count - 1 and len(current[1]) == 2:
                groups.append(current)
                break
            if len(current[1]) > 2:
                return []
    if len(groups) != count or {n for n, _ in groups} != set(range(1, count + 1)):
        return []
    refs = [r for _n, pair in groups for r in pair]
    tags = _class_tags(recs)
    from .sketchread import _end_face_tags, region_end_tags
    named = _end_face_tags(refs, tags)
    if not named:
        small = {t for t, *_ in refs} - {t for t, _fd, v, _nxt in refs if v > 1}
        named = small if len(small) == 1 else {t for t, _fd, v, nxt in refs if v <= 1 and nxt < 16}
    regional = region_end_tags(refs, tags)
    face = lambda r: ("end" if r[0] in named or r[0] in regional and r[2] < 2 else "side", r[1], r[2])  # noqa: E731
    return [(n, face(pair[0]), face(pair[1])) for n, pair in groups]


def _variable_radius_points(b, start, end, radii):
    """Read the repeated model-space point accompanying each named radius.

    Their geometric interpretation and association with rebuilt edges remain
    unverified. Keep their recorded coordinates in metres.
    """
    out = []
    end = min(end, len(b))
    for name, radius in radii:
        if not name or len(name) > 255:
            return []
        tag = b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
        points, at = [], b.find(tag, start, end)
        while at >= 0:
            pos = at + len(tag)
            if (pos + 101 <= end and b[pos + 8:pos + 12] == b"\xff" * 4
                    and b[pos + 16:pos + 22] == b"\xff\xfe\xff\0\0\0"):
                value = struct.unpack_from("<d", b, pos + 22)[0]
                p = struct.unpack_from("<3d", b, pos + 53)
                q = struct.unpack_from("<3d", b, pos + 77)
                if (math.isfinite(value) and abs(value * 1000 - radius) <= 1e-8 * max(1.0, abs(radius))
                        and p == q and all(math.isfinite(v) and abs(v) < 100 for v in p)):
                    points.append(p)
            at = b.find(tag, at + 1, end)
        if len(points) != 1:
            return []
        out.append((name, points[0]))
    return out


def _variable_edge_controls(ids, radii, points):
    """Pair the two named controls in record order with each selected face.

    This preserves the controls without assuming which end of a rebuilt edge
    corresponds to either center. Incomplete or ambiguous records have no mapping.
    """
    if not ids or len(set(ids)) != len(ids) or len(radii) != 2 * len(ids) or len(points) != len(radii):
        return []
    expected = ["D0" if i == 0 else f"D0{i}" for i in range(len(radii))]
    if [n for n, _ in radii] != expected or [n for n, _ in points] != expected:
        return []
    if any(not math.isfinite(r) or r <= 0 for _, r in radii):
        return []
    if any(len(p) != 3 or not all(math.isfinite(v) for v in p) for _, p in points):
        return []
    controls = []
    for i, face in enumerate(ids):
        a, c = 2 * i, 2 * i + 1
        if points[a][1] == points[c][1]:
            return []
        controls.append((face, [(radii[j][0], radii[j][1], points[j][1]) for j in (a, c)]))
    return controls


def _sheet_rule(dims, b, start, end, unit):
    """Read a sheet rule's named thickness, R-prefixed radius and unitless k-factor."""
    thick = radius = kfactor = None
    for dn, value in dims:
        value = html.unescape(value)
        if dn == "Thickness":
            thick = _kw_length(value, b, start, end, unit)
        elif value.startswith("R"):
            radius = _kw_length(value[1:], b, start, end, unit)
        elif re.fullmatch(r"\d+(?:\.\d+)?", value):
            kfactor = float(value)
    if thick and radius and kfactor is not None:
        return {"thickness": thick, "bend_radius": radius, "k_factor": kfactor}
    return None


def _is_fillet_class(cls: str, saved_type: str | None) -> bool:
    """edgeRadiusObject_c is a fillet only where KeyWords identifies the named feature as one."""
    return cls == FILLET or (cls == "edgeRadiusObject_c" and saved_type == "Fillet")
HOLE = "moHoleWzd_c"
MIRRORS = {"moMirrorPattern_c", "moMirrorSolid_c"}
GUSSET = "moGusset_c"
THREAD = "moSweepThread_c"
PATTERNS = {"moLPattern_c": "linear", "moCirPattern_c": "circular", "moCurvePattern_c": "curve"}


def _straight_pattern_line(sk: Sketch):
    """The sole nonconstruction line of a straight pattern path."""
    if sk.dropped or sk.spatial_lines or sk.ellipses or sk.conics or sk.splines:
        return None
    curves = split_curve_ids(sk)
    if len(curves) != 1 or not curves[0].startswith("l"):
        return None
    a, c = sk.lines[int(curves[0][1:]) - 1]
    if a not in sk.points or c not in sk.points:
        return None
    p, q = sk.points[a], sk.points[c]
    length = math.dist(p, q)
    return (p, q) if math.isfinite(length) and length >= 1e-12 else None


def _circular_profile(kw: str, name: str) -> tuple[str, str] | None:
    """A circular sweep's only listed dimension is its diameter."""
    feature = re.search(r'<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>' % re.escape(html.escape(name)), kw, re.S)
    dim = re.fullmatch(r'\s*<Dimension Name="([^"]+)">([^<]*)</Dimension>\s*', feature.group(1), re.S) if feature else None
    shown = html.unescape(dim.group(2)) if dim else ""
    return (dim.group(1), shown[len("<MOD-DIAM>"):]) if shown.startswith("<MOD-DIAM>") else None


def _straight_pattern_path(b: bytes, start: int, end: int, feats: list) -> str | None:
    """The unique unused one-line sketch named by a curve profile reference."""
    found = []
    for f in feats:
        if f.kind != "sketch" or not f.sketch or f.sketch.used or not f.fid:
            continue
        if _straight_pattern_line(f.sketch) is None:
            continue
        # In the observed curve-profile record, the class tag is followed by
        # version 2, 39 zero bytes and the sketch ID. An ID elsewhere in the
        # feature can also name a source or a dimension and is not a path.
        fid = struct.pack("<I", f.fid)
        at = b.find(fid, start + 45, end)
        while at >= 0:
            tag = struct.unpack_from("<H", b, at - 45)[0]
            if tag & 0x8000 and tag != 0xffff and b[at - 43:at] == b"\x02\x00\x00\x00" + bytes(39):
                found.append(f.name)
                break
            at = b.find(fid, at + 1, end)
    return found[0] if len(found) == 1 else None


def straight_pattern_directions(sk: Sketch, choice=0) -> list:
    """A straight curve pattern's forward and reverse model-space directions."""
    line = _straight_pattern_line(sk)
    if line is None or not sk.planes:
        return []
    x, y, _n = sk.planes[min(choice, len(sk.planes) - 1)][0]
    p, q = line
    du, dv = q[0] - p[0], q[1] - p[1]
    length = math.hypot(du, dv)
    if length < 1e-12:
        return []
    du, dv = du / length, dv / length
    direction = [du * x[i] + dv * y[i] for i in range(3)]
    return [direction, [-v for v in direction]]


def _shown_as(text: str | None, mm: float) -> bool:
    """Whether KeyWords shows this length, in some unit and rounded as it shows it (or shows none)."""
    m = re.search(r"\d+(?:\.(\d+))?", html.unescape(text or ""))
    half = 0.5 * 10 ** -len(m.group(1) or "") if m else 0
    return not m or any(abs(mm / u - float(m.group())) <= half + 1e-9 for u in _UNITS)


def _fixed_pattern_dims(dims: dict) -> dict:
    """A linear pattern's FIX_n pair: spacing first, then instance count."""
    if len(dims) != 2:
        return {}
    fixed = []
    for name, value in dims.items():
        m = re.fullmatch(r"FIX_(\d+)", name)
        if not m or not re.fullmatch(r"\d+(?:\.\d+)?", value):
            return {}
        fixed.append((int(m.group(1)), value))
    fixed.sort(key=lambda x: x[0])
    if fixed[1][0] != fixed[0][0] + 1:
        return {}
    spacing, count = float(fixed[0][1]), float(fixed[1][1])
    if spacing <= 0 or count < 1 or not count.is_integer():
        return {}
    return {"D1": fixed[1][1], "D3": fixed[0][1]}


# a Hole Wizard hole's named parameters (SolidWorks' own names) -> what they are
_HOLE_PARAMS = {"Hole Dia.": "diameter", "Thru Hole Dia.": "diameter", "Tap Drill Dia.": "diameter",
                "Hole Depth": "depth", "Thru Hole Depth": "depth", "Tap Drill Depth": "depth",
                "C'Sink Dia.": "cs_diameter", "C'Sink Angle": "cs_angle", "C'Bore Dia.": "cb_diameter",
                "C'Bore Depth": "cb_depth", "Drill Angle": "tip_angle",
                "Near C'Sink Dia.": "cs_diameter", "Near C'Sink Angle": "cs_angle",
                "Thru Tap Drill Dia.": "diameter", "Thru Tap Drill Depth": "depth",
                # a tapped hole with no drill diameter of its own lists this (the hole as drilled)
                "Thread Major Dia.": "thread_major",
                # names some files use (older Hole Wizard data, Portuguese files' holes)
                "Diameter": "diameter", "Depth": "depth", "C-Bore Diameter": "cb_diameter", "C-Bore Depth": "cb_depth",
                "C-Sink Diameter": "cs_diameter", "C-Sink Angle": "cs_angle",
                "Bohrerdurchmesser": "diameter", "Bohrungstiefe": "depth",
                "Senkdurchmesser": "cs_diameter", "Senkwinkel": "cs_angle", "Spitzenwinkel": "tip_angle",
                # Polish
                "Średnica otworu gwintowanego na wylot": "diameter", "Głębokość otworu gwintowanego na wylot": "depth",
                # French
                "Diamètre du perçage": "diameter", "Diamètre du perçage jusqu'au prochain": "diameter",
                "Profondeur du perçage": "depth", "Profondeur du perçage jusqu'au prochain": "depth",
                "Diamètre du fraisage entrant": "cs_diameter", "Angle du fraisage entrant": "cs_angle",
                "Diamètre du lamage": "cb_diameter", "Profondeur du lamage": "cb_depth",
                "Angle de pointe": "tip_angle"}
CUT = "moICE_c"
IMPORTED = {"moBaseBody_c", "moRefSurface_c", "moMirrorStock_c", "moMBimport_c", "moSplitBody_c"}  # a body (or surface) imported, or a mirror of another part file: no tree here
# Named records that are not features: folders, parameters, dimensions, handles and helper data.
# Every other named record is a feature, so a feature of a kind not converted yet still keeps its
# place in the tree as TBD instead of being skipped.
NOT_FEATURES = {"moDetailCabinet_c", "moFavoriteHandle_c", "moCompRefPlane_c", "moPointBackedUpData_c",
                "moOriginProfileFeature_c", "moPLine_c", "moVertexRef_c", "moIntegerParameter_c",
                "moScalerParameter_c", "moFoldUpDownSketchFolder_c", "moDimTolerance_c", "moAttributeDef_c",
                "moAttribute_c"}


def is_feature_class(cls: str) -> bool:
    return not (cls in NOT_FEATURES or cls.startswith("pre") or cls.startswith("sg") or
                cls.endswith(("Folder_c", "Parameter_c", "Dim", "Dim_c", "Handle", "Handle_c", "Data_c",
                              "IdRep_c", "Options_c", "Region_c", "ValG", "ValG_c", "ValG2_c", "Radial_c",
                              "Chain_c", "Ref_c", "Ref_w", "Spec_c", "IdRepN_c")))   # (…Spec_c: an extrude's end conditions)


FEATURE_CLASSES = None  # see is_feature_class
FRONT = ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
# SolidWorks' Front, Top and Right planes as sketch frames (x, y, normal)
STANDARD_PLANES = (FRONT, ((1.0, 0.0, 0.0), (0.0, 0.0, -1.0), (0.0, 1.0, 0.0)),
                   ((0.0, 0.0, -1.0), (0.0, 1.0, 0.0), (1.0, 0.0, 0.0)))
TOL = 1e-9  # metres


@dataclass
class Sketch:
    name: str
    offset: int
    end: int = 0                                     # one past the sketch's records (its feature boundary)
    short_handles: bool = False                      # references of 8 bytes, not 12 (see sketchread._short_handles)
    points: dict = field(default_factory=dict)       # id -> (x, y) in metres, sketch plane
    point_order: list = field(default_factory=list)   # original record order, kept when contours remove points
    lines: list = field(default_factory=list)         # (point id, point id)
    spatial_lines: list = field(default_factory=list)  # (curve id, model-space start, end), metres
    spatial_points: list = field(default_factory=list)  # (point record position, model-space x, y, z), metres
    spatial_dims: list = field(default_factory=list)    # (name, value m, operands): see spatial.drawn_sketch
    construction: set = field(default_factory=set)    # indices into lines of construction lines
    arc_construction: set = field(default_factory=set)  # indices of arcs flagged by segment records
    construction_arcs: set = field(default_factory=set)    # indices into arcs retained as references
    construction_circles: set = field(default_factory=set) # indices into circles retained as references
    arc_starts: dict = field(default_factory=dict)    # arc index -> the end its record starts at, anticlockwise
    alt_centres: dict = field(default_factory=dict)   # arc index -> the other centre it may have (x, y)
    dropped: list = field(default_factory=list)       # curves left out (a line with one end read)
    fixed_points: set = field(default_factory=set)    # points of the model a 3D sketch's dimensions are taken from
    point_flags: dict = field(default_factory=dict)   # point id -> the byte after its header's `80 BF`
    placed_points: list = field(default_factory=list)  # ids of the free points the user placed (what a hole is drilled at)
    centre_of: dict = field(default_factory=dict)     # point id -> recorded count of curves centred there
    region: list = field(default_factory=list)        # (kind, curve id) the file's region names
    chain: list = field(default_factory=list)         # the segment numbers of the curves a chain record names, in order
    numbered: dict = field(default_factory=dict)      # segment number -> curve id, a profile's (see regions.numbered_curves)
    chain_curves: list = field(default_factory=list)  # those curves, for a sweep's path (see regions.chain_curves)
    arcs: list = field(default_factory=list)          # (start id, end id, centre id)
    splines: list = field(default_factory=list)       # ordered interpolating point ids
    spline_curves: list = field(default_factory=list)  # each spline's (degree, knots, poles) as stored, or None
    construction_splines: set = field(default_factory=set)  # indices into splines
    circles: list = field(default_factory=list)       # (centre id, radius m)
    twice_circles: set = field(default_factory=set)   # indices into circles stored twice with no face (see regions)
    circle_markers: set = field(default_factory=set)  # point records used to describe whole-circle radii
    ellipses: list = field(default_factory=list)      # (centre id, major-axis endpoint id, minor radius m)
    conics: list = field(default_factory=list)        # (start id, end id, apex id, rho)
    handle_shift: int = 0                             # offset in point-handle numbering
    planes: list = field(default_factory=list)        # candidates: ((x, y, normal), translation, how)
    problems: list = field(default_factory=list)
    texts: list = field(default_factory=list)  # lettering records and their saved contours
    curve_of: dict = field(default_factory=dict)      # (line/arc, file curve id) -> SolidCraft curve id
    dims: list = field(default_factory=list)          # (name, SolidWorks class, value m/rad, handles)
    dims_skipped: list = field(default_factory=list)  # dimensions not written (meaning not decoded)
    relations: list = field(default_factory=list)     # (type, entity groups) as stored
    relations_skipped: int = 0                        # relations not written
    relations_written: int = 0                        # relations written as constraints
    raw_point_ids: list = field(default_factory=list)  # point id at each point-record position
    srec_geom: dict = field(default_factory=dict)      # (kind, curve-record id) -> (pa, pc)
    record_lines: list = field(default_factory=list)   # (pa, pc, on a model edge, construction) or None at each curve-record position
    record_circles: list = field(default_factory=list)  # (centre, point on it, on a model edge) or None at each circle or arc record's place
    measured: dict = field(default_factory=dict)       # name -> (class, handles) by record positions, where exact
    counts: dict = field(default_factory=dict)         # name -> whole number its parameter record holds (copies in a pattern)
    patterns: list = field(default_factory=list)       # SolidCraft sketch patterns written
    outside_points: set = field(default_factory=set)   # ends of model edges its dimensions measure from
    unattached: set = field(default_factory=set)       # points whose record refers to nothing outside the sketch
    srec_of: dict = field(default_factory=dict)        # (kind, curve-record id) -> emitted curve id
    origin_external: bool = False                   # an external Point1@Origin declaration is present
    diameter_names: set = field(default_factory=set)  # dimension names shown with MOD-DIAM
    shown: dict = field(default_factory=dict)          # what SolidWorks shows for each dimension (KeyWords)
    shown_unit: float | None = None                    # the unit it shows lengths in, as mm
    params: list = field(default_factory=list)        # model parameters its dimensions drive
    offsets: list = field(default_factory=list)       # offset loops: {loop, sources, param, value} (SolidCraft ids)
    used: bool = False                                # a later feature has taken its plane reference
    choice: int = 0                                   # which candidate plane the design uses

    def ensure_implicit_origin(self) -> None:
        uses_origin = any(0 in line for line in self.lines) or any(0 in arc for arc in self.arcs) or any(c == 0 for c, _ in self.circles) or any(0 in s for s in self.splines)
        if uses_origin and 0 not in self.points:
            if not self.point_order:
                self.point_order = list(self.points)
            self.points[0] = (0.0, 0.0)

    kept_plane: tuple | None = None                    # the sketch's own stored transform

    def add_plane(self, plane, how: str, first: bool = False) -> None:
        if isinstance(plane, list):   # candidates (a face whose axes aren't stored)
            for one in (reversed(plane) if first else plane):
                self.add_plane(one, how, first)
            return
        same = lambda p: all(abs(a - c) < 1e-9 for u, v in zip(p[0], plane[0]) for a, c in zip(u, v)) and \
            all(abs(a - c) < 1e-9 for a, c in zip(p[1], plane[1]))
        if any(same(p) for p in self.planes):
            return
        item = (plane[0], plane[1], how)
        self.planes.insert(0, item) if first else self.planes.append(item)

    @property
    def plane(self):
        return (self.planes[self.choice][0], self.planes[self.choice][1]) if self.planes else None

    @property
    def plane_how(self) -> str:
        return self.planes[self.choice][2] if self.planes else "no plane reference found"


@dataclass
class Feature:
    kind: str           # sketch / boss / cut / import (a body imported into SolidWorks) / tbd
    name: str
    offset: int
    cls: str
    sketch: Sketch | None = None
    depth_mm: float | None = None
    profile: str | None = None   # name of the sketch an extrude uses
    selected_loops: list | None = None  # contours this feature uses, confirmed by its saved faces
    regions: list | None = None  # the parts of its sketch the record says it takes (see regions.read)
    edge_regions: tuple | None = None   # (sketch, regions) where some curves (`?n`) are edges of the body (`edge_regions`)
    regions_unread: str = ""     # why a choice of regions in its record could not be used
    split_chain: bool = False  # an explicitly referenced open sketch chain is the split tool
    reason: str = ""
    frame: tuple | None = None   # a plane feature's placement
    bbox_center_mm: tuple | None = None  # recorded feature bounding-box center in model millimetres
    through_all: bool = False    # an extrude with no distance in the file
    mid_plane: bool = False      # end type 6: the depth is the total distance about the sketch plane
    end_type: int | None = None  # moEndSpec_c type, when read
    end_plane: tuple | None = None  # named reference plane frame
    end_point: tuple | None = None  # sketch feature id and local point id
    end_face: tuple | None = None  # face kind, feature id and entity number
    both_ways: bool = False      # opposing depth echoes with no end spec or a blind end spec
    depth_sides_mm: list = field(default_factory=list)  # a both-ways extrude's sides: [(name, sign, mm)]
    draft_deg_sides: tuple = ()  # an extrude's draft angles: its first direction's, then its second's (None: straight)
    angle_deg: float = 360.0     # a revolve's angle
    fid: int = 0                 # SolidWorks' id of the feature (what face references name)
    hidden: bool = False         # hidden in every display state SolidWorks saved
    radius_mm: float | None = None   # a fillet's radius, a chamfer's distance
    full_round: bool = False         # a fillet that replaces the face between its two edges; it has no size
    variable_radii_mm: list = field(default_factory=list)  # named radii of a variable fillet
    variable_edge_ids: list = field(default_factory=list)  # its own face number per decoded edge
    variable_radius_points: list = field(default_factory=list)  # named radius points, in metres
    variable_edge_controls: list = field(default_factory=list)  # face id and ordered radius/center pairs
    chamfer_deg: float | None = None  # a chamfer's angle (None: its second distance is chamfer_mm2)
    chamfer_mm2: float | None = None
    chamfer_dim2: str = "D3"        # the second distance's dimension
    hole: dict = field(default_factory=dict)  # a hole's sizes (mm, degrees) by SolidCraft's names
    points3d: list = field(default_factory=list)  # a hole's placement points (metres) where they aren't on one plane
    rib_walls: list = field(default_factory=list)  # a rib drawn as separate lines, one wall each: their ids
    combine: str | None = None                     # a combine's operation, "join" or "cut"
    combine_bodies: list = field(default_factory=list)  # the source's numbers of the bodies it takes, the main one first
    placed3d: object = None                          # a hole's 3D placement sketch where the plane of its points isn't read
    hole_axes: list = field(default_factory=list)  # for each placement point, its hole's axis in the solid, oriented into the material
    alt_kind: str | None = None  # an extrude whose name says the other kind (boss / cut): tried too
    own_body: bool = False       # a boss that doesn't join the bodies it touches
    scope: list = field(default_factory=list)  # a cut limited to some bodies: per body, the feature whose face names it
    from_face: bool = False      # an extrude of a sketch with no curves of its own: a face of the body's outline
    mirror_face: tuple | None = None  # a mirror's face: (side|end, feature id, entity|0/1)
    mirror_planes: list = field(default_factory=list)  # planes its record names: frames
    thread: dict = field(default_factory=dict)  # a thread's diameter, pitch, length (mm)
    pattern: dict = field(default_factory=dict)  # a pattern's kind, counts, spacings (mm) or angle (deg)
    sources: list = field(default_factory=list)  # features copied by a mirror or pattern
    rib: dict = field(default_factory=dict)  # a rib's "sides": the two ends of its thickness in the model (mm)
    rib_unnamed: bool = False    # a rib whose record names no sketch read: it takes the one before it
    thin_mm: float | None = None  # a thin extrude's wall thickness
    alt_thin_mm: float | None = None  # alternative sheet thickness from a body rule
    k_factor: float | None = None  # sheet-metal bend K-factor
    rips: list = field(default_factory=list)  # sketches defining a sheet conversion's rips
    bends_unread: bool = False  # a sheet conversion's bend references were incomplete
    dome_mm: float | None = None  # a dome's height
    path: str | None = None       # a sweep's path sketch (its profile sketch is `profile`)
    sections: list = field(default_factory=list)  # a loft's profile sketches, in the order it goes through them
    guides: list = field(default_factory=list)    # the sketches a loft's guide curves are drawn in
    helix: tuple | None = None    # a helical sweep's pitch (mm) and turns
    circle_mm: float | None = None  # a circular sweep's diameter, without a profile sketch
    circle_dim: str | None = None  # the source diameter dimension
    scale: tuple | None = None    # a scale's factors (x, y, z)
    translate: tuple | None = None  # a body move's translation (mm)
    rotation: tuple | None = None   # a body move's rotation rows (9 values)
    import_body: bytes | None = field(default=None, repr=False, compare=False)  # an import's body as imported
    import_step: str | None = field(default=None, repr=False, compare=False)    # … as STEP (made when written)
    sheets: list = field(default_factory=list, repr=False, compare=False)  # a surface cut's: (sheet STEP, a point on it mm) per patch
    edges: list = field(default_factory=list)  # a fillet's edges: (face, face), face = (side|end, feature id, entity|0/1)
    edge_ends: list = field(default_factory=list)  # for each edge, the two faces at its ends (they border its faces)
    edge_alternatives: list = field(default_factory=list)  # other explicitly grouped selections
    edge_lines: list = field(default_factory=list)  # for each edge, the line its two flat faces meet on (mm), from the face tags
    round_axes: list = field(default_factory=list)  # a fillet's (chamfer's) own faces in the part's solid, where all are cylinders (cones): [point, axis, radius], mm
    own_faces: list = field(default_factory=list)  # a chamfer's own flat faces in the part's solid: (point, normal, vertices), mm
    own_cones: list = field(default_factory=list)  # likewise its own cones: (point on the axis, axis, radius there, sine of the half angle), mm
    draft_deg: float | None = None   # a draft's angle
    draft_faces: list = field(default_factory=list)  # faces after the neutral face in the record
    draft_selection: tuple | None = None  # side source id, side count, neutral source id
    draft_record: tuple | None = None  # face points mm, neutral origin mm, pull, face source ids
    move_selection: tuple = ()      # (source feature id, face number, is end) per selected face
    move_mm: float | None = None     # a move face's distance
    move_translation: bool = False  # a recorded line-directed translation
    final_planes: list = field(default_factory=list, repr=False)  # a draft's / move face's: the part's own flat faces, [(normal, point mm)]
    rule: dict | None = None  # sheet thickness and bend radius in mm, and unitless k-factor


# --- the stream ------------------------------------------------------------------------------
def _data_start(b: bytes, r: archive.Record) -> int:
    return r.offset + (6 + struct.unpack_from("<H", b, r.offset + 4)[0] if r.new_class else 2)


def _bbox_center_mm(b, records, offsets, start, end):
    """Read a feature's recorded bounding-box center in model millimetres."""
    from bisect import bisect_left
    result = None
    for i in range(bisect_left(offsets, start), bisect_left(offsets, end)):
        r = records[i]
        if r.cls != "moBBoxCenterData_c":
            continue
        p = _data_start(b, r)
        if p + 28 > min(end, len(b)) or struct.unpack_from("<I", b, p)[0] != 1:
            return None
        center = tuple(x * 1000. for x in struct.unpack_from("<3d", b, p + 4))
        if not all(math.isfinite(x) for x in center):
            return None
        if result is not None and any(abs(a - c) > 1e-6 for a, c in zip(result, center)):
            return None
        result = center
    return result


def _split_profile(b: bytes, recs: list, k: int, end: int, features: list) -> tuple[bool, str | None]:
    """Resolve an explicitly recorded split profile within the feature's own records.

    The checked profile wrapper has a class tag, a marker and a feature id.
    Unknown layouts and conflicting records stay unresolved.
    """
    if k is None:
        return False, None
    present = False
    refs = []
    for r in recs[k + 1:]:
        if r.offset >= end:
            break
        if r.cls != "moCompProfile_c":
            continue
        present = True
        p = _data_start(b, r)
        if p + 4 > end:
            return True, None
        if not (b[p + 1] & 0x80 and b[p + 2:p + 4] == b"\x02\x00"):
            return True, None
        if p + 89 > end:
            return True, None
        marker, fid = struct.unpack_from("<II", b, p + 81)
        if marker != 18000 or not fid:
            return True, None
        refs.append(fid)
    if not present:
        return False, None
    if len(set(refs)) != 1:
        return True, None
    matches = [f for f in features if f.kind == "sketch" and f.fid == refs[0]
               and f.sketch and split_curve_ids(f.sketch)]
    return True, matches[0].name if len(matches) == 1 else None


def split_curve_ids(sk: Sketch) -> list[str]:
    """Sketch curves that SolidCraft can use individually as split tools."""
    return ([f"l{i + 1}" for i in range(len(sk.lines)) if i not in sk.construction] +
            [f"a{i + 1}" for i in range(len(sk.arcs)) if i not in sk.construction_arcs and i not in sk.arc_construction] +
            [f"c{i + 1}" for i in range(len(sk.circles)) if i not in sk.construction_circles])


def _single_split_curve(sk: Sketch) -> bool:
    return (len(split_curve_ids(sk)) == 1 and not sk.spatial_lines and not sk.ellipses and not sk.conics and not sk.splines
            and not sk.dropped and not sk.region and not sk.chain)


def split_curve_chain(sk: Sketch) -> list[str]:
    """Return one open, non-self-intersecting chain of the sketch's straight lines.

    The tool must include every nonconstruction curve. Ambiguous endpoints, branches,
    closed loops, missing geometry and crossings are left unresolved.
    """
    if (sk.dropped or sk.region or sk.chain or sk.spatial_lines or sk.ellipses or sk.conics or sk.splines
            or any(i not in sk.construction_arcs and i not in sk.arc_construction for i in range(len(sk.arcs)))
            or any(i not in sk.construction_circles for i in range(len(sk.circles)))):
        return []
    lines = [(i, a, b) for i, (a, b) in enumerate(sk.lines) if i not in sk.construction]
    if not 2 <= len(lines) <= 512:
        return []
    eps = 1e-9
    pts = []
    for _i, a, b in lines:
        if a not in sk.points or b not in sk.points:
            return []
        p, q = sk.points[a], sk.points[b]
        if not all(math.isfinite(v) for v in (*p, *q)) or math.dist(p, q) <= eps:
            return []
        pts.extend((p, q))
    near = [[j for j, q in enumerate(pts) if math.dist(p, q) <= eps] for p in pts]
    if any(len(n) not in (1, 2) or any(near[j] != n for j in n) for n in near):
        return []
    ends = [i for i, n in enumerate(near) if len(n) == 1]
    if len(ends) != 2:
        return []
    used, order, at = set(), [], ends[0]
    while True:
        line = at // 2
        if line in used:
            return []
        used.add(line)
        order.append(line)
        other = at ^ 1
        if len(near[other]) == 1:
            break
        at = next(j for j in near[other] if j != other)
    if len(used) != len(lines):
        return []

    def on_segment(p, a, b):
        dx, dy = b[0] - a[0], b[1] - a[1]
        length = math.hypot(dx, dy)
        cross = dx * (p[1] - a[1]) - dy * (p[0] - a[0])
        along = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length
        return abs(cross) <= eps * length and -eps <= along <= length + eps

    def side(p, a, b):
        dx, dy = b[0] - a[0], b[1] - a[1]
        v = (dx * (p[1] - a[1]) - dy * (p[0] - a[0])) / math.hypot(dx, dy)
        return 1 if v > eps else -1 if v < -eps else 0

    for i in range(len(lines)):
        a, b = pts[2*i:2*i+2]
        for j in range(i + 1, len(lines)):
            c, d = pts[2*j:2*j+2]
            shared = any(k in near[l] for l in (2*i, 2*i+1) for k in (2*j, 2*j+1))
            if shared:
                # Adjacent segments may meet at their endpoint without overlapping.
                if any(on_segment(p, c, d) and math.dist(p, c) > eps and math.dist(p, d) > eps for p in (a, b)):
                    return []
                if any(on_segment(p, a, b) and math.dist(p, a) > eps and math.dist(p, b) > eps for p in (c, d)):
                    return []
            elif (side(a, c, d) * side(b, c, d) < 0 and side(c, a, b) * side(d, a, b) < 0
                  or any(on_segment(p, c, d) for p in (a, b))
                  or any(on_segment(p, a, b) for p in (c, d))):
                return []
    return [f"l{lines[i][0] + 1}" for i in order]


def _split_whole_profile(recs, k, end):
    """A general-curve wrapper directly containing a single profile reference."""
    if k is None:
        return False
    records = [r for r in takewhile(lambda r: r.offset < end, recs[k + 1:]) if not r.cls.startswith("pre")]
    profiles = [i for i, r in enumerate(records) if r.cls == "moCompProfile_c"]
    if (len(profiles) != 1 or profiles[0] == 0 or records[profiles[0] - 1].cls != "moGeneralCurveRef_w"
            or sum(r.cls == "moGeneralCurveRef_w" for r in records) != 1):
        return False
    return not any(r.cls.endswith(("Ref_w", "Ref_c")) and r.cls != "moGeneralCurveRef_w" for r in records)


def _split_face_ref(b: bytes, recs: list, k: int | None, end: int, features: list) -> tuple[bool, tuple | None]:
    """Read the selected face at the start of each split face wrapper."""
    if k is None:
        return False, None
    present, refs = False, []
    for r in recs[k + 1:]:
        if r.offset >= end:
            break
        if r.cls != "moSingleFaceRef_w":
            continue
        present = True
        p = _data_start(b, r)
        found = None
        for m in _FACE_REF.finditer(b, p, min(end, p + 256)):
            fid, v, nxt = (struct.unpack("<I", m.group(i))[0] for i in (3, 4, 5))
            if not fid or v >= 65536:
                continue
            matches = [f for f in features if f.fid == fid and f.kind not in ("sketch", "tbd", "absorbed")]
            if len(matches) != 1:
                return True, None
            found = ("end" if v in (0, 1) and (nxt < 16 or nxt == 100000) else "side", fid, v)
            break
        if found is None:
            return True, None
        refs.append(found)
    return (True, refs[0]) if present and len(set(refs)) == 1 else (present, None)


def _name(b: bytes, r: archive.Record, listed=()) -> str | None:
    """The name of a feature record: its node tag, then `FF FE FF`, u8 length, UTF-16.
    `listed`: the feature names KeyWords gives, which may hold a slash (`1/4 (0.25) Hole1`)."""
    s = _data_start(b, r)
    # (the node tag's high byte is 0x81 and up where class numbers run past 255)
    if s + 5 >= len(b) or not b[s + 1] & 0x80 or b[s + 2:s + 5] != b"\xff\xfe\xff":
        return None
    n = b[s + 5]
    if not n:
        return None
    name = b[s + 6:s + 6 + 2 * n].decode("utf-16le", "replace")
    # External references store a path in the name field. It cannot name a feature, unless
    # KeyWords lists a feature by exactly that name (a fractional-inch hole).
    return None if ("/" in name or "\\" in name) and name not in listed else name


def _triads(b: bytes, start: int, end: int):
    """Offsets of 9 doubles forming 3 orthonormal axes (a rotation)."""
    for i in range(start, min(end, len(b) - 96)):
        v = struct.unpack_from("<9d", b, i)
        if not all(abs(x) <= 1.0000001 for x in v):
            continue
        r = (v[0:3], v[3:6], v[6:9])
        if all(abs(sum(c * c for c in a) - 1) < 1e-9 for a in r) and all(
                abs(sum(p * q for p, q in zip(r[a], r[c]))) < 1e-9 for a, c in ((0, 1), (0, 2), (1, 2))):
            yield i


# --- the tree ---------------------------------------------------------------------------------
def _extrude_drafts(dims: dict, b: bytes, lo: int, hi: int) -> tuple:
    """The draft angles KeyWords lists for an extrude, in degrees: D3 its first direction's, D4 its
    second's (None for a straight side); () where it has none. Which way the walls lean is not
    read: the rebuild check tries both."""
    out = []
    records = None
    for k in ("D3", "D4"):
        t = html.unescape(dims.get(k) or "")
        v = None
        if "\u00b0" in t:
            shown = re.search(r"-?\d+(?:\.(\d+))?", t)
            if shown:
                if records is None:
                    records = _parameter_records(b, lo, hi)
                value, decimals = float(shown.group()), len(shown.group(1) or "")
                for pos, name in records:
                    raw = _param_value(b, pos) if name == k else None
                    if raw is not None and 0 < raw < math.pi:
                        angle = math.degrees(raw)
                        if abs(angle - value) <= 0.5 * 10 ** -decimals + 1e-9:
                            v = angle
                            break
            if v is None:
                v = _kw_angle(t, b, lo, hi)
        out.append(v if v is not None and 0 < v < 89 else None)
    return tuple(out) if any(out) else ()


def _depth_sides(b: bytes, recs: list, k: int, end: int) -> list:
    """The sides of a two-direction extrude, read from its length parameters: each record of
    feature-depth size keeps its depth twice - unsigned where _param_value reads it, and signed in
    the band of bytes after it. Two distinct names whose signed echoes oppose are the both-ways signal: the file
    stores one direction per record, with that direction's depth. Value equality is not the rule -
    equal depths can occur for unrelated parameters (a thin extrude's D5 wall can equal its D1 depth, and a
    sketch's own dimensions carry signed copies in the same band) - and the small integer sitting
    at the band's start is the record's own number, not a side marker. Returns [(name, sign, mm)];
    [] when the feature is one-directional or the echoes do not oppose."""
    sides: dict = {}
    for j in range(k + 1, len(recs)):
        r = recs[j]
        if r.offset >= end:
            break
        if r.cls != "moLengthParameter_c":
            continue
        s = _data_start(b, r)
        nxt = j + 1
        while nxt < len(recs) and recs[nxt].offset <= s:
            nxt += 1
        blob_end = min(recs[nxt].offset if nxt < len(recs) else len(b), len(b))
        if blob_end - s < 500:      # a sketch's dimension records are far smaller than a depth's
            continue
        nm = _name(b, r)
        v = _param_value(b, s)
        if not nm or v is None or not 1e-7 < abs(v) < 100:
            continue
        sign = 0
        for i in range(s + 64, min(s + 112, blob_end - 8)):
            d = struct.unpack_from("<d", b, i)[0]
            if d and abs(abs(d) - abs(v)) <= 1e-9 * abs(v):
                sign = 1 if d > 0 else -1
                break
        if sign:
            sides.setdefault(nm, (sign, abs(v) * 1000.0))
    if len(sides) < 2:
        return []
    if len({sg for sg, _ in sides.values()}) != 2:   # both directions must be present
        return []
    return [(nm, sg, mm) for nm, (sg, mm) in sides.items()]


def _draft_faces(b: bytes, recs: list, k: int | None, end: int, tags: dict, fids: set, own: int) -> list:
    """Read the neutral face and the faces after it, omitting nested references."""
    if k is None:
        return []
    refs = {"moFaceRef_c", "moFromSktEntSurfIdRep_c", "moEndFaceSurfIdRep_c", "moFR_c"}
    faces = []
    for j in range(k + 1, len(recs)):
        r = recs[j]
        if r.offset >= end:
            break
        if r.cls != "moFaceRef_c" or recs[j - 1].cls in refs:
            continue
        m = _FACE_REF.search(b, r.offset, end)
        if not m:
            continue
        tag = struct.unpack("<H", m[1])[0]
        fid, value = struct.unpack("<I", m[3])[0], struct.unpack("<I", m[4])[0]
        if fid in fids and fid != own:
            faces.append(("end" if tags.get(tag) == "moEndFaceSurfIdRep_c" else "side", fid, value))
    return faces


def _chamfer_second(b: bytes, recs: list, start: int, end: int) -> tuple:
    """A chamfer's size beside its distance D1: (its angle D2, None, "angle") or (None, its second
    distance, that one's dimension: D3, or D2). 45 degrees where it has neither."""
    def value(dim):
        j = b.find(b"\xff\xfe\xff\x02D\x00" + dim + b"\x00", start, end)
        return (j, _param_value(b, j)) if j >= 0 else (j, None)
    at, second = value(b"2")
    owner = [x for x in recs if x.offset <= at][-1:] if at >= 0 else []
    if second is not None and ((owner and owner[0].cls == "moAngleParameter_c") or 0.1 < second < math.pi):
        return round(math.degrees(second), 6), None, "angle"
    for distance, dim in ((second, "D2"), (value(b"3")[1], "D3")):
        if distance is not None and 1e-7 < distance < 10:
            return None, distance * 1000, dim
    return 45.0, None, "D3"


def _finish_round(f, rad, sheet, dim_named):
    """Classify a round only when its size and edge evidence are sufficient."""
    if dim_named and not f.edges:
        f.kind = "absorbed"
        f.reason = "a dimension's record, not a feature (KeyWords doesn't list it)"
    elif f.full_round:
        return
    elif rad is not None and 1e-7 < rad < 10 and f.edges:
        f.radius_mm = rad * 1000
    elif rad is not None and 1e-7 < rad < 10 and sheet and f.kind == "fillet":
        f.kind, f.radius_mm = "sheetcorner", rad * 1000
    else:
        f.reason, f.kind = f"{f.kind}'s size or edges not read", "tbd"


def _standalone_import(feats):
    """An unnamed partition can represent only a single, unmodified import."""
    if any(f.kind not in ("import", "sketch", "plane", "absorbed") for f in feats):
        return None
    imports = [f for f in feats if f.kind == "import"]
    return imports[0] if len(imports) == 1 and not imports[0].import_body else None


def _rotation_planes(sketch) -> None:
    """Retain alternative interpretations of recorded rigid transforms for verification."""
    from .planes import inverse_rotation_origin
    recorded = list(sketch.planes)
    for (x, y, n), t, how in recorded:
        if "rotation" in how:
            rows = (tuple(x), tuple(y), tuple(n))
            tr = tuple(tuple(rows[j][i] for j in range(3)) for i in range(3))
            sketch.add_plane((tr, t), how + " (transposed)")
    for frame, t, how in recorded:
        if "rotation" not in how or not any(abs(v) > 1e-12 for v in t):
            continue
        inv = inverse_rotation_origin(frame, t)
        tr = tuple(tuple(frame[j][i] for j in range(3)) for i in range(3))
        sketch.add_plane((frame, inv), how + " (inverse translation)")
        sketch.add_plane((tr, inv), how + " (transposed, inverse translation)")


def _placement_rotation_first(sketch) -> None:
    """Try first the plane a hole's placement sketch records as a transform into its own axes.

    A plane reference can hold the plane as a rotation and a translation expressed in the
    plane's axes: the axes are then the rotation's columns, the origin the translation taken
    back through it. Without a translation, or where a named plane settled the frame, the
    order stays."""
    from .planes import inverse_rotation_origin
    if not sketch.planes:
        return
    frame, t, how = sketch.planes[0]
    if "rotation in" not in how or not how.endswith("plane reference") or not any(abs(v) > 1e-12 for v in t) \
            or any(h == how for _f, _t, h in sketch.planes[1:]):
        return
    want = (*zip(*frame), inverse_rotation_origin(frame, t))
    for i, (axes, origin, _how) in enumerate(sketch.planes):
        if all(math.dist(a, b) < 1e-9 for a, b in zip((*axes, origin), want)):
            sketch.planes.insert(0, sketch.planes.pop(i))
            return


def _holes_numbered_as_threads(named: list, kw: str) -> list:
    """A record that is a cosmetic thread by its class number alone, corrected to a Hole Wizard
    hole where KeyWords lists that name as one and a sketch follows it. The numbering can drift.
    A hole's named sizes prove nothing here: the thread of a tapped hole carries them too."""
    listed = {name for element, name, _type in _kw_features(kw) if element == "HoleWizard"}
    sketches = (SKETCH, "mo3DProfileFeature_c")
    out = []
    for n, (k, r, nm) in enumerate(named):
        if r.cls == "moCosmeticThread_c" and not r.new_class and n + 1 < len(named) and named[n + 1][1].cls in sketches:
            if nm in listed:
                r = replace(r, cls=HOLE)
        out.append((k, r, nm))
    return out


def read(sw) -> list[Feature] | None:
    """The part's features in order, or None when the stream can't be numbered yet (files saved
    before 2015 carry on the numbering from another section; not settled).
    
    LOOP PREVENTION: Stops after MAX_FEATURE_ITERATIONS passes over `named` without adding
    features, to avoid infinite loops on corrupted or unnumbered streams. Also caps recursion
    depth to MAX_RECURSION_DEPTH to prevent stack overflows."""
    stream = feature_stream(sw)
    b = sw.streams.get(stream) if stream else None
    if not b:
        return None
    start = archive.start_number(b)
    old_file = start is None
    outside = None
    if start is None:
        # files saved before 2015 carry on Contents/Config-0's numbering
        main = sw.streams.get(stream.replace("-ResolvedFeatures", ""))
        if main:
            outside = set(archive.class_numbers(archive.records(main, 0)).values())
        start = archive.old_start_number(b, outside)
        if start is None:
            return None
    kw = sw.xml("swXmlContents/KeyWords") or ""
    # Named feature types can identify a class even where its numeric tag has drifted.
    record_types = {html.unescape(n): html.unescape(t) for n, t in
                    re.findall(r'<Feature id="\d+" Name="([^"]*)" Type="([^"]*)"', kw)}
    recs = archive.records(b, start, outside, resync=True, types=record_types)
    # LOOP PREVENTION: stop if no features are found after multiple passes
    _max_feature_iterations = 2000
    _feature_iteration = 0
    _max_recursion_depth = 1000
    _recursion_depth = 0
    # each sketch's current dimension names and shown values, from KeyWords (stale records aren't listed)
    kw_shown = _kw_sketch_dimensions(kw)
    kw_feature_types = {name: kind for _element, name, kind in _kw_features(kw) if kind}
    kw_feature_names = {html.unescape(m.group(1)) for m in re.finditer(r'<Feature id="\d+" Name="([^"]*)"', kw)}
    kw_listed = {name for _element, name, _kind in _kw_features(kw)}   # extrudes and holes too
    walled = walled_extrudes(kw)
    kw_dims = {name: {nm for nm, _text in dims} for name, dims in kw_shown.items()}
    kw_sketches = {html.unescape(m.group(1)) for m in re.finditer(r'<Sketch id="\d+" Name="([^"]*)"', kw)}
    tags = _class_tags(recs)
    by_id, by_off = _plane_frames(b, recs)
    named = []
    origin_seen = False
    for k, r in enumerate(recs):
        if r.cls == "moOriginProfileFeature_c":
            origin_seen = True   # the three standard planes come before it; planes after it are features
        if not is_feature_class(r.cls) or (r.cls == "moRefPlane_c" and not origin_seen):
            continue
        nm = _name(b, r, kw_listed)
        if nm:
            # A dimension's object can carry a feature class after the count drifts.
            # Keep dimension-shaped names only when KeyWords actually lists a feature of that name.
            if kw and re.fullmatch(r"D\d+", nm) and nm not in kw_feature_names:
                continue
            named.append((k, r, nm))
    named = _holes_numbered_as_threads(_recover(b, named, kw), kw)
    # A sketch's feature id must not be mistaken for a named reference plane.
    for _k, record, _nm in named:
        if record.cls == SKETCH:
            by_id.pop(_fid(b, record), None)
    # Shape-only plane recovery also sees sketch name tails. A sketch id cannot
    # identify a reference plane. Leave its own embedded rotation available.
    for _k, record, _nm in named:
        if record.cls == SKETCH:
            by_id.pop(_fid(b, record), None)
    # handle tags the numbering doesn't give, learned sketch by sketch (seeded from the whole file)
    learned: dict = _handle_tags_file(b, tags, recs)
    roles_3d: dict = {}  # what the 3D sketches' handle tags name, learned the same way
    local = None         # the local bodies (an import's own), read when an import needs them
    out: list[Feature] = []
    edge_tags: list = []   # each fillet and chamfer with its face references as read
    last_sketch = None
    unit: list = [None]  # the unit KeyWords shows lengths in (as mm), once a value has shown it
    fids = {_fid(b, r) for _k, r, _nm in named}
    rec_offsets = [x.offset for x in recs]
    # the rounds of an old file, which names a face by number once it has been written
    starts = [r.offset for _k, r, _nm in named] + [len(b)]
    old_edges = written_faces.edges(b, [(r.offset, starts[n + 1]) for n, (_k, r, nm) in enumerate(named)
                                        if r.cls == CHAMFER or r.cls != "VarFillet_c"
                                        and _is_fillet_class(r.cls, kw_feature_types.get(nm))], fids, tags,
                                    lambda: archive.records(b, start, outside))
    shown_unit = _shown_unit(b, [(r.offset, starts[n + 1], kw_shown.get(nm, [])) for n, (_k, r, nm) in enumerate(named) if r.cls == SKETCH])
    for n, (k, r, nm) in enumerate(named):
        # LOOP PREVENTION: stop after MAX_FEATURE_ITERATIONS if no features are being added
        _feature_iteration += 1
        if _feature_iteration > _max_feature_iterations:
            import sys
            sys.stderr.write(f"{sw.name}: read() stopped after {len(out)} features (max {len(named)}) to prevent infinite loop\n")
            break
        if r.cls == SKETCH:
            # A bitmap can precede the sketch's own curve records.
            end = next((x[1].offset for x in named[n + 1:] if x[1].cls != "moSketchBitmap_c"), len(b))
        else:
            end = named[n + 1][1].offset if n + 1 < len(named) else len(b)
        # a 3D sketch whose class tag isn't recognised, found by name (KeyWords lists it as any
        # other sketch): its own point records say which it is
        found_3d = r.cls == SKETCH and k is None and is_spatial(b, r.offset, end)
        if k is None and r.cls not in (FILLET, CHAMFER):
            # found by name (KeyWords), not by its record: the records nearby stand in for it
            import bisect
            k = max(0, bisect.bisect_right(rec_offsets, r.offset) - 1)
        if not r.cls:
            f = Feature("tbd", nm, r.offset, r.cls, reason="extrusion kind not read")
        elif r.cls == SKETCH and not found_3d:
            sk = Sketch(nm, r.offset, end)
            sk.diameter_names = {name for name, text in kw_shown.get(nm, []) if "MOD-DIAM" in text.upper()}
            sk.shown, sk.shown_unit = dict(kw_shown.get(nm, [])), shown_unit
            _read_sketch(b, tags, sk, r.offset, end, learned, old=old_file)
            if nm in kw_sketches:
                keep = kw_dims.get(nm, set())
                sk.dims = [d for d in sk.dims if d[0] in keep]
            _recover_radius_dimensions(b, tags, sk, kw, kw_shown.get(nm, []))
            pl, how = _sketch_plane(b, recs, k, by_id, by_off)
            # the sketch right after a Hole Wizard hole is its placement sketch
            placement = bool(out) and out[-1].cls == HOLE
            if pl:
                sk.add_plane(pl, how)
            else:
                prev = named[n - 1][1].offset if n else 0
                refs = _plane_refs(b, recs, prev, r.offset)
                if refs:
                    pl, how = _plane_from_ref(b, recs, refs[-1], by_id, by_off)
                    if pl:
                        sk.add_plane(pl, "plane reference before it: " + how)
                        # some files write a sketch's plane reference after it, among its own
                        # records (the one before is then another's): tried too
                        pl2, how2 = _plane_inside(b, recs, r.offset, end, by_id, by_off, placement)
                        for one in (pl2 if isinstance(pl2, list) else [pl2] if pl2 else []):
                            sk.add_plane(one, "plane reference after it: " + how2)
            if not sk.planes:
                pl, how = _plane_inside(b, recs, r.offset, end, by_id, by_off, placement)
                for one in (pl if isinstance(pl, list) else [pl] if pl else []):
                    sk.add_plane(one, how)
            # References to external components can precede a second plane frame.
            m = n + 1
            while m < len(named) and named[m][1].cls.startswith("moExt"):
                m += 1
            if m > n + 1:
                hi = named[m][1].offset if m < len(named) else len(b)
                for ref in _plane_refs(b, recs, end, hi):
                    got = _plane_record(b, ref.offset, ref.new_class)
                    if not got:
                        continue
                    t = next(_triads(b, got[1], got[1] + 200), None)
                    if t is None or t + 96 > len(b):
                        continue
                    v = struct.unpack_from("<12d", b, t)
                    rows = (v[0:3], v[3:6], v[6:9])
                    cols = tuple(tuple(rows[j][i] for j in range(3)) for i in range(3))
                    sk.add_plane((cols, v[9:12]), "plane reference after its outside references (its axes as columns)")
                    sk.add_plane((rows, v[9:12]), "plane reference after its outside references")
            f = Feature("sketch", nm, r.offset, r.cls, sketch=sk)
            if _is_flat_pattern_sketch(out):
                f.kind, f.reason = "absorbed", "the flat pattern's sketch: no solid"
            else:
                last_sketch = f
            if not unit[0]:
                unit[0] = _sketch_unit(kw, sk)
        elif r.cls in ("moBossThin_c", "moCutThin_c", "moExtruThin_c"):
            # a thin extrude: KeyWords' D1 its depth, D5 its wall's thickness
            f = Feature("cut" if r.cls == "moCutThin_c" else "boss", nm, r.offset, r.cls,
                        profile=last_sketch.name if last_sketch else None)
            m = re.search(r'<(\w+) [^>]*Name="%s"[^>]*>(.*?)</\1>' % re.escape(html.escape(nm)), kw, re.S)
            dims = dict(re.findall(r'<Dimension Name="(D\d+)">([^<]*)</Dimension>', m.group(2))) if m else {}
            f.depth_mm = _kw_length(dims.get("D1"), b, r.offset, end, unit)
            f.thin_mm = _kw_length(dims.get("D5"), b, r.offset, end, unit)
            f.draft_deg_sides = _extrude_drafts(dims, b, r.offset, end)
            # no depth listed at all: it ends at a face of the body (the rebuild finds which)
            if f.depth_mm is None and dims and "D1" not in dims:
                t = _end_type(b, recs, k, end)
                f.end_type = 4 if t is None else t
                if f.kind == "cut" and f.end_type == 1:
                    f.through_all = True
            if not f.depth_mm and not (f.through_all or f.end_type in (2, 3, 4, 5)) or not f.thin_mm:
                f.kind, f.reason = "tbd", "thin extrude's depth or thickness not read"
        elif r.cls in (BOSS, CUT, "moCut_c", "moBoss_c"):   # moCut_c: KeyWords lists it as <Cut>
            # moBoss_c and moExtrusion_c both encode boss extrusions. KeyWords can
            # supply the depth where the parameter record does not.
            f = Feature("boss" if r.cls in (BOSS, "moBoss_c") else "cut", nm, r.offset, r.cls,
                        depth_mm=None, profile=last_sketch.name if last_sketch else None)
            f.end_type = _end_type(b, recs, k, end)
            f.mid_plane = f.end_type == 6
            # where the stream's numbering drifts, a boss can read as a cut: a default name that
            # says the other kind is tried too (names can be changed, so it doesn't decide)
            # unless its record says which it is
            if extrude_kind(b, r, nm in walled):
                pass
            elif f.kind == "cut" and re.match(r"(Boss|Бобышка)", nm):
                f.alt_kind = "boss"
            elif f.kind == "boss" and re.match(r"(Cut|Вырез|Enl)", nm):
                f.alt_kind = "cut"

            dep = _depth(b, recs, k, end)
            if dep is None:
                m = re.search(r'<Extrusion [^>]*Name="%s"[^>/]*>(.*?)</Extrusion>' % re.escape(html.escape(nm)), kw, re.S)
                d1 = re.search(r'<Dimension Name="D1">([^<]*)</Dimension>', m.group(1)) if m else None
                mm = _kw_length(d1.group(1), b, r.offset, end, unit) if d1 else None
                dep = mm / 1000 if mm else None
            elif f.kind == "cut" and f.alt_kind is None:
                # An undimensioned cut can retain a default length record. The
                # self-closing KeyWords extrusion identifies a through cut.
                bare = re.search(r'<Extrusion [^>]*Name="%s"[^>]*/>' % re.escape(html.escape(nm)), kw)
                if bare:
                    dep = None
            if dep is None:
                # no distance in the file: an end condition such as through all or up to a face.
                # Through all is tried; the rebuild check rejects it when it's something else.
                f.through_all = True
            else:
                f.depth_mm = dep * 1000
            if f.end_type == 2:      # up to next requires a terminating face
                f.through_all, f.depth_mm = False, None
            elif f.end_type == 9:      # through all, both ways
                f.through_all = True
                f.mid_plane = True
                f.depth_mm = None
            elif f.end_type in (None, 0) and f.depth_mm and not f.through_all:
                # A blind end spec can also have a second blind depth (T06).
                sides = _depth_sides(b, recs, k, end)
                if f.end_type == 0 and {name for name, _, _ in sides} != {"D1", "D2"}:
                    sides = []
                if sides:
                    f.both_ways = True
                    f.depth_sides_mm = sides
            # a thin extrude kept under the plain class (older files): KeyWords gives its wall as D5
            m = re.search(r'<Extrusion ([^>]*Name="%s"[^>/]*)>(.*?)</Extrusion>' % re.escape(html.escape(nm)), kw, re.S)
            d5 = re.search(r'<Dimension Name="D5">([^<]*)</Dimension>', m.group(2)) if m else None
            f.draft_deg_sides = _extrude_drafts(dict(re.findall(r'<Dimension Name="(D\d+)">([^<]*)</Dimension>', m.group(2))) if m else {},
                                                b, r.offset, end)
            thin_record = _has_thin_extrude_record(recs, k, end, out)
            if d5 and ("Thin" in nm or "Thin" in m.group(1) or thin_record):
                f.thin_mm = _kw_length(d5.group(1), b, r.offset, end, unit)
            # (a plain extrude on a thin one's faces refers to its wall too: KeyWords gives it
            # a depth and nothing else)
            borrowed = m is not None and any(g.thin_mm for g in out) \
                and re.findall(r'<Dimension Name="(D\d+)">', m.group(2)) == ["D1"]
            if thin_record and not f.thin_mm and not borrowed:
                f.kind, f.reason = "tbd", "thin extrude's thickness not read"
        elif r.cls in (REVOLVE, REVCUT):
            f = Feature("revolve" if r.cls == REVOLVE else "revcut", nm, r.offset, r.cls,
                        profile=last_sketch.name if last_sketch else None)
            ang = None
            for x in recs[k + 1:]:
                if x.offset >= end:
                    break
                if x.cls == "moAngleParameter_c":
                    ang = _param_value(b, _data_start(b, x))
                    break
            f.angle_deg = math.degrees(ang) if ang and 1e-6 < abs(ang) <= 2 * math.pi + 1e-9 else 360.0
        elif r.cls == "VarFillet_c":
            # The converter currently writes one radius per fillet. Keep the named
            # radii until the edge and radius associations can be decoded.
            f = Feature("tbd", nm, r.offset, r.cls, reason="variable fillet edge and radius associations unresolved")
            # A self-closing feature has no dimensions. Do not read through its
            # closing slash into the next feature's dimensions.
            dims = [(n, v) for n, v in sheetread.own_dims(kw, nm) if re.fullmatch(r"D\d+", n)]
            radius_unit = unit.copy()
            for dn, value in sorted(dims, key=lambda d: int(d[0][1:])):
                radius = _kw_length(value, b, r.offset, end, radius_unit)
                if radius is not None and math.isfinite(radius) and radius > 0:
                    f.variable_radii_mm.append((dn, radius))
            if not f.variable_radii_mm:
                f.reason = "variable fillet's radii not read"
            else:
                f.variable_radius_points = _variable_radius_points(b, r.offset, end, f.variable_radii_mm)
                count = len(f.variable_radii_mm)
                expected = ["D0" if i == 0 else f"D0{i}" for i in range(count)]
                if count % 2 == 0 and [n for n, _ in f.variable_radii_mm] == expected:
                    groups = _variable_edge_refs(b, recs, r.offset, end, _fid(b, r), fids, count // 2)
                    f.variable_edge_ids = [n for n, _a, _c in groups]
                    f.edges = [(a, c) for _n, a, c in groups]
                    f.variable_edge_controls = _variable_edge_controls(
                        f.variable_edge_ids, f.variable_radii_mm, f.variable_radius_points)
        elif r.cls == CHAMFER or _is_fillet_class(r.cls, kw_feature_types.get(nm)):
            f = Feature("chamfer" if r.cls == CHAMFER else "fillet", nm, r.offset, r.cls)
            rad = None
            for x in (recs[k + 1:] if k is not None else []):
                if x.offset >= end:
                    break
                if x.cls == "moLengthParameter_c":
                    rad = _param_value(b, _data_start(b, x))
                    break
            if rad is None:      # found by name: its radius is its parameter D1
                j = b.find(b"\xff\xfe\xff\x02D\x001\x00", r.offset, end)
                rad = _param_value(b, j) if j >= 0 else None
            if rad is None and r.cls == FILLET:
                d1 = next((v for n, v in sheetread.own_dims(kw, nm) if n == "D1"), None)
                mm = _kw_length(d1.strip().lstrip("R"), b, r.offset, end, unit) if d1 is not None else None
                rad = mm / 1000 if mm is not None else None
            if rad is None and r.cls != CHAMFER:
                rad = written_faces.shown_radius(b, r.offset, end)
            tagged, alt_tagged = [], []
            groups = _edge_refs(b, recs, k, end, fids, _fid(b, r), r.offset, tagged=tagged, own_faces_first=f.kind == "fillet")
            f.edges = [g[:2] for g in groups]
            f.edge_ends = [g[2:] for g in groups]
            explicit = (_edge_refs(b, recs, k, end, fids, _fid(b, r), r.offset, explicit=True, tagged=alt_tagged,
                                   own_faces_first=f.kind == "fillet")
                        if b.find(_GROUP_HEAD, r.offset, end) >= 0 else [])
            if explicit and explicit != groups:
                edges, ends = [g[:2] for g in explicit], [g[2:] for g in explicit]
                if not groups:
                    f.edges, f.edge_ends, tagged = edges, ends, alt_tagged
                else:
                    f.edge_alternatives.append((edges, ends))
            if rad is None and r.cls == FILLET and nm in kw_feature_types and not sheetread.own_dims(kw, nm):
                # KeyWords lists it without a size: a full round
                round_tagged: list = []
                groups = _edge_refs(b, recs, k, end, fids, _fid(b, r), r.offset, tagged=round_tagged, full_round=True)
                if groups:
                    f.full_round, f.edge_alternatives, tagged, alt_tagged = True, [], round_tagged, []
                    f.edges, f.edge_ends = [g[:2] for g in groups], [g[2:] for g in groups]
            if r.offset in old_edges and not f.full_round:
                f.edges = [q[:2] for q in old_edges[r.offset]]
                f.edge_ends = [q[2:] for q in old_edges[r.offset]]
                f.edge_alternatives, tagged, alt_tagged = [], [], []
            edge_tags.append((f, tagged, alt_tagged))
            if f.kind == "chamfer":
                # a chamfer: D1 its distance; D2 its angle (an angle parameter, radians), or D3 (once
                # D2) a second distance
                j = b.find(b"\xff\xfe\xff\x02D\x001\x00", r.offset, end)
                rad = _param_value(b, j) if j >= 0 else None
                if rad is None:
                    d1 = next((v for n, v in sheetread.own_dims(kw, nm) if n == "D1"), None)
                    if d1 and re.search(r"\d", d1) and "/" not in d1:
                        rad = written_faces.shown_distance(b, r.offset, end, lambda mm: _shown_as(d1, mm))
                f.chamfer_deg, f.chamfer_mm2, f.chamfer_dim2 = _chamfer_second(b, recs or [], r.offset, end)
            listed = any(m[1] != "Dimension" for m in re.finditer(
                r'<(\w+) [^>]*Name="%s"' % re.escape(html.escape(nm)), kw))
            dim_named = bool(re.fullmatch(r"D\d+", nm)) and not listed
            _finish_round(f, rad, any(x.kind == "sheetbase" for x in out), dim_named)
        elif r.cls == HOLE:
            # its placement sketch and profile sketch follow it; its sizes are named parameters
            # after them ("Hole Dia.", "C'Sink Angle" …)
            f = Feature("hole", nm, r.offset, r.cls)
            stop = next((x[1].offset for x in named[n + 1:] if x[1].cls not in (SKETCH, "mo3DProfileFeature_c")), len(b))
            f.hole = _hole_params(b, r.offset, stop)
            for key, text in _hole_kw_sizes(kw, nm):
                if key in f.hole:
                    continue
                if key.endswith("angle"):
                    m = re.search(r"-?\d+(?:\.\d+)?", html.unescape(text))
                    v = float(m[0]) if m else None
                else:
                    v = _kw_length(text, b, r.offset, stop, unit)
                if v is not None and v > 0:
                    f.hole[key] = round(v, 9)
            if "diameter" not in f.hole and _hole_from_name(nm):
                f.hole["diameter"] = _hole_from_name(nm)
            if "diameter" not in f.hole:
                f.kind, f.reason = "tbd", "hole's size not read"
            # the hole's own data says whether it is a slot, whatever it is named
            slot = _slot_length(b[r.offset:stop])
            if slot is not None:
                f.hole["slot_length"] = round(slot[0] * 1000, 9)
                f.hole["slot_after"] = [round(v * 1000, 9) for v in slot[1]]
        elif r.cls == "moShell_c":
            # a shell: KeyWords' D1 its thickness; the face it opens named like a mirror's
            f = Feature("shell", nm, r.offset, r.cls)
            m = re.search(r'<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>' % re.escape(html.escape(nm)), kw, re.S)
            d1 = re.search(r'<Dimension Name="D1">([^<]*)</Dimension>', m.group(1)) if m else None
            f.thin_mm = _kw_length(d1.group(1), b, r.offset, end, unit) if d1 else None
            for mm in _FACE_REF.finditer(b, r.offset, min(end, r.offset + 2000)):
                fd = struct.unpack("<I", mm.group(3))[0]
                if fd in fids and fd != _fid(b, r):
                    v, nxt = struct.unpack("<I", mm.group(4))[0], struct.unpack("<I", mm.group(5))[0]
                    f.mirror_face = ("end" if v in (0, 1) and (nxt < 16 or nxt == 100000) else "side", fd, v)
                    break
            if not f.thin_mm:
                f.kind, f.reason = "tbd", "shell's thickness not read"
        elif r.cls in sheetread.CLASSES:
            edge_end = sheetread.edge_stop(named, n, len(b)) if r.cls == "moEdgeFlange_c" else None
            bend_groups = None
            if r.cls == "moOneBend_c":
                previous = next((x for x in reversed(out) if x.cls != r.cls), None)
                if previous and previous.kind == "sheetconvert" and not previous.bends_unread:
                    bend_groups = _edge_refs(b, recs, k, end, fids, _fid(b, r), r.offset, grouped=False)
            f = sheetread.read(r.cls, nm, r.offset, end, b, unit, kw, out, last_sketch,
                               tags=tags, edge_end=edge_end, bend_groups=bend_groups)
        elif r.cls in ("moDraft_c", "moMoveFace_c"):
            # D1 holds the draft angle or the move distance. The selection and
            # direction are read from the feature record below.
            draft = r.cls == "moDraft_c"
            f = Feature("draft" if draft else "moveface", nm, r.offset, r.cls)
            m = re.search(r'<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>' % re.escape(html.escape(nm)), kw, re.S)
            dims = dict(re.findall(r'<Dimension Name="(D\d+)">([^<]*)</Dimension>', m.group(1))) if m else {}
            if draft:
                ang = None
                for x in (recs[k + 1:] if k is not None else []):
                    if x.offset >= end:
                        break
                    if x.cls == "moAngleParameter_c":
                        ang = _param_value(b, _data_start(b, x))
                        break
                deg = math.degrees(ang) if ang is not None and 1e-6 < abs(ang) < 1.6 else None
                if deg is None and (d1 := next((v for n, v in sheetread.own_dims(kw, nm) if n == "D1"), None)) is not None:
                    try:
                        deg = float(d1.strip().rstrip("°"))
                    except ValueError:
                        deg = _kw_angle(d1, b, r.offset, end)
                faces = _draft_faces(b, recs, k, end, tags, fids, _fid(b, r))
                f.mirror_face = faces.pop(0) if faces else None
                f.draft_faces = [v for i, v in enumerate(faces) if i == 0 or v != faces[i - 1]]
                f.angle_deg = round(deg, 9) if deg is not None else 0.0
                f.draft_deg = deg if deg else None
                from .drafts import recorded_draft
                # (a later feature's sketch, kept just before it, brings face wrappers of its own)
                own = next((x.offset for x in recs if r.offset < x.offset < end and x.cls == "moProfileFeature_c"), end)
                f.draft_record = recorded_draft(b, r.offset, own) if f.draft_deg else None
                if f.draft_record:
                    pass
                elif not f.draft_deg or f.mirror_face is None or not f.draft_faces:
                    f.kind, f.reason = "tbd", "draft's angle or faces not read"
                elif len(f.draft_faces) > 1:
                    f.kind, f.reason = "tbd", "draft of several faces not converted yet"
            else:
                if len(dims) == 1:
                    f.move_mm = _kw_length(dims.get("D1"), b, r.offset, end, unit) or None
                if not f.move_mm:
                    f.kind, f.reason = "tbd", "move face's distance not read"
        elif r.cls in ("moCosmeticThread_c", "moRefAxis_c", "moRefPoint_c", "moSensor_c", "moHelix_c", "moRefCurve_c",
                       "moSketchBitmap_c", "moExtObject_c", "moDatumTarget_c", "moCoordSys_c", "moFR_c",
                       "moInkMarkupView_c", "moExtensionLineIndicator_c"):
            # no solid: a cosmetic thread is an annotation, an axis, plane or point reference
            # geometry, an equations folder. Kept in the tree (TBD), not written, and doesn't
            # stop the part rebuilding
            f = Feature("absorbed", nm, r.offset, r.cls,
                        reason=f"{r.cls}: reference geometry or annotation, no solid; not converted yet")
        elif r.cls in ("moExtFeature_c", "moExtFeatureList_c"):
            f = Feature("absorbed", nm, r.offset, r.cls,
                        reason=f"{r.cls}: references kept to the assembly the part was edited in, no solid")
        elif r.cls == "moCombineBodies_c":
            # Its operation and bodies are read (combines.py), but not which body of the design
            # each is, so it isn't written: joining every boss instead can give another solid.
            f = Feature("tbd", nm, r.offset, r.cls)
            f.combine, f.combine_bodies = combines.read_combine(b, r.offset, end)
            f.reason = combines.reason(f.combine, f.combine_bodies)
            if f.combine_bodies:       # which of the design's bodies: tried in the rebuild
                f.kind, f.reason = "combine", ""
        elif r.cls in ("moBlend_c", "moBlendCut_c"):
            # a loft: its profile sketches in order, and the sketches of its guide curves
            f = Feature("loft" if r.cls == "moBlend_c" else "loftcut", nm, r.offset, r.cls)
            sketches = {x.fid: x for x in out if x.kind == "sketch"}
            sections, guides = lofts.read_loft(b, recs, r.offset, end, set(sketches))
            for x in (sketches[n] for n in sections + guides):
                x.sketch.used = True
            f.sections = [sketches[n].name for n in sections]
            f.guides = [sketches[n].name for n in guides]
            lofts.planes_on_guides([sketches[n] for n in sections], [sketches[n] for n in guides])
            if len(f.sections) < 2:
                f.kind, f.reason = "tbd", "loft's profiles not read"
        elif r.cls in ("moSweep_c", "moSweepCut_c"):
            # a sweep: a profile and a path, the two sketches before it (the profile the one with
            # a closed loop; the search tries them the other way round too)
            f = Feature("sweep" if r.cls == "moSweep_c" else "sweepcut", nm, r.offset, r.cls)
            two = [x for x in out if x.kind == "sketch"][-2:]
            circle = _circular_profile(kw, nm)
            if circle:
                dim, shown = circle
                mm = _kw_length(shown, b, r.offset, end, unit)
                if mm and mm > 0 and two:
                    path = two[-1]
                    f.path, f.circle_mm, f.circle_dim = path.name, mm, dim
                    path.sketch.used = True
                    for ref in reversed(_plane_refs(b, recs, path.offset, r.offset)):
                        pl, how = _plane_from_ref(b, recs, ref, by_id, by_off)
                        if pl:
                            path.sketch.add_plane(pl, "plane reference after the path sketch: " + how,
                                                  first=how == "rotation in the plane reference")
                else:
                    f.kind, f.reason = "tbd", "circular sweep's diameter or path not read"
            elif len(two) == 2:
                a, c = two
                closed = lambda x: bool(profile_loops(x.sketch))  # noqa: E731
                prof, path = (a, c) if closed(a) and not closed(c) else (c, a)
                f.profile, f.path = prof.name, path.name
                has_helix, helix = _helix_dimensions(b, path.offset, prof.offset, kw) if path.offset < prof.offset else (False, None)
                if has_helix:
                    if helix and _helix_circle(path.sketch):
                        f.helix = helix
                    else:
                        f.kind, f.reason = "tbd", "helix dimensions or circular path not read"
                prof.sketch.used = path.sketch.used = True
            else:
                f.kind, f.reason = "tbd", "sweep's profile and path not found"
        elif r.cls == "moScale_c":
            # a scale: its factors are the first three doubles in its record that are all sizes
            # (KeyWords lists no dimension for it); what it scales about is chosen in the rebuild
            f = Feature("scale", nm, r.offset, r.cls)
            f.scale = _scale_factors(b, r.offset, end)
            if not f.scale:
                f.kind, f.reason = "tbd", "scale's factors not read"
        elif r.cls == "moMoveCopyBody_c":
            # a body moved: its record keeps a rotation (9 doubles, rows), 8 bytes, then the
            # translation (3 doubles, m).
            f = Feature("move", nm, r.offset, r.cls)
            mv = _body_move(b, r.offset, end)
            if mv is None:
                f.kind, f.reason = "tbd", "body move's transform not read"
            else:
                f.rotation, f.translate = mv[0], tuple(x * 1000 for x in mv[1])
        elif r.cls == GUSSET:
            # a gusset: the profile it draws for itself (the sketch recorded right after it),
            # extruded by its thickness, D1
            f = Feature("boss", nm, r.offset, r.cls)
            own = named[n + 1] if n + 1 < len(named) and named[n + 1][1].cls == SKETCH else None
            stop = named[n + 2][1].offset if n + 2 < len(named) else len(b)
            m = re.search(r'<Extrusion [^>]*Name="%s"[^>/]*>(.*?)</Extrusion>' % re.escape(html.escape(nm)), kw, re.S)
            d1 = re.search(r'<Dimension Name="D1">([^<]*)</Dimension>', m.group(1)) if m else None
            mm = _kw_length(d1.group(1), b, r.offset, stop, unit) if d1 else None
            f.depth_mm, f.end_type, f.mid_plane = mm if mm and mm > 0 else None, 0, True
            f.own_body = True       # (SolidWorks keeps a gusset a body of its own)
            f.profile = own[2] if own else None
            if not f.depth_mm or not f.profile:
                f.kind, f.reason = "tbd", "gusset's thickness or profile not read"
        elif r.cls == "moRib_c":
            # its thickness, the side of its sketch the wall lies on and the sketch (ribs.py)
            f = Feature("rib", nm, r.offset, r.cls)
            dims = sheetread.own_dims(kw, nm)
            # D3 is the angle of its draft
            f.draft_deg = next((a for a in _extrude_drafts({k: v for k, v in dims if v.endswith("°")}, b, r.offset, end)[:1] if a), None)
            ribs.read_rib(f, b, r.offset, end, dims, out, last_sketch)
        elif r.cls == "moDome_c":
            # a dome: its height is KeyWords' D1 for it; the face it sits on is chosen in the rebuild
            f = Feature("dome", nm, r.offset, r.cls)
            m = re.search(r'<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>' % re.escape(html.escape(nm)), kw, re.S)
            d1 = re.search(r'<Dimension Name="D1">([^<]*)</Dimension>', m.group(1)) if m else None
            mm = _kw_length(d1.group(1), b, r.offset, end, unit) if d1 else None
            if mm:
                f.dome_mm = mm
            else:
                f.kind, f.reason = "tbd", "dome's height not read"
        elif r.cls in PATTERNS:
            # its counts and spacings are KeyWords' dimensions for it: a number alone is a count,
            # a length a spacing, an angle (circular) the angle; in the order D1 count, D3
            # spacing / angle, D2 the second count, D4 the second spacing
            f = Feature("pattern", nm, r.offset, r.cls)
            dims = {n: v for n, v in sheetread.own_dims(kw, nm) if re.fullmatch(r"D\d+|FIX_\d+", n)}
            kind = PATTERNS[r.cls]
            if kind == "linear":
                dims = {**_fixed_pattern_dims(dims), **dims}
            val = lambda k: (lambda x: float(x.group()) if x else None)(re.search(r"-?\d+(?:\.\d+)?", html.unescape(dims.get(k, ""))))  # noqa: E731
            angle = next((val(k) for k, v in dims.items() if "°" in html.unescape(v)), None)
            from .patternread import placement, recorded_values
            held = recorded_values(b, r.offset, end, kind)
            f.pattern = {"kind": kind, "count1": val("D1") or held["count1"]}
            if kind == "circular":
                f.pattern["angle"] = angle or held["angle"]
            else:
                # the record's own spacing where it rounds to the one shown: a shown `2` alone
                # would also take another length near it
                length = lambda k, v: v if v and _shown_as(dims.get(k), v) else _kw_length(dims.get(k), b, r.offset, end, unit)  # noqa: E731
                f.pattern["spacing1"] = length("D3", held["spacing1"])
                f.pattern["count2"] = val("D2") or (held["count2"] if (held["count2"] or 0) > 1 else None)
                f.pattern["spacing2"] = length("D4", held["spacing2"]) if f.pattern["count2"] else None
            if kind != "curve":
                f.pattern.update(placement(b, r.offset, end, kind, (f.pattern.get("count2") or 1) > 1))
            if kind == "curve":
                f.path = _straight_pattern_path(b, r.offset, end, out)
                f.pattern["kind"] = "linear"
            if kind == "curve" and (not f.pattern["count1"] or not f.pattern["spacing1"] or not f.path):
                f.kind, f.reason = "tbd", "curve pattern's straight path, count or spacing not read"
            elif not f.pattern["count1"] or (kind == "circular" and not angle) or (kind == "linear" and not f.pattern["spacing1"]):
                f.kind, f.reason = "tbd", "pattern's counts not read"
        elif r.cls == THREAD:
            # a modelled thread: its sizes are KeyWords' dimensions for it (`<MOD-DIAM>4` the
            # diameter; of the other lengths the smaller is the pitch, the larger the length)
            f = Feature("thread", nm, r.offset, r.cls)
            m = re.search(r'<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>' % re.escape(html.escape(nm)), kw, re.S)
            dims = re.findall(r'<Dimension Name="D\d+">([^<]*)</Dimension>', m.group(1)) if m else []
            lengths = []
            for v in dims:
                v = html.unescape(v)
                num = re.search(r"-?\d+(?:\.\d+)?", v)
                if not num or "°" in v:
                    continue
                if "MOD-DIAM" in v:
                    f.thread["diameter"] = _kw_length(v.replace("<MOD-DIAM>", ""), b, r.offset, end, unit)
                else:
                    lengths.append(_kw_length(v, b, r.offset, end, unit))
            if len(lengths) >= 2 and "diameter" in f.thread:
                f.thread["pitch"], f.thread["length"] = min(lengths), max(lengths)
            elif len(lengths) == 1 and "diameter" in f.thread:
                f.thread["pitch"] = lengths[0]       # no length: the thread runs the face's length
            else:
                f.kind, f.reason = "tbd", "thread's sizes not read"
        elif r.cls in MIRRORS:
            # the face or plane it mirrors about: the first face reference in its record (a
            # face named by the sketch entity or end face that made it), and any plane reference
            f = Feature("mirror", nm, r.offset, r.cls)
            for m in _FACE_REF.finditer(b, r.offset, min(end, r.offset + 2000)):
                fd = struct.unpack("<I", m.group(3))[0]
                if fd in fids and fd != _fid(b, r):
                    v, nxt = struct.unpack("<I", m.group(4))[0], struct.unpack("<I", m.group(5))[0]
                    f.mirror_face = ("end" if v in (0, 1) and (nxt < 16 or nxt == 100000) else "side", fd, v)
                    break
            for ref in _plane_refs(b, recs, r.offset, end):
                pl, _how = _plane_from_ref(b, recs, ref, by_id, by_off)
                for one in (pl if isinstance(pl, list) else [pl] if pl else []):
                    f.mirror_planes.append(one)
        elif r.cls == "moSplit_c":
            # a split: its tool a plane (a plane reference in its record: a plane feature or a
            # standard plane), else the sketch before it (a line of it, along its normal). Which
            # of the pieces it keeps is chosen in the rebuild (moPerBodyChooserData_c not decoded)
            f = Feature("split", nm, r.offset, r.cls)
            for ref in _plane_refs(b, recs, r.offset, end):
                pl, _how = _plane_from_ref(b, recs, ref, by_id, by_off)
                for one in (pl if isinstance(pl, list) else [pl] if pl else []):
                    f.mirror_planes.append(one)
            if not f.mirror_planes:
                explicit, profile = _split_profile(b, recs, k, end, out)
                face_present, face = _split_face_ref(b, recs, k, end, out)
                if explicit:
                    source = next((x.sketch for x in out if x.name == profile and x.kind == "sketch"), None)
                    same = bool(last_sketch and profile == last_sketch.name and not last_sketch.sketch.used)
                    single = bool(source and _single_split_curve(source))
                    whole = _split_whole_profile(recs, k, end)
                    chain = bool(source and whole and split_curve_chain(source))
                    f.split_chain = chain
                    # A whole-profile reference cannot be reduced to one of several curves.
                    f.profile = profile if single or chain or (same and not whole) else None
                elif face_present:
                    f.mirror_face = face
                elif last_sketch and not last_sketch.sketch.used and split_curve_ids(last_sketch.sketch):
                    f.profile = last_sketch.name
                if not f.profile and not f.mirror_face:
                    f.kind, f.reason = "tbd", "split's tool (plane, sketch or face) not read"
        elif r.cls == "moSurfCut_c":
            # a cut with a surface: the cutting surface is only in the part's saved solid (the
            # faces tagged with this feature's id), not decoded from the record. Copying those
            # faces would be reconstructing the answer, not decoding the feature. Left TBD until
            # the surface is genuinely decoded (the solid-evidence code is kept in solidevidence.py)
            f = Feature("tbd", nm, r.offset, r.cls,
                        reason="surface cut: its surface is only in the saved solid, not decoded from the record yet")
        elif r.cls == "moDeleteBody_c":
            # The rebuilt body set determines which bodies are deleted or kept.
            f = Feature("deletebody", nm, r.offset, r.cls)
        elif r.cls in IMPORTED:
            # SolidWorks has no history for it either: it converts as SolidCraft's import of the
            # body, as it was imported (kept under the feature's name among the local bodies)
            f = Feature("import", nm, r.offset, r.cls)
            if local is None:
                from . import geometry
                local = geometry.local_bodies(sw)
            f.import_body = local.get(nm)
        elif r.cls == "moRefPlane_c":
            # a plane the user added: written at the place it ends up (its definition, offset or
            # angle from other geometry, is not decoded yet)
            f = Feature("plane", nm, r.offset, r.cls)
            f.frame = by_off.get(r.offset)
            if f.frame is None:
                f.kind, f.reason = "tbd", "plane's placement not read"
        elif r.cls == "mo3DProfileFeature_c" or found_3d:
            # a 3D sketch: a profile on a 3D surface (not a plane), used for sweep paths,
            # 3D patterns, etc. Its points are read from the record; the sketch is written
            # as a regular sketch with points (the surface is chosen in the rebuild)
            placing = bool(out) and out[-1].cls == HOLE
            sk3 = read_spatial_sketch(b, r.offset, end, tags, roles_3d)
            if nm in kw_sketches:
                keep = kw_dims.get(nm, set())
                sk3.dims = [d for d in sk3.dims if d[0] in keep]
                sk3.unread = [d for d in sk3.unread if d in keep]
            pts = _points_3d(b, r.offset, end)
            sk = hole_placement(nm, r.offset, sk3) if placing else None
            own = [p.xyz for p in sk3.points if p.id != _NO_ID and p.kind == 1] if placing and sk is None else []
            if own:
                sk = _placement_from_3d(nm, r.offset, own)
                if sk is not None:
                    sk.point_flags = dict.fromkeys(sk.points, 2)
            if sk is None and pts:
                sk = _placement_from_3d(nm, r.offset, pts)
            if not placing:
                sk = drawn_sketch(nm, r.offset, sk3, read_spatial_lines(b, r.offset, end, tags)) or sk
            if sk is None:
                f = Feature("tbd", nm, r.offset, r.cls, reason="3D sketch: its points not read, or not on one plane")
                f.points3d = pts or []
            else:
                sk.end = end
                f = Feature("sketch", nm, r.offset, r.cls, sketch=sk)
            f.placed3d = sk3 if own else None
        else:
            f = Feature("tbd", nm, r.offset, r.cls, reason=f"{r.cls} not converted yet")
        if r.cls not in (SKETCH, "moSketchBitmap_c") and last_sketch and not last_sketch.sketch.used:
            # every feature is preceded by the plane of the sketch it uses (in files before 2015
            # this is the sketch's real plane; the one before the sketch says Front regardless)
            last_sketch.sketch.used = True
            prev = named[n - 1][1].offset if n else 0
            refs = _plane_refs(b, recs, prev, r.offset)
            if refs:
                pl, how = _plane_from_ref(b, recs, refs[-1], by_id, by_off)
                if pl:
                    last_sketch.sketch.add_plane(pl, "plane of the feature using it: " + how,
                                                 first=old_file)
        if f.kind in ("boss", "cut") and f.end_type in (3, 4, 5):
            from .endrefs import read_end_face, read_end_reference
            f.end_plane, f.end_point = read_end_reference(b, recs, k, end, by_id)
            f.end_face = read_end_face(b, recs, k, end, out)
            if f.end_type in (3, 4):
                f.through_all, f.depth_mm = False, None
        f.bbox_center_mm = _bbox_center_mm(b, recs, rec_offsets, r.offset, end)
        f.fid = _fid(b, r)
        out.append(f)
    # a gusset's profile is recorded after it: put before it, as the sketch an extrude takes is
    for k in range(len(out) - 1):
        if out[k].cls == GUSSET and out[k + 1].kind == "sketch" and out[k].profile == out[k + 1].name:
            out[k + 1].sketch.used = True
            out[k], out[k + 1] = out[k + 1], out[k]
    from .visibility import STREAM as display_states, hidden_features
    hidden = hidden_features(sw.streams.get(display_states) or b"")
    for f in out:
        f.hidden = f.fid in hidden
    _shared_sketches(out)
    # the first sketch with no plane reference at all: the three standard planes, for the
    # rebuild check to choose between (a part's first sketch is nearly always on one)
    first = next((f for f in out if f.kind == "sketch"), None)
    if first and not first.sketch.planes and _sketch_curves(first.sketch):
        for fr in STANDARD_PLANES:
            first.sketch.add_plane((fr, (0.0, 0.0, 0.0)), "no plane reference: a standard plane tried")
    for f in out:
        if f.kind != "sketch":
            continue
        sk = f.sketch
        for axes, offset, how in list(sk.planes):
            if any(abs(c) > 1e-12 for c in offset):
                origin = tuple(sum(offset[j] * axes[j][k] for j in range(3)) for k in range(3))
                sk.add_plane((axes, origin), how + ", its offset in the plane's axes")
    # The sketch's own transform supplies its in-plane axes and origin. Keep it
    # at the height of the face-derived plane.
    from .planes import sketch_transforms
    for f in out:
        if f.kind != "sketch" or not f.sketch.planes:
            continue
        sk = f.sketch
        axes, origin, _ = sk.planes[0]
        normal = axes[2]
        dot = lambda a, c: sum(x * y for x, y in zip(a, c))
        matches = [(r, o) for r, o in sketch_transforms(b, sk.offset, sk.end)
                   if abs(dot(r[2], normal)) > 1 - 1e-9]
        if matches:
            r, o = matches[-1]
            shift = dot(origin, normal) - dot(o, normal)
            sk.kept_plane = (r, tuple(o[k] + shift * normal[k] for k in range(3)))
    # a sketch whose own origin is not where the model's falls on its plane keeps the model's as a
    # point of outside geometry: geometry drawn on that point also has its plane tried shifted so
    from .design import _displaced_origin
    for f in out:
        if f.kind != "sketch" or (at := _displaced_origin(f.sketch)) is None:
            continue
        for axes, offset, how in list(f.sketch.planes):
            origin = tuple(offset[k] - at[0] * axes[0][k] - at[1] * axes[1][k] for k in range(3))
            f.sketch.add_plane((axes, origin), how + ", the model's origin at its outside point")
    sheetread.finalize(out)
    _apply_end_faces(edge_tags, {f.fid for f in out if f.kind in ("fillet", "chamfer") or f.cls == "VarFillet_c"},
                     {f.fid for f in out if f.kind in ("boss", "cut")}, _unread_ids(edge_tags, out))
    from .patternread import read_pattern_records
    read_pattern_records(b, recs, out)
    _own_later_sketches(out, kw)
    out = _place_holes(out)
    ribs.finish(out, b)
    from . import regions
    regions.read(b, out)
    _chamfer_faces(sw, out)
    # NOTE: the saved solid is used ONLY by the rebuild check (verify), never to source feature
    # geometry here. The former solid-evidence passes (_correct_repeated_sketches, _edge_lines,
    # _hole_planes, _hole_point_axes, _final_planes, _absorb_surface_inputs) reconstructed
    # fillet/draft/hole/surface geometry from the answer; they are no longer called, and the
    # features that needed them are TBD until decoded from the records. The code is kept in
    # solidevidence.py for that genuine decode.
    # An older standalone import may have only an unnamed partition. A partition also
    # contains the final solid of a modified part, so it cannot supply an import's
    # starting body when other modeling operations are present.
    imp = _standalone_import(out)
    if imp is not None:
        from . import geometry
        try:
            srcs = geometry.parasolid_sources(sw)
        except Exception:  # noqa: BLE001 - unreadable geometry must not lose the tree
            srcs = []
        if len(srcs) == 1 and not srcs[0][0]:
            imp.import_body = srcs[0][1]
    # Otherwise an import's own records may hold the body it brought in, ahead of the features
    # built on it.
    for f in out:
        if f.kind == "import" and f.import_body is None:
            from . import geometry
            end = min((g.offset for g in out if g.offset > f.offset), default=len(b))
            f.import_body = geometry.record_body(b[f.offset:end])
    # A cut whose feature scope names bodies lists each as a body record with a face of it.
    for f in out:
        if f.kind != "cut":
            continue
        end = min((g.offset for g in out if g.offset > f.offset), default=len(b))
        bodies = [r.offset for r in recs if f.offset <= r.offset < end and r.cls == "moCompSolidBody_c"]
        for at, stop in zip(bodies, bodies[1:] + [end]):
            m = _FACE_REF.search(b, at, stop)
            if m:
                f.scope.append(struct.unpack("<I", m[3])[0])
    from .drafts import planar_selection, move_mode, move_selection
    for f in out:
        if f.kind in ("draft", "moveface"):
            end = min((g.offset for g in out if g.offset > f.offset), default=len(b))
            if f.kind == "draft":
                f.draft_selection = planar_selection(b, f.offset, end, out)
            else:
                mode = move_mode(b, f.offset, end, tags)
                if mode != "unsupported":
                    f.move_selection = move_selection(b, f.offset, end, out, tags)
                f.move_translation = mode == "translate"
                if mode == "unsupported":
                    f.kind, f.reason = "tbd", "move face: direction reference is not decoded"
    for f in out:
        if (f.kind == "draft" and not f.draft_record and not f.draft_selection and not f.draft_faces) or (f.kind == "moveface" and not f.move_selection):
            f.reason = f"{f.kind}'s faces are only in the saved solid, not decoded from the record yet"
            f.kind = "tbd"
        elif f.kind == "hole" and getattr(f, "points3d", None):
            f.kind, f.reason = "tbd", "3D-placed hole: its axis is only in the saved solid, not decoded from the record yet"
    _settle_axes(b, [f.sketch for f in out if f.sketch])
    from .extrudeends import annotate
    return annotate(sw, out)


def _final_planes(sw, feats) -> None:
    """A draft's or move face's faces are found by where they end up: the part's own flat faces."""
    want = [f for f in feats if f.kind in ("draft", "moveface")]
    if not want:
        return
    planes = [(tuple(fl["normal"]), tuple(c * 1000 for c in fl["pvec"]))
              for v in _tagged_faces(sw).values() for nm, fl in v if nm == "PLANE"]
    for f in want:
        f.final_planes = planes
        if not planes:
            f.kind, f.reason = "tbd", f"{f.kind}'s faces: the part's own solid not read"


def _plane_line(p1, n1, p2, n2):
    """The line two planes meet on, as (a point, a unit direction), mm; None where they're parallel."""
    d = (n1[1] * n2[2] - n1[2] * n2[1], n1[2] * n2[0] - n1[0] * n2[2], n1[0] * n2[1] - n1[1] * n2[0])
    dd = d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
    if dd < 1e-12:
        return None
    h1 = (n1[0] * p1[0] + n1[1] * p1[1] + n1[2] * p1[2]) * 1000
    h2 = (n2[0] * p2[0] + n2[1] * p2[1] + n2[2] * p2[2]) * 1000
    a = (n2[1] * d[2] - n2[2] * d[1], n2[2] * d[0] - n2[0] * d[2], n2[0] * d[1] - n2[1] * d[0])
    b = (d[1] * n1[2] - d[2] * n1[1], d[2] * n1[0] - d[0] * n1[2], d[0] * n1[1] - d[1] * n1[0])
    pt = [(h1 * a[k] + h2 * b[k]) / dd for k in range(3)]
    ln = math.sqrt(dd)
    return [pt, [d[k] / ln for k in range(3)]]


def _chamfer_faces(sw, feats) -> None:
    """Each chamfer's own flat faces and cones in the part's solid (kind 72 of `_tagged_faces`), for
    the rebuild search to check its edge choices against, never a source of the edges."""
    chamfers = [f for f in feats if f.kind == "chamfer"]
    if not chamfers:
        return
    tagged = _tagged_faces(sw)
    mm = lambda p: [c * 1000 for c in p]
    for f in chamfers:
        f.own_faces = [(mm(fl["pvec"]), list(fl["normal"]), [mm(p) for p in fl["face_points"]])
                       for k, v in sorted(tagged.items()) if k[0] == 72 and k[1] == f.fid
                       for nm, fl in v if nm == "PLANE"]
        f.own_cones = [(mm(fl["pvec"]), list(fl["axis"]), fl["radius"] * 1000, fl["sin_half_angle"])
                       for k, v in sorted(tagged.items()) if k[0] == 72 and k[1] == f.fid
                       for nm, fl in v if nm == "CONE"]


def _edge_lines(sw, feats) -> None:
    """For each fillet and chamfer edge between two flat faces, the line those faces meet on (the
    sharp edge it rounds), found through the faces' tags in the part's own solid: the edge is then
    found by place, whatever the sketch's curve numbering."""
    rounds = [f for f in feats if f.kind in ("fillet", "chamfer") and f.edges]
    if not rounds:
        return
    tagged = _tagged_faces(sw)
    if not tagged:
        return
    planes = {k: [(tuple(fl["pvec"]), tuple(fl["normal"])) for nm, fl in v if nm == "PLANE"] for k, v in tagged.items()}
    planes = {k: v for k, v in planes.items() if v}
    for f in rounds:
        # a fillet's own faces (kind 72): each a cylinder whose axis runs along the edge it rounds
        own = [s for (kind, fid, _l), v in sorted(tagged.items(), key=lambda kv: kv[0]) if kind == 72 and fid == f.fid for s in v]
        # likewise a chamfer of round edges (a hole's rim): its own faces cones, each on
        # the edge's axis, its point at the edge's radius
        if own and ((f.kind == "fillet" and all(nm == "CYLINDER" for nm, _fl in own)) or
                    (f.kind == "chamfer" and all(nm == "CONE" for nm, _fl in own))):
            f.round_axes = [[[c * 1000 for c in fl["pvec"]], list(fl["axis"]), fl["radius"] * 1000] for _nm, fl in own]
    # kind 40 an end; a side is 74 on a boss, 83 on a cut (as read on our own samples)
    kinds = {"end": (40,), "side": (74, 83)}

    def plane_of(ref):
        for k in kinds.get(ref[0], ()):
            got = planes.get((k, ref[1], ref[2]))
            if got:
                return got
        return None
    for f in rounds:
        lines = []
        for a, b in f.edges:
            pa, pb = plane_of(a), plane_of(b)
            lines.append(_plane_line(pa[0][0], pa[0][1], pb[0][0], pb[0][1]) if pa and pb else None)
        f.edge_lines = lines


def _body_move(b: bytes, s: int, e: int):
    """Read a body move's rotation rows and translation in metres.

    A frame can precede the transform and carry 1.0 as its final coordinate.
    Prefer a subsequent finite transform in that case. Preserve a sole
    one-metre translation because the coordinate alone cannot identify a frame.
    """
    frame = None
    for i in _triads(b, s, e):
        if i + 72 + 8 + 24 > len(b):
            break
        v = struct.unpack_from("<9d", b, i)
        t = struct.unpack_from("<3d", b, i + 80)
        if not all(math.isfinite(x) and abs(x) < 100 for x in t):
            continue
        move = (v[0:3], v[3:6], v[6:9]), t
        if t[2] == 1.0:
            if frame is None:
                frame = move
            continue
        return move
    return frame


def _scale_factors(b: bytes, s: int, e: int) -> tuple | None:
    """A scale's x, y and z factors: the first three doubles in a row, each a size (between a
    thousandth and a thousand), after its name (a casting pattern's shrinkage scale: 1.06 three
    times)."""
    i = b.find(b"\xff\xfe\xff", s, s + 40)
    start = i + 4 + 2 * b[i + 3] if i >= 0 else s
    for k in range(start, min(e, len(b)) - 24):
        v = struct.unpack_from("<3d", b, k)
        if all(1e-3 < x < 1e3 for x in v):
            return v
    return None


# ISO metric sizes (public standards): the coarse pitch (ISO 261), and the clearance hole of
# ISO 273's medium series, the Hole Wizard's "normal" fit
_ISO_PITCH = {1.6: 0.35, 2.0: 0.4, 2.5: 0.45, 3.0: 0.5, 3.5: 0.6, 4.0: 0.7, 5.0: 0.8, 6.0: 1.0, 8.0: 1.25,
              10.0: 1.5, 12.0: 1.75, 14.0: 2.0, 16.0: 2.0, 20.0: 2.5, 24.0: 3.0}
_ISO_CLEARANCE = {1.6: 1.8, 2.0: 2.4, 2.5: 2.9, 3.0: 3.4, 3.5: 3.9, 4.0: 4.5, 5.0: 5.5, 6.0: 6.6, 8.0: 9.0,
                  10.0: 11.0, 12.0: 13.5, 14.0: 15.5, 16.0: 17.5, 20.0: 22.0, 24.0: 26.0}


def _point_records_3d(b: bytes, s: int, e: int) -> list:
    """A 3D sketch's points (metres) from their own records: the double 1.0 (in files saved from
    2018 then 8 zero bytes), a 2-byte tag, x y z, then the entity's kind, 01 for the first
    point and 08 for each further point (02 and 0D are a line's ends, 00 other entities). In the
    order written, each once."""
    out = []
    e = min(e, len(b))
    one = bytes(6) + bytes([0xF0, 0x3F])
    i = b.find(one, s, e)
    while 0 <= i < e:
        for k in (i + 10, i + 18):
            if k + 27 > e or b[k + 24] not in (1, 8) or b[k + 25] != 0:
                continue
            if k == i + 18 and b[i + 8:i + 16] != bytes(8):
                continue
            p = struct.unpack_from("<3d", b, k)
            if all(math.isfinite(c) and abs(c) < 10 for c in p) and any(abs(c) > 1e-9 for c in p):
                if all(math.dist(p, q) > 1e-9 for q in out):
                    out.append(p)
                break
        i = b.find(one, i + 1, e)
    return out


def _points_3d(b: bytes, s: int, e: int) -> list:
    """A 3D sketch's points (metres): from their records where those are found; else the
    coordinate triples its records write at least twice, in the order first written (each point
    is written twice; stray bytes don't repeat)."""
    recs = _point_records_3d(b, s, e)
    if recs:
        return recs
    count, order = {}, []
    e = min(e, len(b))
    for j in range(s, max(s, e - 24 + 1)):
        x, y, z = struct.unpack_from("<3d", b, j)
        if not all(math.isfinite(c) and abs(c) < 10 for c in (x, y, z)) or not any(abs(c) > 1e-7 for c in (x, y, z)) \
                or any(c != 0 and abs(c) < 1e-7 for c in (x, y, z)) or abs(math.sqrt(x * x + y * y + z * z) - 1) < 1e-9:
            continue   # (a unit vector is a direction the records keep, not a point)
        k = b[j:j + 24]
        count[k] = count.get(k, 0) + 1
        if count[k] == 2 and all(math.dist((x, y, z), q) > 1e-9 for q in order):
            order.append((x, y, z))
    return order


_AXES = (((0.0, 0.0, 1.0), (1.0, 0.0, 0.0)), ((0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0)))


def _placement_from_3d(name: str, offset: int, pts: list) -> "Sketch | None":
    """A hole's 3D placement sketch as a sketch of points on a plane through them, all frames
    with the same origin (the first point): their own plane where they span one; where they lie
    in a line, the planes holding it square to each world axis (the line their x); one point, the
    three world planes. None where they aren't on one plane."""
    sub = lambda a, c: tuple(p - q for p, q in zip(a, c))  # noqa: E731
    dot = lambda a, c: sum(p * q for p, q in zip(a, c))  # noqa: E731
    cross = lambda a, c: (a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0])  # noqa: E731
    unit = lambda a: tuple(c / math.sqrt(dot(a, a)) for c in a)  # noqa: E731
    o = pts[0]
    far = max(pts, key=lambda p: dot(sub(p, o), sub(p, o)))
    frames = []
    if dot(sub(far, o), sub(far, o)) > 1e-18:
        x = unit(sub(far, o))
        best = max(pts, key=lambda p: dot(cross(x, sub(p, o)), cross(x, sub(p, o))))
        c = cross(x, sub(best, o))
        if dot(c, c) > 1e-18:
            n = unit(c)
            if any(abs(dot(sub(p, o), n)) > 1e-7 for p in pts):
                return None
            frames.append((x, cross(n, x), n))
        else:
            for a, _xa in _AXES:
                if abs(dot(a, x)) < 0.999:
                    n = unit(tuple(a[i] - dot(a, x) * x[i] for i in range(3)))
                    frames.append((x, cross(n, x), n))
    else:
        frames = [(xa, cross(a, xa), a) for a, xa in _AXES]
    sk = Sketch(name, offset)
    x0, y0, _n0 = frames[0]
    for k, p in enumerate(pts, 1):
        sk.points[k] = (dot(sub(p, o), x0), dot(sub(p, o), y0))
    for fr in frames:
        sk.add_plane((fr, o), "a 3D sketch's points, on a plane through them")
    return sk


def _hole_from_name(name: str) -> float | None:
    """A hole's diameter (mm) from the size in the name the Hole Wizard gives it, where the
    record names none: `M3 Clearance Hole1` (ISO 273 normal fit), `M3 Tapped Hole1` and
    `Tap Drill for M3 Tap1` (the tap drill: the major diameter less the coarse pitch, or the pitch
    the name gives, `M3x0.5`); in German `M3 Durchgangsbohrung1` and `M3 Gewindebohrung1`. The
    rebuild check says whether it's right (a name can be changed)."""
    # a plain drilled hole named by its diameter (`Ø12.5 (12.5) Diameter Hole1`); not a slot
    m = re.match(r"(?:Ø|&#216;)\s*(\d+(?:[.,]\d+)?)\s*(?:\(|mm|$)", name)
    if m:
        return None if _is_slot_name(name) else float(m.group(1).replace(",", "."))
    m = re.match(r"M(\d+(?:\.\d+)?)(?:x(\d+(?:\.\d+)?))?\s+(?:Clearance Hole|Durchgangsbohrung)", name)
    if m:
        return _ISO_CLEARANCE.get(float(m.group(1)))
    m = re.match(r"(?:Tap Drill for )?M(\d+(?:\.\d+)?)(?:x(\d+(?:\.\d+)?))?\s+(?:Tapped Hole|Tap|Gewindebohrung)", name)
    if m:
        d = float(m.group(1))
        p = float(m.group(2)) if m.group(2) else _ISO_PITCH.get(d)
        return round(d - p, 9) if p else None
    return None


def _hole_params(b: bytes, s: int, e: int) -> dict:
    """A Hole Wizard hole's sizes: its named parameters (`FF FE FF` length, UTF-16 name, then
    the parameter's value as for D1), lengths in mm, angles in degrees."""
    out = {}
    for m in re.finditer(rb"\xff\xfe\xff([\x04-\x30])", b[s:e]):
        j = s + m.start()
        name = b[j + 4:j + 4 + 2 * m.group(1)[0]].decode("utf-16le", "replace")
        plain = re.fullmatch(r"(\D+?)\d*(?: \((Oben|Unten)\))?", name)
        if plain and plain[2] == "Unten":
            continue
        norm = plain[1].strip() if plain else name
        key = _HOLE_PARAMS.get(name) or _HOLE_PARAMS.get(norm)
        if not key or key in out:
            continue
        v = _param_value(b, j)
        if v is None or not 0 < v < 10:
            continue
        out[key] = round(math.degrees(v), 6) if key.endswith("angle") else round(v * 1000, 9)
    # a tapped hole with no drill diameter: its "Thread Major Dia." is the hole as drilled (2.5 for
    # an M3x0.5); the rebuild check says whether it's right
    major = out.pop("thread_major", None)
    if "diameter" not in out and major is not None:
        out["diameter"] = major
    return out


def _hole_kw_sizes(kw: str, name: str) -> list:
    """Read dimensions of the sketches explicitly named as a hole's children."""
    head = next((m for m in re.finditer(r"<HoleWizard\b[^>]*>", kw)
                 if (n := re.search(r'\bName="([^"]*)"', m[0])) and html.unescape(n[1]) == name), None)
    kids = re.search(r'\bDissectableChildren="([^"]*)"', head[0]) if head else None
    if not kids:
        return []
    out, seen = [], set()
    for ident in (s.strip() for s in kids[1].split(",") if s.strip()):
        prefix = r'<Sketch id="%s" ' % re.escape(ident)
        if re.search(prefix + r"[^>]*?/>", kw):
            continue
        sk = re.search(prefix + r"[^>]*?>(.*?)</Sketch>", kw, re.S)
        if not sk:
            continue
        for n, value in re.findall(r'<Dimension Name="([^"]+)">([^<]*)</Dimension>', sk[1]):
            norm = re.fullmatch(r"(\D+?)\d*", n)
            key = _HOLE_PARAMS.get(n) or _HOLE_PARAMS.get(norm[1].strip() if norm else n)
            if key and key not in seen:
                seen.add(key)
                out.append((key, html.unescape(value)))
    return out


def _slot_length(b: bytes) -> tuple | None:
    """A Hole Wizard slot's length (metres) and the numbers in the 200 bytes after it: the first
    double after two empty strings and a u32 of 1. A round hole has a 0 there, with an unused
    default length after it."""
    mark = b"\xff\xfe\xff\0\xff\xfe\xff\0\x01\0\0\0"
    at = b.find(mark)
    while at >= 0 and at + len(mark) + 8 <= len(b):
        s = at + len(mark)
        length = struct.unpack_from("<d", b, s)[0]
        if math.isfinite(length) and 1e-3 <= length < 10:
            after = []
            for i in range(s + 8, min(s + 208, len(b) - 7)):
                v = struct.unpack_from("<d", b, i)[0]
                if math.isfinite(v) and 1e-6 < abs(v) < 10:
                    after.append(v)
            return length, after
        at = b.find(mark, at + 1)
    return None


def _is_slot_name(name: str) -> bool:
    return "langloch" in name.lower() or "slot" in name.lower()


def _slot_holes(out: list) -> None:
    """Hole Wizard slots become a cut of their outline: two lines and two half circles round each
    slot's centre line, which stays as construction. The width is the hole's diameter. Where the
    record gives the length, a slot is centred on each placement point, along the sketch entity
    centred there (the length as drawn), else along the sketch's x axis. Without a length, a hole
    named as a slot takes the lines standing alone in its sketch as centre lines."""
    for f in out:
        if f.kind != "hole" or not ("slot_length" in f.hole or _is_slot_name(f.name)):
            continue
        host = next((x for x in out if x.kind == "sketch" and x.name == f.profile), None)
        w = f.hole.get("diameter")
        if host is None or not w:
            continue
        sk = host.sketch
        length = f.hole.get("slot_length")
        half = None
        if length is not None:
            # end to end, unless the slots as built (after it) show the length itself between centres
            shows = lambda v: any(abs(q - v) < 1e-6 for q in f.hole.get("slot_after", ()))  # noqa: E731,B023
            half = length / 2000 if not shows(length - w) and shows(length) else (length - w) / 2000
        made = None
        if not (sk.circles or sk.ellipses or sk.conics or sk.splines):
            made = _slot_lines(sk, half, length)
        if not made:
            if length is not None:
                f.kind, f.reason = "tbd", "slot's place or direction not read"
            continue
        r = w / 2000
        nxt = max(31_000_000, max(sk.points, default=0)) + 1
        for n in made:
            a, c = sk.lines[n]
            pa, pc = sk.points[a], sk.points[c]
            ln = math.dist(pa, pc)
            nx, ny = -(pc[1] - pa[1]) / ln * r, (pc[0] - pa[0]) / ln * r
            ids = [nxt, nxt + 1, nxt + 2, nxt + 3]
            nxt += 4
            for i, q in zip(ids, ((pa[0] + nx, pa[1] + ny), (pc[0] + nx, pc[1] + ny),
                                  (pc[0] - nx, pc[1] - ny), (pa[0] - nx, pa[1] - ny))):
                sk.points[i] = q
            sk.construction.add(n)
            sk.lines += [(ids[0], ids[1]), (ids[2], ids[3])]
            sk.arcs += [(ids[1], ids[2], c), (ids[3], ids[0], a)]
        f.kind = "cut"
        f.depth_mm = f.hole.get("depth")
        f.through_all = f.depth_mm is None
        f.hole = {}


def _slot_lines(sk, half, length) -> list:
    """The indices of the slots' centre lines in the sketch, the rest of its curves made
    construction; empty (and the sketch unchanged) where they can't be told."""
    near = lambda p, q: math.dist(p, q) < 1e-9  # noqa: E731
    drawn = [n for n in range(len(sk.lines)) if n not in sk.construction]
    if half is None:
        if sk.arcs:
            return []
        meets: dict = {}
        for n in drawn:
            for p in sk.lines[n]:
                meets[p] = meets.get(p, 0) + 1
        made = [n for n in drawn if all(meets[p] == 1 for p in sk.lines[n])
                and not near(sk.points[sk.lines[n][0]], sk.points[sk.lines[n][1]])]
        if made:
            sk.construction.update(drawn)
        return made
    if half <= 1e-9:
        return []
    spans = [tuple(x) for x in sk.lines] + [tuple(a[:2]) for a in sk.arcs]
    spans = [(a, c) for a, c in spans if a in sk.points and c in sk.points and not near(sk.points[a], sk.points[c])]
    ends = {p for s in spans for p in s} | {a[2] for a in sk.arcs}
    centres: list = []
    # the points marked as placed by the user; without any, the flagged ones no curve uses
    placed = [p for p in sk.placed_points if p in sk.points] or \
        [p for p in sk.points if p not in ends and sk.point_flags.get(p, 0) != 0]
    for p in placed:
        if not any(near(sk.points[p], sk.points[q]) for q in centres):
            centres.append(p)
    if not centres:
        return []
    nxt = max(31_000_000, max(sk.points, default=0)) + 1
    made = []
    for p in centres:
        c = sk.points[p]
        along = [s for s in spans if near(c, tuple((u + v) / 2 for u, v in zip(sk.points[s[0]], sk.points[s[1]])))]
        # the length as drawn, before another curve that happens to be centred there
        along.sort(key=lambda s: abs(math.dist(sk.points[s[0]], sk.points[s[1]]) - length / 1000) > 1e-7)
        d = (1.0, 0.0)
        if along:
            q0, q1 = (sk.points[q] for q in along[0])
            d = tuple((v - u) / math.dist(q0, q1) for u, v in zip(q0, q1))
        sk.points[nxt] = (c[0] - d[0] * half, c[1] - d[1] * half)
        sk.points[nxt + 1] = (c[0] + d[0] * half, c[1] + d[1] * half)
        sk.lines.append((nxt, nxt + 1))
        made.append(len(sk.lines) - 1)
        nxt += 2
    sk.construction.update(drawn)
    sk.arc_construction.update(range(len(sk.arcs)))
    return made


def _profile_frame(sk):
    """The x and y axes and origin of a hole's profile sketch: the plane read from the face after
    its records, else the one of the feature using it, else the face it is on. Its origin is where
    the first hole starts and its y axis runs along that hole, into the material."""
    for start in ("plane reference after it: face", "plane of the feature using it: face", "face it is on"):
        for (x, y, _n), o, how in sk.planes:
            if how.startswith(start) and "its offset in" not in how:
                return x, y, o
    return None


def _place_by_profile(after: list) -> None:
    """Place a hole by its profile sketch's frame where its own placement sketch gives no plane:
    a 3D sketch whose points aren't held on a recorded one, or no placement sketch at all (the one
    sketch after the hole is then its profile, which has no placed point)."""
    sketches = []
    for g in after:
        if g.cls not in (SKETCH, "mo3DProfileFeature_c"):
            break
        sketches.append(g)
    if not sketches or sketches[-1].kind != "sketch":
        return
    host, prof = sketches[0], sketches[-1].sketch
    if len(sketches) == 1 and (host.placed3d or host.cls != SKETCH or prof.placed_points or not prof.lines):
        return
    if len(sketches) == 2 and not host.placed3d:
        return
    frame = _profile_frame(prof)
    if frame is None:
        return
    x, y, o = frame
    n = tuple(-c for c in y)
    v = (n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0])
    if len(sketches) == 2:
        # its points, with the lines and dimensions that place them, on that plane
        sk3 = host.placed3d
        if all(math.dist(p.xyz, o) > 1e-7 for p in sk3.points if p.id != _NO_ID and p.kind == 1):
            return
        sk = hole_placement(host.name, host.offset, sk3, (x, v, o))
        if sk is None:
            return
        plane, how = sk.planes[0][:2], "square to the hole's profile sketch, at its start"
        # its points are read, so a dimension that isn't doesn't stop the hole; it is named here
        lost = [m[1] for pr in sk.problems if (m := re.match(r"3D sketch: dimension (\S+) ", pr))]
        if len(lost) == len(sk.problems):
            sk.problems = []
        if lost:
            how += f" (its dimension {', '.join(lost)} not read)"
    else:
        sk = Sketch(host.name, host.offset)
        sk.points.update({1: (0.0, 0.0), 2: (0.0, 0.0)})
        sk.point_flags.update({1: 0, 2: 2})
        sk.placed_points.append(2)
        plane, how = ((x, v, n), o), "square to the hole's profile sketch, at its origin (its placement sketch isn't read)"
    sk.planes = []
    sk.add_plane(plane, how)
    sk.end = host.sketch.end if host.sketch else 0
    host.kind, host.reason, host.sketch, host.points3d = "sketch", "", sk, []


def _own_later_sketches(feats: list, kw: str) -> None:
    """Bind an extrude to its explicitly named sketch, moving a later sketch ahead of it.

    An earlier one replaces the sketch the feature was given only if no other record
    names that one: an intervening sketch can be a picture or an unused sketch.
    """
    heads = {}
    for m in re.finditer(r"<[A-Za-z]+\b[^>]*\bDissectableChildren=\"[^\"]*\"[^>]*>", kw):
        name = re.search(r'\bName="([^"]*)"', m[0])
        kids = re.findall(r"\d+", re.search(r'DissectableChildren="([^"]*)"', m[0])[1])
        if name and len(kids) == 1:
            heads[html.unescape(name[1])] = int(kids[0])
    for f in [x for x in feats if x.kind in ("boss", "cut") and x.name in heads]:
        i = feats.index(f)
        matches = [s for s in feats if s.kind == "sketch" and s.fid == heads[f.name] and s.sketch.points]
        if len(matches) != 1:
            continue
        own = matches[0]
        if feats.index(own) < i and any(s.kind == "sketch" and s.name == f.profile
                                        and any(n != f.name and c == s.fid for n, c in heads.items())
                                        for s in feats):
            continue
        if feats.index(own) > i:
            feats.remove(own)
            feats.insert(i, own)
        f.profile = own.name


def _place_holes(feats: list) -> list:
    """A hole's placement sketch (its points) comes after it in the file; SolidCraft's hole
    drills at a sketch's points, so the sketch goes first. The sketch after that is the
    hole's profile, which SolidCraft's hole makes itself: kept in the tree, not written."""
    out = list(feats)
    for f in [x for x in out if x.kind == "hole"]:
        i = out.index(f)
        after = out[i + 1:i + 3]
        _place_by_profile(after)
        if not after or after[0].kind != "sketch" or not after[0].sketch.points:
            if after and after[0].kind == "tbd" and after[0].points3d:
                # holes on a face that isn't a plane (a cylinder's side): the placement sketch's
                # points stay 3D; the solid's own cylinders give each its axis (_hole_point_axes)
                f.points3d = after[0].points3d
                after[0].kind, after[0].reason = "absorbed", ""
                continue
            f.kind, f.reason = "tbd", "hole's placement sketch not found"
            continue
        place = after[0]
        out.remove(place)
        out.insert(i, place)
        f.profile = place.name
        if len(after) > 1 and after[1].kind == "sketch":
            after[1].kind, after[1].reason = "absorbed", ""
    # a frame read as a rotation from a plane reference: its transpose too, as a later candidate
    # A symmetric sketch can be ambiguous between the stored rotation and its transpose.
    placements = {f.profile for f in out if f.kind == "hole"}
    _slot_holes(out)
    for f in out:
        if f.kind != "sketch":
            continue
        _rotation_planes(f.sketch)
        if f.name in placements:
            _placement_rotation_first(f.sketch)
    # a sketch a second feature uses: SolidWorks records an empty copy, `Sketch3<3>`, for it; the
    # feature uses the sketch itself
    names = {f.name: f for f in out if f.kind == "sketch"}
    for f in out:
        m = re.fullmatch(r"(.+)<\d+>", f.name)
        if f.kind == "sketch" and m and m.group(1) in names and not f.sketch.points:
            for g in out:
                if g.profile == f.name:
                    g.profile = m.group(1)
            f.kind, f.reason = "absorbed", f"the same sketch as {m.group(1)}, for a second feature"
    # an extrude or revolve whose sketch wasn't found (none before it, or not a sketch read) can't
    # be built
    sketches = {f.name for f in out if f.kind == "sketch"}
    # one written before the sketch inside it: the sketch right after it, which nothing else uses
    used = {f.profile for f in out if f.profile}
    i = 0
    while i + 1 < len(out):
        f, g = out[i], out[i + 1]
        if f.kind in ("boss", "cut", "revolve", "revcut") and f.profile not in sketches \
                and g.kind == "sketch" and g.name not in used:
            out[i], out[i + 1] = g, f
            f.profile = g.name
            i += 1
        i += 1
    for f in out:
        if f.kind in ("boss", "cut", "revolve", "revcut") and f.profile not in sketches:
            f.kind, f.reason = "tbd", "the sketch it uses wasn't found"
    # one whose sketch has no curves read has nothing to build from (SolidWorks can't extrude an
    # empty sketch, so its curves were missed): the feature is TBD, the sketch stays in the tree as
    # read, under its own name
    empty = {f.name for f in out if f.kind == "sketch" and not (_sketch_curves(f.sketch) or f.sketch.spatial_lines or f.sketch.spatial_points)}
    for k, f in enumerate(out):
        if f.kind in ("boss", "cut") and f.profile in empty:
            if not any(x.kind in ("boss", "cut", "revolve", "revcut", "sweep", "loft", "import") for x in out[:k]):
                # the first solid feature: there is no model for it to select edges of, so its
                # sketch's curves weren't read
                f.kind, f.reason = "tbd", "its sketch's curves weren't read"
            else:
                # SolidWorks extrudes edges of the model the sketch selects: SolidCraft extrudes a
                # face of the body (its outline projected), the face chosen in the rebuild
                f.from_face = True
        elif f.kind in ("revolve", "revcut", "sweep", "sweepcut") and (f.profile in empty or getattr(f, "path", None) in empty):
            f.kind, f.reason = "tbd", "its sketch has no curves of its own (likely model edges it selects)"
        elif f.kind in ("loft", "loftcut") and any(p in empty for p in f.sections):
            f.kind, f.reason = "tbd", "its sketch has no curves of its own (likely model edges it selects)"
    # a sketch no feature uses (SolidWorks allows them) whose plane isn't read doesn't touch the
    # solid: it stays in the tree as TBD, and isn't written
    used = {f.profile for f in out if f.profile} | {n for f in out for n in (*f.sections, *f.guides)}
    for f in out:
        if f.kind == "sketch" and f.name not in used and not f.sketch.planes:
            s = f.sketch
            if not (s.points or _sketch_curves(s)):
                # an empty sketch (SolidWorks keeps them): written empty, on the Front plane (with
                # nothing in it, its plane changes nothing), so the tree keeps its names and order
                s.add_plane((FRONT, (0.0, 0.0, 0.0)), "an empty sketch whose plane isn't read: kept for its place in the tree")
            else:
                f.kind, f.reason = "absorbed", "sketch plane not read (no feature uses this sketch)"
    _mark_unread_sketches(out)
    return _after_what_it_rounds(out)


def _sketch_curves(sk) -> bool:
    return bool(sk.lines or sk.arcs or sk.circles or sk.ellipses or sk.conics or sk.splines)


def _mark_unread_sketches(out: list) -> None:
    """A used sketch with points but no planar curves still needs its curves decoded."""
    shaped = {f.profile for f in out if f.kind != "hole" and f.profile}
    for f in out:
        if f.kind == "sketch" and f.name in shaped and f.sketch.points and not _sketch_curves(f.sketch):
            f.kind, f.reason = "tbd", "sketch curves not read"


def _after_what_it_rounds(out: list) -> list:
    """Records come in the order features were made; a fillet or chamfer dragged up the tree
    afterwards keeps its place in them but names the faces of features after it. A feature can't round faces not made yet: it goes right after the latest feature
    its edges name."""
    for f in [x for x in out if x.kind in ("fillet", "chamfer") and x.edges]:
        pos = {x.fid: i for i, x in enumerate(out) if x.fid is not None and x.kind != "sketch"}
        here = out.index(f)
        named = {r[1] for e in list(f.edges) + list(f.edge_ends or []) for r in e}
        latest = max((pos[n] for n in named if n in pos and n != f.fid), default=-1)
        if latest > here:
            out.remove(f)
            out.insert(latest, f)        # (latest moved down one when f was taken out)
    return out




# the plane readers live in planes.py; imported here, after this module is defined, so
# planes.py can import the stream helpers above without a cycle
from .spatial import _NO_ID, drawn_sketch, hole_placement, is_spatial, read_spatial_lines, read_spatial_sketch  # noqa: E402
from .planes import (_plane_record, _plane_frames, _standard_planes_by_name, _face_frame_at, _face_candidates, _face_plane, _plane_before, _plane_from_ref, _Ref, _plane_refs, _origin_normal_plane, _plane_inside, _sketch_plane)  # noqa: E402


# the saved-solid evidence pass lives in solidevidence.py; imported here, after this module
# is defined, so solidevidence.py can import the helpers above without a cycle
from .solidevidence import (_absorb_surface_inputs, _cut_sheet, _face_points, _hole_planes, _hole_point_axes, _saved_circular_edges, _correct_sketch_from_saved, _select_boss_loops, _correct_repeated_sketches, _shared_sketches, _face_edge_points, _tagged_faces)  # noqa: E402


# the sketch readers live in sketchread.py; imported here, after this module is defined, so
# sketchread.py can import the classes and helpers above without a cycle
from .sketchread import (_BOSS_TYPES, _CUT_TYPES, _DIM_CLASSES, _FACE_REF, _GROUP_HEAD, _HANDLE, _KW_TYPES, _ORIGIN_NAMES, _REL_HEAD, _RESULT, _SEGMENT, _UNITS, _alternative_centres, _attachment_lines, _centres_from_relations, _chain_points, _class_tags, _curves_from_records, _depth, _dimension_handles, _dimensioned_circles, _edge_groups, _edge_refs, _end_type, _entities, _fid, _handle_tags_file, _kw_angle, _kw_features, _kw_length, _kw_sketch_dimensions, _param_value, _parameter_records, _read_dimensions, _read_relations, _read_segments, _read_sketch, _read_sketch_once, _recover, _recover_attachment_lines, _recover_axis_operands, _recover_dimension_circles, _recover_dimension_lines, _recover_radius_dimensions, _recover_relation_lines, _region_curves, _settle_axes, _shown_unit, _sketch_unit, _tangent_centres, select_sketch_loops, with_centres, profile_loops, revolve_axes, revolve_axis_options, _loops, _arc_ends, _inside, extrude_kind, walled_extrudes)  # noqa: E402,F401


# the design writer lives in design.py; imported last, after the reader modules it
# depends on (planes, sketchread, solidevidence) are loaded
_DESIGN_EXPORTS = frozenset((
    "FLIP_SQUARE", "_offset_constraints", "_relation_constraints_mode", "_sweep_perp_profile",
    "design", "design_tail", "extrude_feature", "face_sketch", "param_name",
    "relation_constraints", "sketch_constraints", "sketch_feature",
))


def __getattr__(name):
    # The writer imports the reader types above. Delay the compatibility
    # exports so either module can be imported first.
    if name in _DESIGN_EXPORTS:
        from importlib import import_module
        value = getattr(import_module(".design", __package__), name)
        globals()[name] = value
        return value
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


# Preserve the reader module's historical public exports for wildcard imports.
__all__ = [name for name in globals() if not name.startswith("_")] + [
    name for name in sorted(_DESIGN_EXPORTS) if not name.startswith("_")
]
