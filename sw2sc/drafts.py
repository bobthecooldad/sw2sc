"""Record-backed candidates for planar drafts of an extrude's side faces."""
import math
import re
import struct
from itertools import combinations
from itertools import product

_FACE_HEADER = re.compile(rb"[\x00-\xff][\x80-\xff][\x00-\xff][\x00-\xff]"
                          rb"\x02\x00\x00\x00\x40\x00\x00(.{4})\1", re.S)


def _move_direction(b, start, end, tags):
    """Return the mode and the start of a line reference's payload, if any."""
    first_face = _FACE_HEADER.search(b, start, end)
    end = first_face.start() if first_face else end

    def locate(name, lo, hi):
        at = b.find(name.encode("ascii"), lo, hi)
        if at >= 0:
            return at, len(name)
        for tag, cls in tags.items():
            if cls == name and 0 <= tag <= 0xffff:
                at = b.find(struct.pack("<H", tag), lo, hi)
                if at >= 0:
                    return at, 2
        return None

    direction = locate("moDirectionSpec_c", start, end)
    if direction is None:
        return "offset", None
    after = sum(direction)
    line = locate("moLineRef_w", after, min(end, after + 64))
    return ("translate", sum(line)) if line else ("unsupported", None)


def move_mode(b, start, end, tags):
    """Distinguish a recorded line-directed translation from a face offset."""
    return _move_direction(b, start, end, tags)[0]


def _translation_offsets(selected):
    """Represent orthogonal planar translations using the parallel faces only.

    A plane translated along itself is unchanged. The direction reference is
    still unresolved, so try each selected plane's normal as the axis. Oblique
    planes and opposing outward normals cannot be expressed by one offset.
    """
    normals = [face.get("plane_normal") for face in selected]
    if any(not isinstance(n, (list, tuple)) or len(n) != 3 or
           not all(math.isfinite(v) for v in n) or abs(sum(v*v for v in n) - 1) > 1e-6
           for n in normals):
        return []
    out, seen = [], set()
    for axis in normals:
        dots = [sum(a*b for a, b in zip(axis, n)) for n in normals]
        if any(min(abs(d), abs(abs(d) - 1)) > 1e-6 for d in dots):
            continue
        signs = {1 if d > 0 else -1 for d in dots if abs(d) > 0.5}
        if len(signs) != 1:
            continue
        points = [face["point"] for face, d in zip(selected, dots) if abs(d) > 0.5]
        key = tuple(tuple(p) for p in points)
        if key not in seen:
            seen.add(key)
            out.extend((points, sign) for sign in (1, -1))
    return out


def move_selection(b, start, end, features, tags=None):
    """Read the first face reference in each Move Face selection wrapper.

    The remaining references describe neighbouring faces. Face numbers are
    local to their source feature and are not SolidCraft curve numbers.
    """
    from .sketchread import _FACE_REF
    _, direction_payload = _move_direction(b, start, end, tags or {})
    # The direction's line reference can contain the same wrapper as a selected
    # face. Its payload begins immediately after the line class or class tag.
    headers = [h for h in _FACE_HEADER.finditer(b, start, end) if h.start() != direction_payload]
    if not 1 <= len(headers) <= 16 or len({h.group(1) for h in headers}) != 1:
        return ()
    earlier = {f.fid for f in features if f.offset < start and f.kind in ("boss", "cut")}
    selected = []
    for i, h in enumerate(headers):
        hi = min(headers[i + 1].start() if i + 1 < len(headers) else end, h.start() + 140)
        m = _FACE_REF.search(b, h.end(), hi)
        if m is None:
            return ()
        fid = struct.unpack("<I", m.group(3))[0]
        value, tail = struct.unpack("<II", m.group(4) + m.group(5))
        if fid not in earlier or value >= 0x8000:
            return ()
        selected.append((fid, value, value <= 1 and (tail < 16 or tail == 100000)))
    return tuple(selected) if len(set(selected)) == len(selected) else ()


def move_candidates(f, features, prefix, faces):
    """Bounded planar face sets on the rebuilt prefix for an offset operation.

    Each source and the number of selected faces must agree with the record.
    Both offset directions are checked by the normal rebuild verification.
    """
    if not f.move_selection:
        return []
    originals = {x.fid: x for x in features}
    built = {x.get("name"): x.get("id") for x in prefix.get("features", [])}
    groups = {}
    for fid, number, is_end in f.move_selection:
        original = originals.get(fid)
        ident = built.get(original.name) if original else None
        if ident is None:
            return []
        groups.setdefault((ident, is_end), []).append(number)
    options, total = [], 1
    for (ident, is_end), numbers in sorted(groups.items()):
        count = len(numbers)
        stem = f"F{ident}:"
        available = []
        for face in faces:
            name = face.get("name", "")
            if not name.startswith(stem) or not face.get("plane_normal") or not face.get("point"):
                continue
            kind = name[len(stem):].split(":", 1)[0].split("#", 1)[0]
            if (is_end and kind in ("start", "top", "bottom", "end")) or (not is_end and kind == "side"):
                available.append(face)
        available.sort(key=lambda x: x["name"])
        if count > len(available):
            return []
        total *= math.comb(len(available), count)
        if total > 512:
            return []
        choices = list(combinations(available, count))
        if not is_end:
            def score(group):
                # Curve numbers are only a search order. The rebuilt solid
                # decides whether a candidate is accepted.
                ids = [int(m.group(1)) if (m := re.search(r":side:[A-Za-z]+(\d+)", x["name"])) else 0
                       for x in group]
                return sum(abs(a - b) for a, b in zip(sorted(ids), sorted(numbers)))
            choices.sort(key=score)
        options.append(choices)
    selections = [[face for group in choice for face in group] for choice in product(*options)]
    if getattr(f, "move_translation", False):
        out, seen = [], set()
        for selected in selections:
            for points, sign in _translation_offsets(selected):
                key = tuple(tuple(p) for p in points), sign
                if key not in seen:
                    seen.add(key)
                    out.append((points, sign))
        return out[:1024]
    return [([face["point"] for face in selected], sign)
            for selected in selections for sign in (1, -1)]


def _extrude_end_planes(feature, prefix):
    """The two planes of a blind extrude, including ends no longer on the body."""
    extent = feature.get("extent", {})
    if (feature.get("type") != "extrude" or extent.get("convention") != "total_distance"
            or extent.get("through_all") or "to" in extent or "distance2" in extent
            or "start_offset" in extent or extent.get("direction") not in ("positive", "negative", "symmetric")):
        return []
    sketch = next((x for x in prefix["features"] if x["id"] == feature.get("sketch")
                   and x.get("type") == "sketch"), None)
    plane = (sketch or {}).get("plane", {}).get("plane", {})
    origin, x, y = (plane.get(k) for k in ("origin", "x_dir", "y_dir"))
    if not all(isinstance(v, list) and len(v) == 3 for v in (origin, x, y)):
        return []
    expr = extent.get("distance")
    param = next((p.get("expr") for p in prefix.get("params", []) if p.get("name") == expr), expr)
    try:
        distance = float(param)
        normal = [x[1]*y[2] - x[2]*y[1], x[2]*y[0] - x[0]*y[2], x[0]*y[1] - x[1]*y[0]]
        if (not all(math.isfinite(v) for v in origin + x + y + normal + [distance])
                or distance <= 0 or abs(sum(v*v for v in x) - 1) > 1e-6
                or abs(sum(v*v for v in y) - 1) > 1e-6 or abs(sum(a*b for a, b in zip(x, y))) > 1e-6):
            return []
    except (TypeError, ValueError):
        return []
    direction = extent["direction"]
    offsets = (-distance/2, distance/2) if direction == "symmetric" else (
        0.0, distance if direction == "positive" else -distance)
    return [{"point": [origin[i] + t*normal[i] for i in range(3)], "plane_normal": normal}
            for t in offsets]


_NEUTRAL_BLOCK = struct.pack("<4d", -1, 1, 1, -1)


def recorded_draft(b, start, end):
    """Read a neutral-plane draft whose record gives its whole geometry.

    The neutral face's wrapper ends in a plane block: bounds, origin, outward
    normal, a reversed-direction word and the number of drafted faces. After
    the last wrapper comes that many points, one on each drafted face, in model
    space. Returns (points mm, origin mm, pull, source feature ids), or None
    unless the count, the wrappers and exactly one point list agree.
    """
    from .sketchread import _FACE_REF
    end = min(end, len(b))
    headers = list(_FACE_HEADER.finditer(b, start, end))
    if len(headers) < 2 or len({h.group(1) for h in headers}) != 1:
        return None
    q = b.find(_NEUTRAL_BLOCK, headers[0].end(), headers[1].start())
    if q < 0 or q + 155 > headers[1].start():
        return None
    origin, normal = struct.unpack_from("<3d", b, q + 32), struct.unpack_from("<3d", b, q + 56)
    reverse, form, one = (struct.unpack_from("<I", b, q + at)[0] for at in (138, 143, 149))
    count = struct.unpack_from("<H", b, q + 153)[0]
    # Only this form (3) has been seen; another kind of draft may use the block differently.
    if (reverse > 1 or form != 3 or one != 1 or not 1 <= count <= 255 or len(headers) != count + 1
            or not all(math.isfinite(v) and abs(v) < 1000 for v in origin + normal)
            or abs(sum(v * v for v in normal) - 1) > 1e-6):
        return None
    sources = []
    for i, h in enumerate(headers[1:], 1):
        # (a face named from a cylinder starts 120 bytes in, so its 24 bytes end past 140)
        m = _FACE_REF.search(b, h.end(), min(headers[i + 1].start() if i < count else end, h.start() + 160))
        if m is None:
            return None
        sources.append(struct.unpack("<I", m.group(3))[0])
    for zeros in (16, 12):      # the list's count follows 16 zero bytes, in some files 12 (all from SolidWorks 2012)
        lists, mark, at = [], bytes(zeros) + struct.pack("<I", count), headers[-1].end()
        while (at := b.find(mark, at, end)) >= 0:
            p = at + len(mark)
            at += 1
            if p + 24 * count > end:
                break
            points = [struct.unpack_from("<3d", b, p + 24 * k) for k in range(count)]
            if (all(math.isfinite(v) and abs(v) < 1000 for pt in points for v in pt)
                    and all(max(map(abs, pt)) > 1e-7 for pt in points) and len(set(points)) == count):
                lists.append(points)
        if lists:
            break
    if len(lists) != 1:
        return None
    sign = -1.0 if reverse else 1.0
    return ([[v * 1000 + 0.0 for v in pt] for pt in lists[0]], [v * 1000 + 0.0 for v in origin],
            [sign * v + 0.0 for v in normal], sources)


def recorded_faces(f, features, prefix, faces):
    """Other picks for a recorded draft of one face whose point misses the body.

    A later mirror can leave the point on its copy of the same plane. The
    source feature's faces on that plane are offered, nearest the neutral
    plane first.
    """
    points, origin, pull, sources = f.draft_record
    original = next((x for x in features if x.fid == sources[0]), None)
    built = next((x for x in prefix["features"] if original and x.get("name") == original.name), None)
    if len(points) != 1 or built is None:
        return []
    found = []
    for x in faces:
        n, q = x.get("plane_normal"), x.get("point")
        if not n or not q or not x.get("name", "").startswith(f"F{built['id']}:"):
            continue
        if (abs(sum(a * (b - c) for a, b, c in zip(n, points[0], q))) > 1e-4
                or max(abs(b - c) for b, c in zip(points[0], q)) < 1e-9):
            continue
        middle = x.get("centroid") or q
        found.append((round(abs(sum(a * (b - c) for a, b, c in zip(pull, middle, origin))), 6), x["name"], q))
    return [([q], origin, pull) for _far, _name, q in sorted(found, key=lambda x: x[:2])[:4]]


def planar_selection(b, start, end, features):
    """Read one neutral end and side selections on an earlier extrude.

    Each face wrapper starts with its selected face, followed by adjacent-face
    references. Only the first reference in each wrapper is used. The caller
    checks that the selected sides account for the whole planar side set.
    """
    from .sketchread import _FACE_REF
    headers = list(_FACE_HEADER.finditer(b, start, end))
    if not 2 <= len(headers) <= 33 or len({h.group(1) for h in headers}) != 1:
        return None
    earlier = {f.fid: f for f in features if f.offset < start and f.kind in ("boss", "cut")}
    selected = []
    for i, h in enumerate(headers):
        hi = min(headers[i + 1].start() if i + 1 < len(headers) else end, h.start() + 140)
        for m in _FACE_REF.finditer(b, h.end(), hi):
            fid = struct.unpack("<I", m.group(3))[0]
            v, nxt = struct.unpack("<II", m.group(4) + m.group(5))
            if fid in earlier and v < 0x8000:
                selected.append((fid, v, v <= 1 and (nxt < 16 or nxt == 100000)))
                break
        else:
            return None
    ends = [r for r in selected if r[2]]
    sides = [r for r in selected if not r[2]]
    if len(ends) != 1 or not sides or len({f for f, _v, _end in sides}) != 1:
        return None
    if len({v for _f, v, _end in sides}) != len(sides):
        return None
    return sides[0][0], len(sides), ends[0][0]


def planar_candidates(f, features, prefix, faces):
    """Try both pull directions and the ends of the recorded neutral source.

    The rebuilt prefix supplies the actual face points. Selection count and
    perpendicularity must agree before any candidate is offered.
    """
    if not f.draft_selection:
        return []
    source, count, neutral = f.draft_selection
    original = next((x for x in features if x.fid == source), None)
    neutral_original = next((x for x in features if x.fid == neutral), None)
    built = next((x for x in prefix["features"] if original and x.get("name") == original.name), None)
    neutral_built = next((x for x in prefix["features"] if neutral_original and x.get("name") == neutral_original.name), None)
    if built is None or neutral_built is None:
        return []
    stem = f"F{built['id']}:"
    neutral_stem = f"F{neutral_built['id']}:"
    side = [x for x in faces if x.get("name", "").startswith(stem + "side:")
            and x.get("plane_normal") and x.get("point")]
    ends = [x for x in faces if x.get("name", "").startswith(neutral_stem)
            and x["name"][len(neutral_stem):].split(":", 1)[0] in ("start", "top", "bottom", "end")]
    if not ends:
        ends = _extrude_end_planes(neutral_built, prefix)
        # A consumed neutral face can be inherited from the side's extrusion.
        # Its own end planes are independently known from the rebuilt sketch.
        # Try them as well, retaining the named source's planes for verification.
        if ends and source != neutral:
            adjacent = _extrude_end_planes(built, prefix)
            def same_plane(a, b):
                n, m = a["plane_normal"], b["plane_normal"]
                return (abs(abs(sum(x*y for x, y in zip(n, m))) - 1) < 1e-6
                        and abs(sum((x-y)*z for x, y, z in zip(a["point"], b["point"], n))) < 1e-6)
            ends = adjacent + [e for e in ends if not any(same_plane(e, a) for a in adjacent)]
    if count > len(side) or not ends or math.comb(len(side), count) > 8:
        return []
    out = []
    for group in combinations(side, count):
        for e in ends:
            n, point = e.get("plane_normal"), e.get("point")
            if not n or not point or abs(sum(v*v for v in n) - 1) > 1e-6:
                continue
            if any(abs(sum(a*b for a, b in zip(n, x["plane_normal"]))) > 1e-6 for x in group):
                continue
            for sign in (1, -1):
                pull = [sign * v for v in n]
                if all(math.isfinite(v) for v in pull + list(point)):
                    out.append(([x["point"] for x in group], point, pull))
    return out
