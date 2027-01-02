"""Reading planes from a SolidWorks part's object stream: the standard planes, a sketch's
plane, and the plane a face or a feature reference names. Split out of features.py."""
from __future__ import annotations

import math
import re
import struct
from dataclasses import dataclass

from . import archive
from .features import _data_start, _name, _triads, STANDARD_PLANES, FRONT


# --- planes ---------------------------------------------------------------------------------
def _plane_record(b: bytes, off: int, is_new: bool):
    """(plane feature id, offset after it) of a moCompRefPlane_c object: tag, `02 00`, 41 zero
    bytes, [16 x FF, zeros, (2018+) a version stamp], u32 id."""
    if off < 0 or off + (6 if is_new else 2) > len(b):
        return None
    i = off + (6 + struct.unpack_from("<H", b, off + 4)[0] if is_new else 2)
    # the sub-record's class tag: any class number (high bit set; numbers past 255 give 0x81…)
    if i + 4 > len(b) or not b[i + 1] & 0x80 or b[i + 2:i + 4] != b"\x02\x00":
        return None
    i += 4
    z = i
    while i < len(b) and b[i] == 0:
        i += 1
    # some files set a flag byte (01) inside the zero run, ahead of the FF block
    if i < len(b) and b[i] == 1:
        j = i + 1
        while j < len(b) and b[j] == 0:
            j += 1
        if j - z >= 40 and b[j:j + 16] == b"\xff" * 16:
            i = j
        elif j - z >= 40 and b[j:j + 4] == b"\xff\xff\xff\xff":
            # (2-flag files) no FF block: the id -1 straight after the zero run, a sketch on a face
            return 0xFFFFFFFF, j + 4
    if i - z < 40:
        return None
    if b[i:i + 16] == b"\xff" * 16:
        i += 16
        while i < len(b) and b[i] == 0:
            i += 1
        if b[i:i + 4] == b"\xff\xff\xff\xff":
            return 0xFFFFFFFF, i + 4
        if i + 4 > len(b):
            return None
        v = struct.unpack_from("<I", b, i)[0]
        if 7000 <= v <= 40000 and v % 1000 == 0:  # version stamp
            i += 4
            if i + 4 > len(b):
                return None
            v = struct.unpack_from("<I", b, i)[0]
        return v, i + 4
    if i + 4 > len(b):
        return None
    return struct.unpack_from("<I", b, i)[0], i + 4


def _absolute_plane_origin(b: bytes, recs: list, k: int, t: int):
    """Recover the origin of a named plane from its own absolute-plane record.

    The 12 doubles following the absolute plane's origin, normal and flag hold
    a rotation and a translation in the inverse frame. The translation is
    not the model-space origin. Require both representations to agree.
    """
    if t < 49 or t + 96 > len(b):
        return None
    s = t - 49
    for j in range(k + 1, len(recs)):
        r = recs[j]
        if r.offset > s:
            break
        if r.cls.startswith("pre"):
            continue
        if r.cls != "moAbsoluteRefPlnData_c" or _data_start(b, r) != s:
            return None
        origin_normal = struct.unpack_from("<6d", b, s)
        origin, normal = origin_normal[:3], origin_normal[3:]
        v = struct.unpack_from("<12d", b, t)
        axes = (v[:3], v[3:6], v[6:9])
        translation = v[9:12]
        if b[s + 48] not in (0, 1) or not all(math.isfinite(c) and abs(c) < 100 for c in origin_normal + v):
            return None
        if any(abs(sum(a * c for a, c in zip(row, row)) - 1) > 1e-9 for row in axes) or \
                any(abs(sum(a * c for a, c in zip(axes[i], axes[j]))) > 1e-9
                    for i, j in ((0, 1), (0, 2), (1, 2))):
            return None
        if abs(sum(c * c for c in normal) - 1) > 1e-9 or \
                abs(abs(sum(a * c for a, c in zip(axes[2], normal))) - 1) > 1e-9:
            return None
        inverse = tuple(-sum(a * c for a, c in zip(row, origin)) for row in axes)
        inverse_transposed = tuple(-sum(axes[j][i] * origin[j] for j in range(3)) for i in range(3))
        tol = 1e-9 * max(1.0, *(abs(c) for c in origin))
        if min(math.dist(translation, inverse), math.dist(translation, inverse_transposed)) > tol:
            return None
        return origin
    return None


def _plane_frames(b: bytes, recs: list) -> tuple[dict, dict]:
    """Feature id -> (rotation, translation) of every named plane, and offset -> the same for
    every plane object (also unnamed ones). A plane square to the model stores no frame."""
    by_id, by_off = {}, {}
    for k, r in enumerate(recs):
        if r.cls != "moRefPlane_c":
            continue
        s = _data_start(b, r)
        i = b.find(b"\xff\xfe\xff", s, s + 40)
        if i < 0:
            continue
        end = i + 4 + 2 * b[i + 3]
        t = next(_triads(b, end, end + 700), None)
        if t is not None:
            v = struct.unpack_from("<12d", b, t)
            origin = _absolute_plane_origin(b, recs, k, t)
            ft = ((v[0:3], v[3:6], v[6:9]), origin if origin is not None else v[9:12])
        else:
            ft = (FRONT, _square_plane_origin(b, recs, r.offset) or (0.0, 0.0, 0.0))
        by_off[r.offset] = ft
        tail = b[end:end + 10]
        if len(tail) == 10 and tail[:7] == bytes(7) and tail[7] in (0x40, 0xC0):
            by_id[struct.unpack_from("<H", tail, 8)[0]] = ft
    # numbering drift can swallow a plane object's record: recover it by its shape alone — the
    # tail (7 zero bytes, a 0x40/0xC0 flag, a u16 id) preceded by a name tag where the name
    # says it ends ("Mid Plane" files). The frame reads as for a numbered record; a plane
    # square to the model stores none and takes the standard frame, as above.
    for m in re.finditer(rb"\x00{7}[\x40\xc0]", b):
        p = m.start()
        if p + 10 > len(b):
            continue
        pid = struct.unpack_from("<H", b, p + 8)[0]
        if pid in by_id:
            continue
        j = b.rfind(_NAME_TAG, max(0, p - 80), p)
        if j < 0 or j + 4 + 2 * b[j + 3] != p:
            continue
        t = next(_triads(b, p, p + 700), None)
        if t is not None:
            v = struct.unpack_from("<12d", b, t)
            by_id[pid] = ((v[0:3], v[3:6], v[6:9]), v[9:12])
        else:
            by_id[pid] = (FRONT, (0.0, 0.0, 0.0))
    if not by_id:
        by_id = _standard_planes_by_name(b)
    return by_id, by_off


def _square_plane_origin(b: bytes, recs: list, off: int):
    """Read the origin of an unrotated plane from its face record or its byte layout."""
    for r in recs:
        if r.offset <= off:
            continue
        if r.offset >= off + 1500 or not (r.cls.startswith("pre") or r.cls == "moFaceRefPlnData_c"):
            break
        if r.cls == "moFaceRefPlnData_c":
            start = _data_start(b, r)
            if start + 48 > len(b):
                return None
            v = struct.unpack_from("<6d", b, start)
            if abs(v[3]) < 1e-9 and abs(v[4]) < 1e-9 and abs(abs(v[5]) - 1) < 1e-9 and \
                    all(math.isfinite(c) and abs(c) < 100 for c in v[:3]) and v[2] != 0:
                return (0.0, 0.0, v[2])
            return None
    nxt = next((r.offset for r in recs if r.offset > off and r.cls in ("moCompRefPlane_c", "moRefPlane_c")), len(b))
    stop = min(off + 600, nxt, len(b)) - 48
    for start in range(off, stop + 1):
        v = struct.unpack_from("<6d", b, start)
        if v[3] == 0 and v[4] == 0 and abs(v[5]) == 1 and v[2] != 0 and \
                all(c == 0 or 1e-6 <= abs(c) < 100 for c in v[:3]):
            return (0.0, 0.0, v[2])
    return None


_NAME_TAG = bytes((0xFF, 0xFE, 0xFF))


def inverse_rotation_origin(frame, translation):
    """Express the inverse translation of a recorded rigid transform in its frame."""
    return tuple(-sum(a * b for a, b in zip(row, translation)) for row in frame)


def _referenced_rotation_frame(b: bytes, t: int, pid: int, by_id: dict):
    """Prefer a named plane when its axes and inverse translation confirm the reference.

    Some reference transforms store the translation in the inverse frame. Keep
    the recorded translation as a candidate when the named plane confirms the
    inverse, and leave references without corroboration unchanged.
    """
    v = struct.unpack_from("<12d", b, t)
    raw = ((v[0:3], v[3:6], v[6:9]), v[9:12])
    named = by_id.get(pid) if pid != 0xFFFFFFFF else None
    if named is not None:
        axes, translation = raw
        named_axes, origin = named
        tol = 1e-9 * max(1.0, *(abs(c) for c in origin))
        same_axes = all(math.dist(a, c) <= 1e-9 for a, c in zip(axes, named_axes))
        if same_axes and math.dist(translation, origin) > tol and \
                math.dist(inverse_rotation_origin(axes, translation), origin) <= tol:
            return [named, raw]
    return raw


def _standard_planes_by_name(b: bytes) -> dict:
    """Where no plane object is numbered (the stream's numbering drifts): the three standard
    planes by their named records alone (`FF FE FF` name, 7 zero bytes, flag 0x40/0xC0, u16 id),
    three in a row with consecutive ids (the lowest such), as Front, Top and Right."""
    trios = []
    i = b.find(_NAME_TAG)
    while 0 <= i < len(b) - 4:
        ids = []
        j = i
        for _k in range(3):
            if b[j:j + 3] != _NAME_TAG or b[j + 3] == 0:
                break
            e = j + 4 + 2 * b[j + 3]
            tail = b[e:e + 10]
            if len(tail) < 10 or tail[:7] != bytes(7) or tail[7] not in (0x40, 0xC0):
                break
            ids.append(struct.unpack_from("<H", tail, 8)[0])
            j = b.find(_NAME_TAG, e, e + 700)
            while 0 <= j and b[j + 3] == 0:   # (empty strings in between)
                j = b.find(_NAME_TAG, j + 4, e + 700)
            if j < 0:
                break
        if len(ids) == 3 and ids[1] == ids[0] + 1 and ids[2] == ids[0] + 2:
            trios.append(ids)
        i = b.find(_NAME_TAG, i + 3)
    if not trios:
        return {}
    ids = min(trios)   # the standard planes come first in the tree: the lowest ids
    return {pid: (fr, (0.0, 0.0, 0.0)) for pid, fr in zip(ids, STANDARD_PLANES)}


def _recorded_face_frame(b: bytes, s: int):
    """Read a face's sketch frame when its inverse translation confirms it.

    The nine values are a matrix with the sketch axes in its columns. The
    following translation is in the inverse frame, so it must equal -R^T o.
    """
    if s < 0 or s + 145 > len(b) or b[s + 48] not in (0, 1):
        return None
    v = struct.unpack_from("<6dB12d", b, s)
    origin, normal, matrix, translation = v[:3], v[3:6], v[7:16], v[16:19]
    if not all(math.isfinite(c) and abs(c) < 100 for c in origin + normal + matrix + translation):
        return None
    rows = (matrix[:3], matrix[3:6], matrix[6:9])
    axes = tuple(zip(*rows))
    dot = lambda a, c: sum(x * y for x, y in zip(a, c))  # noqa: E731
    cross = lambda a, c: (a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2],
                          a[0] * c[1] - a[1] * c[0])  # noqa: E731
    if any(abs(dot(a, a) - 1) > 1e-9 for a in axes) or \
            any(abs(dot(axes[i], axes[j])) > 1e-9 for i, j in ((0, 1), (0, 2), (1, 2))) or \
            abs(dot(cross(axes[0], axes[1]), axes[2]) - 1) > 1e-9 or \
            math.dist(axes[2], normal) > 1e-9:
        return None
    expected = tuple(-dot(a, origin) for a in axes)
    if math.dist(expected, translation) > 1e-9 * max(1., *(abs(c) for c in origin)):
        return None
    return axes, origin


def _face_frame_at(b: bytes, s0: int):
    """Prefer the corroborated frame, retaining earlier candidates for verification."""
    old = _face_frame_candidates_at(b, s0)
    frame = _recorded_face_frame(b, s0)
    if not frame or old is None:
        return old
    candidates = old if isinstance(old, list) else [old]
    same = lambda a, c: all(math.dist(x, y) < 1e-9 for x, y in zip(a[0], c[0])) and \
        math.dist(a[1], c[1]) < 1e-9  # noqa: E731
    # The face frame and the sketch can differ by a half-turn about the
    # same normal. Retain the recorded frame first and let the solid check
    # distinguish the two in-plane orientations.
    (x, y, n), origin = frame
    turned = ((tuple(-v for v in x), tuple(-v for v in y), n), origin)
    result = [frame]
    for candidate in [*candidates, turned]:
        if not any(same(candidate, previous) for previous in result):
            result.append(candidate)
    return result if len(result) > 1 else frame


def _face_frame_candidates_at(b: bytes, s0: int):
    """A face-plane record's data at s0: origin, the face's normal, a flag byte, then the sketch's
    x, y and z axes. The sketch faces out of the face: its normal is the face's, y = normal x x."""
    if s0 + 121 > len(b):
        return None
    d = lambda o: struct.unpack_from("<d", b, s0 + o)[0]  # noqa: E731
    origin = (d(0), d(8), d(16))
    normal = (d(24), d(32), d(40))
    x = (d(49), d(57), d(65)); y = (d(73), d(81), d(89)); z = (d(97), d(105), d(113))
    unit = lambda v: all(abs(c) <= 1.0000001 for c in v) and abs(sum(c * c for c in v) - 1) < 1e-6  # noqa: E731
    if not (unit(x) and unit(y) and unit(z) and unit(normal) and abs(sum(p * q for p, q in zip(x, y))) < 1e-6
            and all(abs(c) < 100 for c in origin)):
        return None
    dot = lambda a, c: sum(p * q for p, q in zip(a, c))  # noqa: E731
    if abs(dot(x, normal)) >= 1e-6:
        # The stored axes can describe a different orientation from the face normal.
        # Project each stored direction onto the face and let the rebuild distinguish
        # the possible sketch orientations. An axis along the normal has no projection.
        if abs(dot(x, z)) >= 1e-6 or abs(dot(y, z)) >= 1e-6:
            return None
        n = tuple(c / math.sqrt(dot(normal, normal)) for c in normal)
        out = []
        for axis in (x, z, y):
            projected = tuple(p - dot(axis, n) * q for p, q in zip(axis, n))
            length = math.sqrt(dot(projected, projected))
            if length < 0.5:
                continue
            direction = tuple(c / length for c in projected)
            if any(abs(dot(direction, frame[0][0])) > 1 - 1e-6 for frame in out):
                continue
            for sign in (1.0, -1.0):
                u = tuple(sign * c for c in direction)
                v = (n[1] * u[2] - n[2] * u[1], n[2] * u[0] - n[0] * u[2],
                     n[0] * u[1] - n[1] * u[0])
                out.append(((u, v, n), origin))
        # The stored axes can also be columns of the sketch frame. Projecting
        # the rows above does not generally recover the column's x direction.
        tx = (x[0], y[0], z[0])
        tz = (x[2], y[2], z[2])
        if abs(dot(tx, n)) < 1e-6 and abs(abs(dot(tz, n)) - 1.0) < 1e-6 and \
                not any(abs(dot(tx, frame[0][0])) > 1 - 1e-6 for frame in out):
            for sign in (1.0, -1.0):
                u = tuple(sign * c for c in tx)
                v = (n[1] * u[2] - n[2] * u[1], n[2] * u[0] - n[0] * u[2],
                     n[0] * u[1] - n[1] * u[0])
                out.append(((u, v, n), origin))
        return out or None
    n = normal
    y2 = (n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0])
    first = ((x, y2, n), origin)
    # the record's own axes: where its z points into the part (against the face's normal) its y
    # is the other way from y2, and some files' sketches are drawn in it (a bracket's sketches on
    # its side faces came out mirrored): a second candidate, which the rebuild check chooses
    if sum(p * q for p, q in zip(y, y2)) < 0:
        z2 = (x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0])
        # Also try the frame turned half a turn about the face normal.
        turned = ((tuple(-c for c in x), tuple(-c for c in y2), n), origin)
        return [first, ((x, y, z2), origin), turned]
    return first


def _face_candidates(b, recs, after, end):
    """A face record whose axes aren't stored (some versions keep only the face's origin and
    normal, then a box): the sketch's x axis along each world axis projected onto the face, both
    ways, as candidate frames for the rebuild check to choose between."""
    starts = [_data_start(b, r) for r in recs if after <= r.offset <= min(after + 1500, end) and r.cls == "moFaceRefPlnData_c"][:1]
    if not starts:
        # its class not named (the numbering drifts): the first unit vector after the reference
        # is the face's normal, the three doubles before it its origin
        for k in range(after + 24, min(after + 1500, end, len(b) - 24)):
            n = struct.unpack_from("<3d", b, k)
            if all(abs(c) <= 1.0000001 for c in n) and abs(sum(c * c for c in n) - 1) < 1e-9:
                starts = [k - 24]
                break
    for s0 in starts:
        if s0 + 48 > len(b):
            return []
        v = struct.unpack_from("<6d", b, s0)
        origin, n = v[0:3], v[3:6]
        if abs(sum(c * c for c in n) - 1) > 1e-6 or any(abs(c) >= 100 for c in origin):
            return []
        out = []
        for a in ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)):
            dot = sum(p * q for p, q in zip(a, n))
            x = tuple(p - dot * q for p, q in zip(a, n))
            ln = sum(c * c for c in x) ** 0.5
            if ln < 0.5:
                continue      # (nearly) along the normal
            x = tuple(c / ln for c in x)
            for sgn in (1.0, -1.0):
                xs = tuple(sgn * c for c in x)
                y = (n[1] * xs[2] - n[2] * xs[1], n[2] * xs[0] - n[0] * xs[2], n[0] * xs[1] - n[1] * xs[0])
                out.append(((xs, y, tuple(n)), tuple(origin)))
        return out
    return []


def _face_plane(b, recs, after):
    """A plane on a face (moFaceRefPlnData_c after a -1 plane reference). Found by its class, or
    else by its layout, for files where stray bytes have thrown the numbering off."""
    for r in recs:
        if r.offset < after:
            continue
        if r.offset > after + 1500:
            break
        if r.cls == "moFaceRefPlnData_c":
            return _face_frame_at(b, _data_start(b, r))
    for s0 in range(after, min(after + 1500, len(b) - 121)):
        got = _face_frame_at(b, s0)
        if got:
            return got
    return None


def _plane_before(b, recs, k, by_id, by_off):
    """The plane reference written right before recs[k] (a sketch or a feature), read."""
    j = k - 1
    while j >= 0 and recs[j].cls.startswith("pre") and recs[k].offset - recs[j].offset < 600:
        j -= 1
    if j < 0 or recs[j].cls != "moCompRefPlane_c" or recs[k].offset - recs[j].offset >= 600:
        return None, "no plane reference before it"
    return _plane_from_ref(b, recs, recs[j], by_id, by_off)


def _plane_from_ref(b, recs, ref, by_id, by_off):
    got = _plane_record(b, ref.offset, ref.new_class)
    if not got:
        return None, "plane reference not read"
    pid, after = got
    t = next(_triads(b, after, after + 200), None)
    if t is not None:
        return _referenced_rotation_frame(b, t, pid, by_id), "rotation in the plane reference"
    if pid == 0xFFFFFFFF:
        face = _face_plane(b, recs, after)
        if face:
            return face, "face the sketch is on"
        nxt = sorted(o for o in by_off if after <= o < after + 400)
        if nxt:
            return by_off[nxt[0]], "plane object after the reference"
        cands = _face_candidates(b, recs, after, after + 1500)
        if cands:
            return cands, "face the sketch is on, its axes tried"
        on = _origin_normal_plane(b, recs, after)
        if on:
            return on, "plane by origin and normal, its axes tried"
        return None, "sketch on a face: plane not read"
    if pid in by_id:
        return by_id[pid], f"plane feature {pid}"
    return None, f"plane feature {pid} not found"


@dataclass
class _Ref:
    offset: int
    new_class: bool = False


# (a flag byte 01 can sit in the zero run: _plane_record checks the rest)
_REF_SHAPE = re.compile(rb"[\x00-\xff][\x80-\xff][\x00-\xff][\x80-\xff]\x02\x00(?:\x00{40}|\x00{20,39}\x01\x00{1,20})", re.S)


def _plane_refs(b: bytes, recs: list, lo: int, hi: int) -> list:
    """Plane references between two offsets: the records numbered as moCompRefPlane_c, or else
    anything with their shape (tag, sub-tag, `02 00`, a long zero run) whose plane id reads, for
    files where stray bytes have thrown the numbering off."""
    refs = [x for x in recs if lo < x.offset < hi and x.cls == "moCompRefPlane_c"]
    if refs:
        return refs
    out = []
    for m in _REF_SHAPE.finditer(b, lo, hi):
        if _plane_record(b, m.start(), False):
            out.append(_Ref(m.start()))
    return out


def _origin_normal_plane(b: bytes, recs: list, after: int):
    """A plane object after a -1 plane reference that stores only its origin and unit normal
    (`moRefPlane_c`: origin, normal, a flag byte, no axes; seen on sketches on an offset of a
    planar face). The sketch's axes aren't stored, so the standard plane's for that normal and
    its mirror are both offered and the rebuild check chooses."""
    r = next((r for r in recs if after <= r.offset < after + 40 and r.cls == "moRefPlane_c"), None)
    if r is None:
        return None
    end = next((x.offset for x in recs if x.offset > r.offset), r.offset + 600)
    out = []
    for s0 in range(r.offset, min(end, r.offset + 600, len(b) - 49)):
        o = struct.unpack_from("<3d", b, s0)
        n = struct.unpack_from("<3d", b, s0 + 24)
        if not all(c == c and abs(c) < 100 for c in o + n) or abs(sum(c * c for c in n) - 1) > 1e-9:
            continue
        if any(c != 0 and abs(c) < 1e-300 for c in o):
            continue   # denormals: not a coordinate
        k = max(range(3), key=lambda a: abs(n[a]))
        if abs(abs(n[k]) - 1) > 1e-9 or o[k] == 0 or abs(o[k]) < 1e-12 or b[s0 + 48] not in (0, 1, 0x80):
            continue   # an axis-aligned normal and an origin off the standard plane (not noise)
        sg = 1.0 if n[k] > 0 else -1.0
        x = {0: (0.0, 0.0, -sg), 1: (sg, 0.0, 0.0), 2: (sg, 0.0, 0.0)}[k]
        y = tuple(n[(i + 1) % 3] * x[(i + 2) % 3] - n[(i + 2) % 3] * x[(i + 1) % 3] for i in range(3))
        mx = tuple(-c for c in x)
        my = tuple(n[(i + 1) % 3] * mx[(i + 2) % 3] - n[(i + 2) % 3] * mx[(i + 1) % 3] for i in range(3))
        # the first that reads is the record's; later ones are the same doubles read shifted
        return [((x, y, n), o), ((mx, my, n), o)]
    return None


def _plane_inside(b, recs, s, e, by_id, by_off, last=False):
    """A sketch's plane written inside its own records: a Hole Wizard hole's placement sketch
    lists its points first, then the plane reference (`moCompRefPlane_c`) and the face it is
    on. `last`: take the last reference that reads. Outside points and lines the sketch is
    dimensioned to bring plane references of their own, written before the sketch's."""
    named = [(r.offset, r.new_class) for r in recs if s <= r.offset < e and r.cls == "moCompRefPlane_c"]
    # where the numbering drifts, by their shape (as _plane_refs)
    shaped = [(m.start(), False) for m in _REF_SHAPE.finditer(b, s, e)]
    refs = named + [x for x in shaped if x[0] not in {o for o, _n in named}]   # (a named one may not read)
    for off, new_class in sorted(refs, reverse=True) if last else refs:
        got = _plane_record(b, off, new_class)
        if not got:
            continue
        pid, after = got
        t = next(_triads(b, after, after + 200), None)
        if t is not None:
            return _referenced_rotation_frame(b, t, pid, by_id), "rotation in its plane reference"
        if pid == 0xFFFFFFFF:
            face = _face_plane(b, recs, after)
            if face:
                return face, "face it is on (after its points)"
            nxt = sorted(o for o in by_off if after <= o < after + 400)
            if nxt:
                return by_off[nxt[0]], "plane object after its plane reference (after its points)"
            # the plane object's frame by its shape (nine orthonormal doubles, a translation),
            # where the numbering drifts and its class isn't named
            t = next(_triads(b, after, min(after + 1500, e)), None)
            if t is not None:
                v = struct.unpack_from("<12d", b, t)
                return ((v[0:3], v[3:6], v[6:9]), v[9:12]), "frame after its plane reference, by shape (after its points)"
            cands = _face_candidates(b, recs, after, e)
            if cands:
                return cands, "face it is on (after its points), its axes tried"
            on = _origin_normal_plane(b, recs, after)
            if on:
                return on, "plane by origin and normal (after its points), its axes tried"
        elif pid in by_id:
            return by_id[pid], f"plane feature {pid} (after its points)"
    return None, ""


def _sketch_plane(b, recs, k, by_id, by_off):
    """Read the plane reference before the sketch, including an external component's frame."""
    if k >= 2 and recs[k - 1].cls == "moContextUnitComponent_c" and recs[k - 2].cls == "moCompRefPlane_c" \
            and recs[k].offset - recs[k - 2].offset < 1500:
        t = next(_triads(b, recs[k - 2].offset, recs[k].offset), None)
        if t is not None and t + 96 <= len(b):
            v = struct.unpack_from("<12d", b, t)
            return ((v[0:3], v[3:6], v[6:9]), v[9:12]), "plane of the part it was drawn on in the assembly"
    j = k - 1
    while j >= 0 and recs[j].cls.startswith("pre") and recs[k].offset - recs[j].offset < 600:
        j -= 1
    if j < 0 or recs[j].cls != "moCompRefPlane_c" or recs[k].offset - recs[j].offset >= 600:
        return None, "no plane reference before the sketch"
    got = _plane_record(b, recs[j].offset, recs[j].new_class)
    if not got:
        return None, "plane reference not read"
    pid, after = got
    t = next(_triads(b, after, after + 200), None)
    if t is not None:
        return _referenced_rotation_frame(b, t, pid, by_id), "rotation in the plane reference"
    if pid == 0xFFFFFFFF:
        face = _face_plane(b, recs, after)
        if face:
            return face, "face the sketch is on"
        nxt = sorted(o for o in by_off if after <= o < after + 400)
        if nxt:
            return by_off[nxt[0]], "plane object after the reference"
        cands = _face_candidates(b, recs, after, after + 1500)
        if cands:
            return cands, "face the sketch is on, its axes tried"
        on = _origin_normal_plane(b, recs, after)
        if on:
            return on, "plane by origin and normal, its axes tried"
        return None, "sketch on a face: plane not read"
    if pid in by_id:
        return by_id[pid], f"plane feature {pid}"
    return None, f"plane feature {pid} not found"



def sketch_transforms(b, start, end):
    """Read orthonormal sketch transforms, in record order, in model coordinates."""
    one = struct.pack("<d", 1.0)
    for pos in range(max(start, 0), min(end, len(b)) - 103):
        if b[pos + 96:pos + 104] != one:
            continue
        w = struct.unpack_from("<13d", b, pos)
        if not all(math.isfinite(x) and abs(x) < 100 for x in w):
            continue
        axes = tuple(tuple(w[i + 3 * k] for k in range(3)) for i in range(3))
        dot = lambda a, c: sum(x * y for x, y in zip(a, c))
        cross = (axes[0][1]*axes[1][2]-axes[0][2]*axes[1][1],
                 axes[0][2]*axes[1][0]-axes[0][0]*axes[1][2],
                 axes[0][0]*axes[1][1]-axes[0][1]*axes[1][0])
        if any(abs(dot(a, a) - 1) > 1e-9 for a in axes) or \
                any(abs(dot(axes[i], axes[j])) > 1e-9 for i, j in ((0, 1), (0, 2), (1, 2))) or \
                abs(dot(cross, axes[2]) - 1) > 1e-9:
            continue
        origin = tuple(-sum(w[9+k] * axes[k][i] for k in range(3)) for i in range(3))
        yield axes, origin
