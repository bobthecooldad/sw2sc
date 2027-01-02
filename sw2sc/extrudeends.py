"""Read where an extrusion starts, which way it goes and how it ends.

The end condition and a direction flag come from its `moEndSpec_c` record.

The checked layout, from the start of the object's data:

    +0   u16 0
    +2   u16 1
    +4   six zero bytes
    +10  u32 direction flag, 0 or 1
    +14  two zero bytes
    +16  u32 end type
    +20  u32 0
    +24  for an end with a dimension: the class tag of that dimension, eight zero bytes, and at
         +42 `ff ff 00 00 01 ff ff ff ff` (or `03` for the `01`);
         for an end without a depth: four zero bytes, then `01 00` or `01 01` at +28

The object starts after its class declaration, or after its class tag where the class was
declared earlier. All of a file's later end specs carry the same tag. The flag is read by this
layout and not by the record list, whose class numbers can drift.

Flag 0 is the default side: along the sketch normal for a boss, against it for a cut. Flag 1 is
the other side. The rebuild search uses this as an order, and still compares the solid.

A depth parameter (named D1, or D2 for a second side) says more. After its name marker it has:

    +30  double, the depth in metres
    +61  six doubles, the two points the dimension measures between, in the model's own space

Files saved by 2016 or earlier (version 6000 to 9000) lack two empty texts there: the depth is at
+26 and the points at +55. Files of version 5000 have them at +22 and +51.

The first point lies on the sketch's plane and the second on the end face, so together they give
the plane and the signed direction. The second can sit a little to one side: only its distance
along the plane's normal equals the depth.

Whether a boss joins the bodies it touches ("Merge result") is a u32 just before its record's
`moFromEndSpec_c` object, 1 where it does:

    -12  u32 the setting, then eight zero bytes (files saved by 2017 or later, version 10000)
    -8   u32 the setting, then four zero bytes (older ones)
    +0   the class declaration, or its class tag, then twenty zero bytes

That object is the extrusion's last. All of a file's later ones carry the same tag, which is
told from other tags by what follows such a record: the start of another named object.
"""
from __future__ import annotations

import math
import struct
from collections import Counter

_DECLARED = b"\x0b\x00moEndSpec_c"
# where a depth and its two points lie after its name marker: from 2017, up to 2016, and version 5000
_LAYOUTS = ((30, 61), (26, 55), (22, 51))
_DEPTH_TAILS = (b"\xff\xff\x00\x00\x01\xff\xff\xff\xff", b"\xff\xff\x00\x00\x03\xff\xff\xff\xff")


def end_specs(b: bytes, start: int, end: int) -> list[tuple[int | None, bool, int]]:
    """Every end spec of the checked layout in a feature: (class tag, or None where the class is
    declared there; direction flag; end type)."""
    out = []
    head = b"\x00\x00\x01\x00" + bytes(6)
    end = min(end, len(b))
    at = b.find(head, start + 2, end)
    while at >= 0 and at + 51 <= end:
        flag, kind, zero = struct.unpack_from("<IxxII", b, at + 10)
        tag = struct.unpack_from("<H", b, at - 2)[0]
        declared = b[max(0, at - len(_DECLARED)):at] == _DECLARED
        if flag < 2 and b[at + 14:at + 16] == b"\x00\x00" and kind < 10 and zero == 0 and (declared or tag & 0x8000 and tag != 0xFFFF):
            depth = b[at + 25] & 0x80 and b[at + 26:at + 34] == bytes(8) and b[at + 42:at + 51] in _DEPTH_TAILS
            plain = b[at + 24:at + 28] == bytes(4) and b[at + 28:at + 30] in (b"\x01\x00", b"\x01\x01")
            if depth or plain:
                out.append((None if declared else tag, bool(flag), kind))
        at = b.find(head, at + 1, end)
    return out


def depth_ends(b: bytes, start: int, end: int, name: str, depth_mm: float) -> tuple[tuple, tuple] | None:
    """The base point and the depth vector (metres) of an extrusion's own parameter `name`, the
    first one there with that depth."""
    mark = b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
    end = min(end, len(b))
    at = b.find(mark, start, end)
    while at >= 0 and at + 109 <= end:
        loose, named = None, False
        for value, points in _LAYOUTS:
            if not abs(struct.unpack_from("<d", b, at + value)[0] * 1000 - depth_mm) <= 1e-6 * max(1.0, depth_mm):
                continue
            named = True
            q = struct.unpack_from("<6d", b, at + points)
            if not all(math.isfinite(c) and abs(c) < 1e4 for c in q):
                continue
            v = tuple(q[k + 3] - q[k] for k in range(3))
            size, depth = math.hypot(*v), depth_mm / 1000
            if abs(size - depth) <= 1e-6 * max(depth, 1e-3):
                return q[:3], v
            if loose is None and size > depth:
                loose = q[:3], v
        if named:
            return loose
        at = b.find(mark, at + 1, end)
    return None


def _dot(a, b) -> float:
    return sum(p * q for p, q in zip(a, b))


def _along(f, normal) -> bool:
    """Is the depth measured along this normal, either way?"""
    depth = f.depth_mm / 1000
    return abs(abs(_dot(f.depth_end[1], normal)) - depth) <= 1e-6 * max(depth, 1e-3)


def recorded_start(f, frame) -> float | None:
    """How far over this (axes, origin) frame of its sketch (mm along the normal) the file records
    that an extrusion starts: none for one that starts on it, or whose depth runs another way. Two
    extrusions of one shared sketch can start at different heights."""
    if not getattr(f, "depth_end", None) or not _along(f, frame[0][2]):
        return None
    up = _dot([p - q for p, q in zip(f.depth_end[0], frame[1])], frame[0][2])
    return up * 1000 if abs(up) > 1e-6 else None


def depth_misfit(feats: list, sketch: str, frame) -> int:
    """How badly this (axes, origin) frame of a sketch agrees with the depths its extrusions
    record: 0 where it does with all, one for each that starts off it, and much more for each that
    runs another way."""
    known = [f for f in feats if getattr(f, "depth_end", None) and f.profile == sketch]
    return sum(1000 if not _along(f, frame[0][2]) else int(recorded_start(f, frame) is not None) for f in known)


def fits_depth(feats: list, sketch: str, frame) -> bool:
    """Does this (axes, origin) frame of a sketch agree with every depth its extrusions record?"""
    return depth_misfit(feats, sketch, frame) == 0


def _add_recorded_planes(f, sketch) -> None:
    """Where no plane read for the sketch agrees with the depth's base point, add those that do:
    the ones read with the same normal moved onto the point, or else the four ways round of the
    model axis the depth runs along, seen from either side."""
    base = f.depth_end[0]
    frames = [(frame, tuple(o[k] + frame[2][k] * _dot([p - q for p, q in zip(base, o)], frame[2]) for k in range(3)))
              for frame, o in (q[:2] for q in sketch.planes) if _along(f, frame[2])]
    if not frames:
        units = [tuple(float(i == k) for i in range(3)) for k in range(3)]
        axes = [k for k in range(3) if _along(f, units[k])]
        if len(axes) != 1:
            return
        n, u, v = (units[(axes[0] + i) % 3] for i in range(3))
        minus = lambda a: tuple(-c + 0.0 for c in a)
        o = tuple(c * _dot(base, n) for c in n)
        for x, y in ((u, v), (v, minus(u)), (minus(u), minus(v)), (minus(v), u)):
            frames += [((x, y, n), o), ((y, x, minus(n)), o)]
    kept = []
    for frame in frames:
        if frame not in kept:
            kept.append(frame)
    # A referenced plane can carry the opposite normal to an unreversed
    # extrusion's recorded depth. Try its other orientation as well, keeping
    # the in-plane Y axis and the source's base point.
    if getattr(f, "reverse_direction", None) is False and getattr(f, "depth_end", None):
        opposite = []
        for axes, origin in kept:
            if _dot(f.depth_end[1], axes[2]) < 0:
                neg = lambda v: tuple(-x + 0.0 for x in v)  # noqa: E731
                opposite.append(((neg(axes[0]), axes[1], neg(axes[2])), origin))
        kept = [p for p in opposite if p not in kept] + kept
    sketch.planes = [(frame, o, "the base point of its extrusion's depth") for frame, o in kept] + list(sketch.planes)


def _own_offsets(feats: list) -> list:
    """Where each feature's own bytes start. A further use of a shared sketch (`Sketch2<3>`) is
    written inside the feature that brings it in, so it ends nothing."""
    names = {f.name for f in feats if f.kind == "sketch"}

    def further(f):
        base, sep, number = f.name.rpartition("<")
        return f.kind == "sketch" and sep and number[-1:] == ">" and number[:-1].isdigit() and base in names
    return sorted({f.offset for f in feats if not further(f)})


def _annotate_depths(b: bytes, feats: list, offsets: list) -> None:
    sketches = {f.name: f for f in feats if f.kind == "sketch" and f.sketch}
    for f in feats:
        if f.kind not in ("boss", "cut") or not f.depth_mm or f.end_type not in (None, 0, 6):
            continue
        end = next((o for o in offsets if o > f.offset), len(b))
        first = depth_ends(b, f.offset, end, "D1", f.depth_mm)
        if not first:
            continue
        base, v = first
        if f.mid_plane:      # measured from one end to the other, with the plane half way
            base = tuple(p + c / 2 for p, c in zip(base, v))
        f.depth_end = (base, v)
        if f.kind == "boss" and not f.mid_plane and not f.both_ways:
            # a second depth from the same point, the opposite way
            second = _second_side(b, f, end)
            if second:
                f.both_ways = True
                f.depth_sides_mm = [("D1", 1, f.depth_mm), ("D2", -1, second)]
        sk = sketches.get(f.profile)
        if sk and sk.sketch.planes and not any(fits_depth([f], f.profile, q[:2]) for q in sk.sketch.planes):
            _add_recorded_planes(f, sk.sketch)
    # Copies of a shared sketch with no depth record inherit its plane
    # candidates after the original has been placed from its depth record.
    sketches = {f.name: f.sketch for f in feats if f.kind == "sketch" and f.sketch}
    explicit = {f.profile for f in feats if getattr(f, "depth_end", None)}
    for name, sk in sketches.items():
        base, sep, suffix = name.rpartition("<")
        if not sep or not suffix.endswith(">") or not suffix[:-1].isdigit() or base not in sketches or name in explicit:
            continue
        if not sk.planes or not sk.planes[0][2].startswith("shared sketch: "):
            continue
        inherited = [(axes, origin, f"shared sketch: {base}'s {how}") for axes, origin, how in sketches[base].planes]
        sk.planes = inherited + [p for p in sk.planes if p[:2] not in [q[:2] for q in inherited]]


def _second_side(b: bytes, f, end: int) -> float | None:
    mark = b"\xff\xfe\xff\x02D\x002\x00"
    at = b.find(mark, f.offset, end)
    if at < 0 or at + 109 > end:
        return None
    first, u = f.depth_end
    for value, _points in _LAYOUTS:
        depth = struct.unpack_from("<d", b, at + value)[0] * 1000
        found = depth_ends(b, at, end, "D2", depth) if math.isfinite(depth) and 1e-6 < depth < 1e7 else None
        if found:
            base, v = found
            size = math.hypot(*u) * math.hypot(*v)
            return depth if math.dist(base, first) <= 1e-6 and _dot(u, v) <= -(1 - 1e-9) * size else None
    return None


_FROM_END = b"\xff\xff\x01\x00\x0f\x00moFromEndSpec_c"
_WEIGHT = bytes.fromhex("f168e388b5f8e43e")     # 1e-5, or eight zero bytes, near the object's end


def _named_object_at(b: bytes, p: int) -> bool:
    """Whether a class declaration, or the tags and the name of an object, start at p."""
    if b[p:p + 2] == b"\xff\xff":
        return p + 6 < len(b) and b[p + 3] == 0 and b[p + 5] == 0 and bytes(b[p + 6:p + 7]).isalpha()
    return p + 7 <= len(b) and b[p + 1] >= 0x80 and b[p + 3] >= 0x80 and b[p + 4:p + 7] == b"\xff\xfe\xff"


def _from_ends(b: bytes, start: int, end: int):
    """Each place in the range that has the layout before and after a `moFromEndSpec_c` object:
    (its tag, None at a declaration; whether another object follows it; the setting)."""
    out = []
    p = b.find(bytes(20), start + 14, min(len(b), end + 41))
    while p >= 0:
        # (the zero bytes may go on, never start earlier: the tag's second byte isn't zero)
        at = p - len(_FROM_END) if b[p - len(_FROM_END):p] == _FROM_END else p - 2
        tag = None if at < p - 2 else struct.unpack_from("<H", b, at)[0]
        if start + 12 <= at < end and (tag is None or 0x8000 < tag < 0xffff):
            head = b[at - 12:at]
            merged = head[4:] == b"\x01" + bytes(7) or head == b"\x01" + bytes(11)
            if merged or head == bytes(12):
                follows = any((q == p + 20 or b[p + 20:p + 24] in (bytes(4), b"\x01\x00\x00\x00"))
                              and b[q:q + 8] in (_WEIGHT, bytes(8))
                              and b[q + 8:q + 12] in (bytes(4), b"\x01\x00\x00\x00", b"\xff" * 4)
                              and _named_object_at(b, q + 12) for q in (p + 20, p + 24))
                out.append((tag, follows, merged))
        while p < len(b) and b[p] == 0:
            p += 1
        p = b.find(bytes(20), p, min(len(b), end + 41))
    return out


def _annotate_merges(b: bytes, feats: list, offsets: list) -> None:
    """Mark the bosses that don't join the bodies they touch."""
    found = [(f, _from_ends(b, f.offset, next((o for o in offsets if o > f.offset), len(b))))
             for f in feats if f.kind in ("boss", "cut")]
    counts = Counter(tag for _f, ends in found for tag, follows, _m in ends if follows and tag is not None)
    usual = min(counts, key=lambda t: (-counts[t], t)) if counts else None
    for f, ends in found:
        said = [merged for tag, _follows, merged in ends if tag is None or tag == usual]
        f.own_body = f.kind == "boss" and (bool(said) and not said[-1] or f.cls == "moGusset_c")


def annotate(sw, feats: list | None) -> list | None:
    """Give each extrusion the direction flag its file records, its end type where the record
    list didn't give one, and the ends of its depth. A feature with no spec of the checked layout,
    with two of them, or with a class tag other than the file's usual one keeps its end as read."""
    from .features import feature_stream
    stream = feature_stream(sw) if feats else None
    b = sw.streams.get(stream) if stream else None
    if not b:
        return feats
    offsets = _own_offsets(feats)
    found = []
    for f in feats:
        if f.kind in ("boss", "cut"):
            end = next((o for o in offsets if o > f.offset), len(b))
            specs = end_specs(b, f.offset, end)
            if len(specs) == 1:
                found.append((f, *specs[0]))
    counts = Counter(tag for _f, tag, _r, _k in found if tag is not None)
    usual = min(counts, key=lambda t: (-counts[t], t)) if counts else None
    for f, tag, reverse, kind in found:
        if tag is not None and tag != usual:
            continue
        if f.end_type is None:
            _set_end(f, kind)
        if f.end_type == kind:
            f.reverse_direction = reverse
    _annotate_depths(b, feats, offsets)
    _annotate_merges(b, feats, offsets)
    return feats


def _set_end(f, kind: int) -> None:
    """What the reader does with an end type it finds in the record list."""
    if kind == 3:        # up to a vertex: the point it names isn't read here
        return
    f.end_type = kind
    if kind == 2:        # up to the next face: a length parameter it carries is a leftover
        f.through_all, f.depth_mm = False, None
    elif kind == 6:
        f.mid_plane = True
    elif kind == 9:
        f.through_all, f.mid_plane, f.depth_mm = True, True, None


def recorded_direction(f, operation: str | None = None, normal=None) -> str | None:
    """The side of its sketch the file records for an extrusion made as `operation`, or None. The
    ends of its depth settle it for the normal its sketch is placed with; the flag alone says it
    for the file's own normal."""
    if normal is not None and getattr(f, "depth_end", None) and not f.mid_plane and _along(f, normal):
        return "positive" if _dot(f.depth_end[1], normal) > 0 else "negative"
    reverse = getattr(f, "reverse_direction", None)
    if reverse is None or f.mid_plane:
        return None
    cut = operation == "cut" or (operation is None and f.kind == "cut")
    return "positive" if reverse == cut else "negative"


def order_ways(f, operation: str | None, ways: list, normal=None, start=None) -> list:
    """An extrusion's (direction, span, start) choices in the order to try them. The recorded
    direction comes before the others, except that a symmetric choice already put first (two
    recorded sides, for one) stays first. A start inferred from the solid built so far stands in
    for a sketch plane the file didn't give, so it comes after those on the sketch's own plane;
    the `start` the file records comes before them."""
    side = recorded_direction(f, operation, normal)
    first = {side, "symmetric"} if ways and ways[0][0] == "symmetric" else {side}
    return sorted(ways, key=lambda w: (side is not None and w[0] not in first, w[2] != start, w[2] is not None))
