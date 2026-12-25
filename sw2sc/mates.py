"""Read mate records and their saved planes or axes from an assembly stream."""
from __future__ import annotations

import math
import re
import struct
from collections import Counter
from dataclasses import dataclass, field

from . import archive


@dataclass
class Entity:
    kind: str
    component: str | None
    face: str | None
    point: tuple
    dir: tuple
    radius: float | None = None


@dataclass
class Mate:
    kind: str
    name: str
    entities: list[Entity] = field(default_factory=list)
    classes: list[str] = field(default_factory=list)
    instances: list[str] = field(default_factory=list)
    value: float | None = None
    legacy_planes: list[tuple[int, int, int]] = field(default_factory=list)
    legacy_circle_cylinder: tuple | None = None
    legacy_owners: dict[tuple[int, int, int], str] = field(default_factory=dict)
    legacy_owner_error: str | None = None


def _legacy_face_at(b, record):
    """Read the selected face identity before its neighboring-face records."""
    def word(i):
        return struct.unpack_from("<H", b, i)[0]

    def after(i):
        tag = word(i)
        if tag == 0xffff:
            n = word(i + 4)
            name = b[i+6:i+6+n]
            if not 0 < n <= 64 or len(name) != n or not all(chr(c).isalnum() or c == 95 for c in name):
                raise ValueError
            return i + 6 + n
        if tag & 0x8000:
            return i + 2
        raise ValueError

    try:
        start = after(record.offset) if record.new_class else record.offset + 2
        at = b.find(struct.pack("<dd", 1e100, 1e100), start, start + 64)
        if at < 0 or word(at + 16) != 0:
            return None
        surface = after(at + 18)
        if word(surface) != 0:
            return None
        external = after(surface + 2)
        tag = word(external)
        if tag < 0x8000:
            if not tag:
                return None
            key_at = external + 2
        else:
            i = after(external) + 2
            if word(i - 2) & 0x8000 == 0:
                return None
            strings = 0
            for _ in range(8):
                i = b.find(b"\xff\xfe\xff", i, i + 2048)
                if i < 0:
                    return None
                if b[i:i+3] != b"\xff\xfe\xff" or b[i+3] == 255:
                    return None
                strings += bool(b[i+3])
                i += 4 + b[i+3] * 2
                if strings == 3:
                    break
            if strings != 3:
                return None
            key_at = i + 12
        feature, stamp, local = struct.unpack_from("<III", b, key_at)
        return ((feature, stamp, local), key_at + 12, external) if 0 < feature < 0x7fff and stamp and local < 0x1000000 else None
    except (IndexError, ValueError, struct.error):
        return None


def _legacy_face(b, record):
    result = _legacy_face_at(b, record)
    return result[0] if result else None


def saved_path(path):
    """Normalize a complete saved Windows path without resolving it on this machine."""
    if not isinstance(path, str):
        return None
    path = path.replace("/", "\\").lower()
    if len(path) >= 3 and path[0].isascii() and path[0].isalpha() and path[1:3] == ":\\":
        prefix, rest = path[:3], path[3:]
    elif path.startswith("\\\\"):
        prefix, rest = "\\\\", path[2:]
    else:
        return None
    parts = [p for p in rest.split("\\") if p]
    if not parts or any(p in (".", "..") for p in parts):
        return None
    return prefix + "\\".join(parts)


def provenance_alias(sw, current):
    """Accept a saved old path only when both headers and the biography corroborate it."""
    current = saved_path(current)
    a = sw.streams.get("Contents/Config-0-ModelHeader")
    b = sw.streams.get("Header2")
    bio = sw.streams.get("_MO_VERSION_11000/Biography")
    if not current or not a or a != b or not bio:
        return None
    header = [text for _, text in _texts(a)]
    paths = [(i, saved_path(t)) for i, t in enumerate(header) if saved_path(t) and saved_path(t).endswith(".sldprt")]
    if len(paths) != 1:
        return None
    i, old = paths[0]
    stem = old.rsplit("\\", 1)[-1][:-7]
    if old == current or i+1 >= len(header) or header[i+1].lower() != stem:
        return None
    history = [p for _, t in _texts(bio) if (p := saved_path(t)) and p.endswith(".sldprt")]
    return old if len(history) >= 3 and history[-3:] == [old, old, current] else None


def _legacy_external_objects(b, recs):
    """Read explicit external paths and strictly corroborated reused object IDs.

    The general record scanner can drift. Reused IDs require a complete ordered match
    between raw class-tag definitions and the IDs in structurally checked FR records.
    """
    direct, first, class_tags = {}, [], set()
    for r in recs:
        if r.cls != "moExtObject_c":
            continue
        try:
            tag = struct.unpack_from("<H", b, r.offset)[0]
            if r.new_class:
                n = struct.unpack_from("<H", b, r.offset+4)[0]
                if tag != 0xffff or b[r.offset+6:r.offset+6+n] != b"moExtObject_c":
                    continue
                i = r.offset + 6 + n
            else:
                if tag < 0x8000 or tag == 0xffff:
                    continue
                i = r.offset + 2
            if struct.unpack_from("<H", b, i)[0] & 0x8000 == 0:
                continue
            i += 2  # Base object tag, followed by the saved strings.
            strings = []
            for _ in range(3):
                if strings:
                    i = b.find(b"\xff\xfe\xff", i, i+256)
                if b[i:i+3] != b"\xff\xfe\xff" or b[i+3] == 255:
                    raise ValueError
                n = b[i+3]
                strings.append(b[i+4:i+4+2*n].decode("utf-16le", "strict"))
                if i+4+2*n > len(b):
                    raise ValueError
                i += 4+2*n
            path = saved_path(strings[0])
            if not path or not path.endswith(".sldprt"):
                continue
            direct[r.offset] = path
            if r.new_class:
                first.append((r.offset, r.number-1, path))
            else:
                class_tags.add(tag & 0x7fff)
        except (IndexError, ValueError, UnicodeError, struct.error):
            continue
    by_id = {}
    if len(first) == 1 and len(class_tags) == 1:
        offset, estimated_class, _path = first[0]
        tag = next(iter(class_tags))
        if not 0 < tag < 0x7fff or tag != estimated_class:
            return direct, {}
        # Every occurrence of the external class tag must be an independently parsed
        # definition. Incidental byte matches make the whole reused-ID map unusable.
        ext_tag = struct.pack("<H", 0x8000 | tag)
        positions, at = set(), 0
        while (at := b.find(ext_tag, at)) >= 0:
            positions.add(at)
            at += 1
        definitions = sorted(direct)
        fr = [r for r in recs if r.cls == "moFR_c" and r.new_class]
        if (len(fr) != 1 or not definitions or definitions[0] != offset or
                positions != set(definitions[1:]) or
                fr[0].offset + 6 + len("moFR_c") != offset or not 0 < fr[0].number-1 < 0x7fff):
            return direct, {}
        if b[fr[0].offset+6:offset] != b"moFR_c":
            return direct, {}
        fr_tag = struct.pack("<H", 0x8000 | (fr[0].number-1))
        first_use, at = {}, 0
        try:
            while (at := b.find(fr_tag, at)) >= 0:
                if at < fr[0].offset:
                    return direct, {}
                ptr = struct.unpack_from("<H", b, at+2)[0]
                if ptr == (0x8000 | tag):
                    if at+2 not in direct:
                        return direct, {}
                elif 0 < ptr < 0x8000:
                    feature, stamp, local = struct.unpack_from("<III", b, at+4)
                    if not 0 < feature < 0x7fff or not stamp or local >= 0x1000000:
                        return direct, {}
                    first_use.setdefault(ptr, at+2)
                else:
                    return direct, {}
                at += 1
        except struct.error:
            return direct, {}
        ids = sorted(set(first_use) | {tag+1})
        if (len(ids) != len(definitions) or ids[0] != tag+1 or
                any(i in first_use and first_use[i] <= d for i, d in zip(ids, definitions))):
            return direct, {}
        by_id = {i: (d, direct[d]) for i, d in zip(ids, definitions)}
    return direct, by_id


def _legacy_owners(b, recs, start, stop, keys, circle, external):
    direct, by_id = external
    found = {}
    for r in recs:
        if not start <= r.offset < stop or r.cls not in ("moFaceRef_c", "moEdgeRef_c"):
            continue
        ref = _legacy_face_at(b, r)
        if not ref:
            continue
        key, _, at = ref
        if key not in keys:
            continue
        path = direct.get(at)
        if path is None:
            tag = struct.unpack_from("<H", b, at)[0]
            obj = by_id.get(tag)
            if obj and obj[0] < at:
                path = obj[1]
        found.setdefault(key, set()).add(path)
        if circle and r.cls == "moEdgeRef_c" and key == circle[0][0]:
            found.setdefault(circle[0][1], set()).add(path)
    return {key: next(iter(paths)) for key, paths in found.items() if len(paths) == 1 and None not in paths}


def _legacy_circle_cylinder(b, recs, start, stop):
    wrappers = [(i, r.cls) for i, r in enumerate(recs) if start <= r.offset < stop
                and r.cls in ("moPlaneRef_w", "moCircleRef_w", "moCylinderRef_w")]
    if len(wrappers) != 2 or {w[1] for w in wrappers} != {"moCircleRef_w", "moCylinderRef_w"}:
        return None
    def face_in(kind, cls):
        i = next(i for i, w in wrappers if w == kind)
        for r in recs[i+1:]:
            if r.offset >= stop or r.cls in ("moPlaneRef_w", "moCircleRef_w", "moCylinderRef_w"):
                break
            if r.cls == cls:
                return r
        return None
    edge, face = face_in("moCircleRef_w", "moEdgeRef_c"), face_in("moCylinderRef_w", "moFaceRef_c")
    if not edge or not face or not (first := _legacy_face_at(b, edge)) or not (cyl := _legacy_face(b, face)):
        return None
    a, end, _ = first
    try:
        w = struct.unpack_from("<4H", b, end)
        previous = struct.unpack_from("<4H", b, end - 20)
        if (not w[0] & 0x8000 or w[1] or not w[2] & 0x8000 or not 0 < w[3] < 0x8000
                or (w[0], w[2], w[3]) != (previous[0], previous[2], previous[3])):
            return None
        f, stamp, local = struct.unpack_from("<III", b, end + 8)
        second = (f, stamp, local)
        if not 0 < f < 0x7fff or not stamp or local >= 0x1000000 or a == second:
            return None
        return (a, second), cyl
    except struct.error:
        return None


def _legacy_planes(b, recs, start, stop):
    out = []
    for i, r in enumerate(recs):
        if not start <= r.offset < stop or r.cls != "moPlaneRef_w":
            continue
        for f in recs[i+1:]:
            if f.offset >= stop or f.cls in ("moPlaneRef_w", "moCircleRef_w", "moCylinderRef_w"):
                break
            if f.cls == "moFaceRef_c":
                key = _legacy_face(b, f)
                if key is not None:
                    out.append(key)
                break
    return out


def _texts(b):
    out, i = [], 0
    while i + 4 <= len(b):
        if b[i:i + 3] == b"\xff\xfe\xff":
            n, at = b[i + 3], i + 4
            if n == 255 and i + 6 <= len(b):
                n, at = struct.unpack_from("<H", b, i + 4)[0], i + 6
            if n and at + 2 * n <= len(b):
                out.append((i, b[at:at + 2 * n].decode("utf-16le", "replace")))
                i = at + 2 * n
                continue
        i += 1
    return out


_NAMES = {
    "deckungsgleich": "Coincident", "coincident": "Coincident",
    "konzentrisch": "Concentric", "concentric": "Concentric",
    "abstand": "Distance", "distance": "Distance", "parallel": "Parallel",
    "senkrecht": "Perpendicular", "perpendicular": "Perpendicular",
    "winkel": "PlanarAngle", "angle": "PlanarAngle", "langloch": "Slot", "slot": "Slot",
    "symmetrisch": "Symmetric", "symmetric": "Symmetric", "tangential": "Tangent",
    "tangent": "Tangent", "sperren": "Lock", "lock": "Lock", "limitabstand": "LimitDistance",
    "limitdistance": "LimitDistance", "limitwinkel": "LimitPlanarAngle",
    "limitangle": "LimitPlanarAngle", "breite": "Width", "width": "Width",
}


def _kind(cls):
    return cls.removeprefix("moMate").removesuffix("_c").removesuffix("Dim")


def _named_kind(name):
    return _NAMES.get(re.sub(r"[0-9]+$", "", name.strip()).strip().lower())


def _tag_classes(classes, tagged):
    """Assign observed tags to class declarations in stream order."""
    tags = sorted({t for _, t, _ in tagged})
    classes = sorted(classes)
    if len(tags) > 512 or len(classes) > 512:
        return []
    by_tag = {t: [] for t in tags}
    for at, t, name in tagged:
        by_tag[t].append((at, name))
    best = [[0.] * (len(classes) + 1) for _ in range(len(tags) + 1)]
    how = [[0] * (len(classes) + 1) for _ in range(len(tags) + 1)]
    for j, t in enumerate(tags, 1):
        for k, (off, est, cls) in enumerate(classes, 1):
            score, h = best[j - 1][k], 1
            if best[j][k - 1] > score:
                score, h = best[j][k - 1], 2
            if all(at >= off for at, _ in by_tag[t]):
                votes = sum(_named_kind(n) == _kind(cls) for _, n in by_tag[t])
                candidate = best[j - 1][k - 1] + 1 + votes - 1e-7 * abs(t - est)
                if candidate > score:
                    score, h = candidate, 3
            best[j][k], how[j][k] = score, h
    assigned, j, k = {}, len(tags), len(classes)
    while j and k:
        h = how[j][k]
        if h == 1:
            j -= 1
        elif h == 2:
            k -= 1
        else:
            assigned[tags[j - 1]] = classes[k - 1][2]
            j, k = j - 1, k - 1
    return [(at, assigned[t]) for at, t, _ in tagged if t in assigned]


def _f64(b, at):
    if at < 0 or at + 8 > len(b):
        return None
    x = struct.unpack_from("<d", b, at)[0]
    return x if math.isfinite(x) else None


def _point_dir(b, at, cylinder=False):
    if at < 0 or at + (56 if cylinder else 48) > len(b):
        return None
    v = struct.unpack_from("<" + ("7d" if cylinder else "6d"), b, at)
    p, d = v[:3], v[3:6]
    if not all(math.isfinite(x) for x in v) or any(abs(x) >= 100 for x in p):
        return None
    if abs(math.sqrt(sum(x*x for x in d)) - 1) >= 1e-9:
        return None
    if cylinder and not 1e-7 < v[6] < 100:
        return None
    return p, d, v[6] if cylinder else None


def _geometry(b, recs):
    found = []
    for cls, cylinder in (("moAbsoluteRefPlnData_c", False), ("moRefCylinder_c", True)):
        decl = next((r for r in recs if r.new_class and r.cls == cls), None)
        if not decl:
            continue
        at = decl.offset + 6 + len(cls)
        delta = next((d for d in range(1000 if cylinder else 1) if _point_dir(b, at + d, cylinder)), None)
        if delta is None:
            continue
        p, d, r = _point_dir(b, at + delta, cylinder)
        found.append((decl.offset, "cylinder" if cylinder else "plane", p, d, r))
        hits = []
        for i in range(decl.offset + 1, max(decl.offset + 1, len(b) - 2 - delta)):
            if b[i + 1] < 128:
                continue
            tag = int.from_bytes(b[i:i + 2], "little")
            if tag == 0xffff or not -1000 <= (tag & 0x7fff) - (decl.number - 1) <= 150:
                continue
            geo = _point_dir(b, i + 2 + delta, cylinder)
            if geo:
                hits.append((tag, i, geo))
        counts = Counter(t for t, _, _ in hits)
        most = max(counts.values(), default=0)
        for t, i, (p, d, r) in hits:
            if counts[t] == most:
                found.append((i, "cylinder" if cylinder else "plane", p, d, r))
    return sorted(found, key=lambda x: x[0])


def read_stream(b: bytes) -> list[Mate]:
    if not b:
        return []
    recs = archive.records(b, resync=True)
    external = _legacy_external_objects(b, recs)
    classes = [(r.offset, r.number - 1, r.cls) for r in recs
               if r.new_class and r.cls.startswith("moMate") and "Analysis" not in r.cls]
    first = next((at + 6 + len(cls) for at, _, cls in classes
                  if b[at + 8 + len(cls):at + 11 + len(cls)] == b"\xff\xfe\xff"), None)
    if first is None:
        return []
    part = b[first:first + 2]
    found = [(at, cls) for at, _, cls in classes if b[at + 6 + len(cls):at + 11 + len(cls)] == part + b"\xff\xfe\xff"]
    class_offsets = {at for at, _, _ in classes}
    tagged = []
    cursor = 2
    while True:
        j = b.find(part + b"\xff\xfe\xff", cursor)
        if j < 0:
            break
        i, cursor = j - 2, j + 1
        if i in class_offsets or b[i + 1] < 128:
            continue
        ts = _texts(b[i + 4:min(i + 400, len(b))])
        if ts and ts[0][0] == 0 and re.fullmatch(r"D[0-9]*", ts[0][1]):
            continue
        tagged.append((i, int.from_bytes(b[i:i + 2], "little") & 0x7fff, ts[0][1] if ts else ""))
    found = sorted(found + _tag_classes(classes, tagged))
    geos = _geometry(b, recs)
    out = []
    for n, (start, cls) in enumerate(found):
        stop = found[n + 1][0] if n + 1 < len(found) else len(b)
        span, kind = b[start:stop], _kind(cls)
        ts = _texts(span)
        entities = []
        for at, gkind, p, d, radius in geos:
            if not start <= at < stop:
                continue
            def named(test):
                return next((t.strip().rstrip(",").strip() for i, t in reversed(ts) if i < at - start and test(t)), None)
            face = named(lambda t: t.startswith("mo") and "SurfIdRep" in t)
            comp = named(lambda t: "@" in t and "\\" not in t)
            entities.append(Entity(gkind, comp, face, tuple(x * 1000 for x in p), d,
                                   radius * 1000 if radius is not None else None))
        want = "cylinder" if kind == "Concentric" else "plane"
        entities = [e for e in entities if not any(o.face and o.component and o.face == e.face
                    and o.component == e.component and o.kind != e.kind and o.kind == want for o in entities)]
        instances = list(dict.fromkeys(t.strip() for _, t in ts if "@" in t and "\\" not in t))
        v = next((_f64(span, i + 30) for i, t in ts if t == "D1"), None)
        if v is not None:
            v = (math.degrees(v) if "Angle" in kind else v * 1000) if abs(v) < 100 else None
        legacy = _legacy_planes(b, recs, start, stop) if not entities and kind == "Coincident" else []
        circle = _legacy_circle_cylinder(b, recs, start, stop) if not entities and kind == "Coincident" else None
        keys = set(legacy) | (set((*circle[0], circle[1])) if circle else set())
        owners = _legacy_owners(b, recs, start, stop, keys, circle, external) if keys else {}
        out.append(Mate(kind, ts[0][1] if ts else "", entities,
                        [r.cls for r in recs if start <= r.offset < stop], instances, v, legacy, circle, owners))
    return out


def read(sw):
    key = next((k for k in sw.streams if k.startswith("Contents/Config-0") and k.endswith("-MatesList")), None)
    return read_stream(sw.streams[key]) if key else []
