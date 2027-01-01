"""Read extrude end references and project them onto the sketch normal.

A reference plane or sketch point is not necessarily a face of the body built so
far. Parallel planes and points can be expressed as an axial distance. Every
candidate still goes through the ordinary solid comparison.
"""
import math
import re
import struct


def read_end_face(b, records, k, end, features):
    """Read the first surface of a single-face end reference, excluding its boundary."""
    from .features import _data_start

    start = next((i for i in range(k + 1, len(records))
                  if records[i].offset < end and records[i].cls == "moEndSpec_c"), None)
    if start is None:
        return None
    limit = next((i for i in range(start + 1, len(records))
                  if records[i].offset >= end or records[i].cls in ("moEndSpec_c", "moFromEndSpec_c")),
                 len(records))
    inside = records[start + 1:limit]
    face_index = next((i for i, r in enumerate(inside) if r.cls == "moFaceRef_c"), None)
    declared = next((r for r in records if r.cls == "moSingleFaceRef_w"), None)
    if face_index is None or declared is None or face_index + 2 >= len(inside):
        return None
    p = _data_start(b, declared)
    signature = b[p:p + 6]
    if len(signature) != 6:
        return None
    face = inside[face_index]
    found = False
    for r in inside[:face_index]:
        if r.cls == "moSingleFaceRef_w":
            p = _data_start(b, r)
        elif r.cls.startswith("pre"):
            p = r.offset - 2
        else:
            continue
        if (p < 0 or p + 72 != face.offset or b[p:p + 6] != signature or b[p + 4:p + 6] != b"\x02\x00"
                or b[p + 6:p + 11] != bytes(5) or p + 19 > len(b)):
            continue
        ident, repeated = struct.unpack_from("<II", b, p + 11)
        if ident and ident == repeated:
            found = True
            break
    if not found:
        return None
    rep, fr = inside[face_index + 1:face_index + 3]
    if rep.cls in ("moFromSktEntSurfIdRep_c", "moFromSktEnt3IntSurfIdRep_c"):
        side = True
    elif rep.cls in ("moEndFaceSurfIdRep_c", "moEndFace3IntSurfIdRep_c"):
        side = False
    else:
        return None
    if fr.cls != "moFR_c" or fr.offset != _data_start(b, rep) + 2:
        return None
    p = _data_start(b, fr)
    if p + 18 > len(b) or b[p:p + 2] != b"\x27\x01":
        return None
    fid = struct.unpack_from("<I", b, p + 2)[0]
    v, tail = struct.unpack_from("<II", b, p + 10)
    if (not 0 < fid < 65536 or v >= 65536 or (not side and (v > 1 or not (tail < 16 or tail == 100000)))
            or sum(f.fid == fid and f.kind in ("boss", "cut") for f in features) != 1):
        return None
    return ("side" if side else "end", fid, v)


def read_end_reference(b, records, k, end, by_id):
    from .features import _data_start
    from .planes import _plane_record

    start = next((i for i in range(k + 1, len(records))
                  if records[i].offset < end and records[i].cls == "moEndSpec_c"), None)
    if start is None:
        return None, None
    inside = []
    for r in records[start + 1:]:
        if r.offset >= end or r.cls in ("moEndSpec_c", "moFromEndSpec_c"):
            break
        inside.append(r)
    for i, r in enumerate(inside):
        if r.cls == "moPlaneRef_w" and i + 1 < len(inside) and inside[i + 1].cls == "moCompRefPlane_c":
            p = inside[i + 1]
            got = _plane_record(b, p.offset, p.new_class)
            if got and got[0] in by_id:
                return by_id[got[0]], None
        if r.cls == "moPointRef_w" and i + 2 < len(inside):
            comp = inside[i + 1]
            point = next((x for x in inside[i + 2:i + 5] if x.cls == "sgPointHandle"), None)
            if comp.cls != "moCompSketchEntHandle_c" or point is None:
                continue
            p, q = _data_start(b, comp), _data_start(b, point)
            # The component handle names the sketch; the point handle repeats
            # its local point id. Reject other layouts instead of guessing.
            if (p + 85 > len(b) or q + 18 > len(b) or b[p + 2:p + 4] != b"\x02\x00"
                    or b[q:q + 6] != b"\x00\x00\xff\xff\xff\xff"):
                continue
            sketch_id = struct.unpack_from("<I", b, p + 81)[0]
            point_id = struct.unpack_from("<I", b, q + 10)[0]
            if point_id == struct.unpack_from("<I", b, q + 14)[0] and 0 < sketch_id < 65536 and point_id < 65536:
                return None, (sketch_id, point_id)
    return None, None


# A sketch point named by an end spec: the sketch's feature id, a stamp, the handle's class tag, a
# u16, then the point's id and a 1. The point's place in the model follows.
_POINT = re.compile(rb"(....)....(..)..\xff{4}\x00{4}....\x01\x00{7}", re.S)


def read_end_points(b, records, k, end, sketch_ids):
    """Where the points an extrusion ends at lie in the model (metres), from its end spec: one
    for one direction, two (the first direction's, then the second's) where both end at a point.
    [] where they aren't read whole. Needs none of the class numbers after the end spec."""
    from .features import _data_start

    i = next((i for i in range(k + 1, len(records))
              if records[i].offset < end and records[i].cls == "moEndSpec_c"), None)
    if i is None:
        return []
    s = _data_start(b, records[i])
    limit = next((r.offset for r in records[i + 1:] if r.cls in ("moEndSpec_c", "moFromEndSpec_c")), end)
    limit = min(limit, end, len(b))
    if s + 24 > limit:
        return []
    one_way, kind, second = struct.unpack_from("<H", b, s + 2)[0], *struct.unpack_from("<II", b, s + 16)
    if kind != 3 or one_way > 1 or (not one_way and second != 3):
        return []
    points = []
    for m in _POINT.finditer(b, s + 24, limit):
        sketch, tag = struct.unpack("<I", m[1])[0], struct.unpack("<H", m[2])[0]
        if sketch not in sketch_ids or not tag & 0x8000:
            continue
        # (files of older versions have 12 bytes less before the place)
        places = [struct.unpack_from("<3d", b, m.start() + at) for at in (72, 84) if m.start() + at + 24 <= limit]
        places = [p for p in places if all(x == 0 or 1e-30 < abs(x) < 1e3 for x in p)]
        if len(places) != 1:
            return []
        points.append(places[0])
    return points if len(points) == (1 if one_way else 2) else []


def settle_end_points(feats):
    """An extrusion that ends at a point each way, on opposite sides of its sketch, is one of two
    depths. One that ends at a single point keeps it for `target_spans`."""
    for f in feats:
        if f.end_type != 3 or len(f.end_points) != 2:
            continue
        profile = next((x for x in feats if x.name == f.profile and x.sketch), None)
        for axes, origin, *_ in profile.sketch.planes if profile else ():
            one, two = (sum((p[i] - origin[i]) * axes[2][i] for i in range(3)) * 1000 for p in f.end_points)
            if min(abs(one), abs(two)) > 1e-6 and (one > 0) != (two > 0):
                f.end_type, f.both_ways, f.depth_mm = 0, True, abs(one)
                f.depth_sides_mm = [("D1", 1 if one > 0 else -1, abs(one)), ("D2", 1 if two > 0 else -1, abs(two))]
                break


def _frame(sketch, choices, name):
    if not sketch or not sketch.planes:
        return None
    return sketch.planes[min(choices.get(name, 0), len(sketch.planes) - 1)][:2]


def next_spans(f, feats, choices, faces):
    """Lengths to parallel faces for an up-to-next extrusion.

    The caller tests each candidate against the saved solid. A parallel face may
    lie outside the swept profile, so distance alone cannot select the end.
    """
    if f.end_type != 2:
        return []
    profile = next((x for x in feats if x.name == f.profile), None)
    frame = _frame(profile.sketch, choices, profile.name) if profile else None
    if not frame:
        return []
    axes, origin = frame
    normal = axes[2]
    dot = lambda a, b: sum(x * y for x, y in zip(a, b))
    out = []
    for face in faces:
        n, p = face.get("plane_normal"), face.get("point")
        if not n or not p or len(n) != 3 or len(p) != 3:
            continue
        norm = math.sqrt(dot(n, n))
        if norm < 1e-12 or abs(abs(dot(n, normal)) / norm - 1.0) > 1e-8:
            continue
        signed = dot([p[k] - origin[k] * 1000 for k in range(3)], normal)
        if not math.isfinite(signed) or abs(signed) < 1e-6:
            continue
        direction, span = ("positive" if signed > 0 else "negative"), abs(signed)
        if not any(d == direction and abs(v - span) < 1e-6 for d, v in out):
            out.append((direction, span))
    return sorted(out, key=lambda item: item[1])


def curved_face_points(f, faces):
    """Candidate To Object picks on analytic curved faces of the rebuilt prefix.

    A surface pick allows SolidCraft to trim the extrusion to that surface.
    The caller still checks the full solid against the reference. Limit the
    search to the explicit surface/offset end conditions and distinct picks.
    """
    if f.end_type not in (4, 5):
        return []
    points, seen = [], set()
    for face in faces:
        if face.get("surface_type") not in ("cylinder", "cone", "sphere", "torus"):
            continue
        p = face.get("point")
        if not isinstance(p, (tuple, list)) or len(p) != 3 or not all(
                isinstance(x, (float, int)) and math.isfinite(x) for x in p):
            continue
        key = tuple(round(x, 9) for x in p)
        if key in seen:
            continue
        seen.add(key)
        points.append(tuple(p))
        if len(points) == 8:
            break
    return points


def target_spans(f, feats, choices):
    """Possible positive axial spans for a named point or parallel plane."""
    if f.end_type not in (3, 4, 5) or not (f.end_plane or f.end_point or f.end_points):
        return []
    profile = next((x for x in feats if x.name == f.profile), None)
    frame = _frame(profile.sketch, choices, profile.name) if profile else None
    if not frame:
        return []
    axes, origin = frame
    normal = axes[2]
    dot = lambda a, b: sum(x * y for x, y in zip(a, b))
    targets = []
    if f.end_point:
        sid, pid = f.end_point
        source = next((x for x in feats if x.fid == sid and x.sketch), None)
        sf = _frame(source.sketch, choices, source.name) if source else None
        if sf and pid in source.sketch.points:
            (sx, sy, _), so = sf
            x, y = source.sketch.points[pid]
            targets.append(tuple(so[k] + x * sx[k] + y * sy[k] for k in range(3)))
    if f.end_type == 3 and len(f.end_points) == 1:
        targets.append(f.end_points[0])
    if f.end_plane:
        (px, py, pn), t = f.end_plane
        if abs(abs(dot(pn, normal)) - 1.0) < 1e-8:
            # Plane records can carry translation in the plane frame. Keep the
            # stored translation as another candidate for layouts using model
            # coordinates. The rebuild gate decides between the two.
            targets.append(tuple(t))
            targets.append(tuple(t[0] * px[k] + t[1] * py[k] + t[2] * pn[k] for k in range(3)))
    out = []
    for target in targets:
        signed = dot(tuple(target[k] - origin[k] for k in range(3)), normal) * 1000.0
        if not math.isfinite(signed) or abs(signed) < 1e-6:
            continue
        direction = "positive" if signed > 0 else "negative"
        distance = abs(signed)
        offsets = [0.0] if f.end_type != 5 else [-float(f.depth_mm or 0), float(f.depth_mm or 0)]
        for offset in offsets:
            span = distance + offset
            if span > 1e-6 and not any(d == direction and abs(v - span) < 1e-6 for d, v in out):
                out.append((direction, span))
    return out
