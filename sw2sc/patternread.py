"""Read the source features and skipped instances named by a mirror or pattern.

Object numbers in the list can run ahead of the archive reader's count. Class
introductions provide anchors for aligning the numbers to features in stream
order. A list is left unresolved when no ordered assignment can be made.
"""
from __future__ import annotations

from bisect import bisect_left
import math
import struct


_EXTRUDES = {"moExtrusion_c", "moICE_c", "moCut_c"}
_UNLISTED = {"absorbed", "sketch", "plane", "sheetrule"}
_PATTERNS = {"moLPattern_c", "moCirPattern_c", "moCurvePattern_c"}


def _u16(b, at):
    return struct.unpack_from("<H", b, at)[0]


def _u32(b, at):
    return struct.unpack_from("<I", b, at)[0]


def listed(b, start, end):
    """The first complete list of object numbers in this feature's record."""
    end = min(end, len(b))
    for at in range(max(0, start), max(0, end - 12)):
        if not b[at + 1] & 0x80:
            continue
        tag = _u16(b, at)
        if tag == 0xffff:
            continue
        count = _u16(b, at + 2)
        after = at + 4 + 2 * count
        if not 0 < count <= 40 or after + 8 > end:
            continue
        if _u16(b, after) != tag or _u16(b, after + 2) != 0 or _u32(b, after + 4) != 1:
            continue
        numbers = [_u16(b, at + 4 + 2 * i) for i in range(count)]
        if all(0 < n < 0x7fff for n in numbers):
            return numbers
    return []


_DIMENSION_HEADS = (b"\xff\xff\xff\xff\0\0\0\0\xff\xfe\xff\0\0\0", b"\xff\xff\xff\xff\0\0\0\0\0\0")


def _dimension(b, name, start, end):
    """(value's place, end of its record) of this feature's own dimension `name` (`D1` ...): a node
    tag, the name, 8 flag bytes, `FF FF FF FF`, 4 zero bytes, an empty text (older files have
    none) and 2 zero bytes."""
    key = b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
    at = b.find(key, start + 2, end)
    while at >= 0:
        p = at + len(key) + 8
        size = next((len(h) for h in _DIMENSION_HEADS if b[p:p + len(h)] == h), None)
        if b[at - 1] & 0x80 and size and p + size + 8 <= end:
            nexts = [n for n in (b.find(b"\xff\xfe\xff\x02D\0" + bytes([d, 0]), p, end) for d in range(0x31, 0x3a)) if n >= 0]
            return p + size, min(nexts, default=end)
        at = b.find(key, at + 1, end)
    return None


def recorded_values(b, start, end, kind):
    """The counts, spacings (mm) or angle (degrees) the pattern's own dimensions hold: D1 the
    count, D3 the spacing (linear) or D2 the angle (circular), D2 and D4 the second direction's.
    KeyWords shows the same values rounded, and in some files doesn't list them."""
    def count(name):
        d = _dimension(b, name, start, end)
        n = _u32(b, d[0]) if d else 0
        return float(n) if 0 < n < 10000 else None

    def real(name, scale, most):
        d = _dimension(b, name, start, end)
        v = struct.unpack_from("<d", b, d[0])[0] * scale if d else 0.0
        return v if 1e-6 < v <= most else None
    if kind == "circular":
        return {"count1": count("D1"), "angle": real("D2", 180 / math.pi, 360 + 1e-9)}
    return {"count1": count("D1"), "spacing1": real("D3", 1000.0, 1e6),
            "count2": count("D2"), "spacing2": real("D4", 1000.0, 1e6)}


def _dimension_frame(b, start, end):
    """The frame a shown dimension is drawn in: its axes and origin (mm) in the part, or None.

    Stored as `01 00`, whether a rotation follows (u8), the rotation (9 doubles, by rows), the
    translation t (3 doubles, metres), the scale 1 and `00 00 00 01`. A point of the frame is
    at R(q - t) in the part, so the axes are R's columns and the origin is -R t."""
    one = struct.pack("<d", 1.0) + b"\0\0\0\x01"
    at = b.find(one, start + 27, end)
    while at >= 0:
        t = struct.unpack_from("<3d", b, at - 24)
        turned = at - 99 >= start and b[at - 99:at - 96] == b"\x01\0\x01"
        r = struct.unpack_from("<9d", b, at - 96) if turned else (1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0)
        if (turned or b[at - 27:at - 24] == b"\x01\0\0") and all(math.isfinite(v) and abs(v) < 1e4 for v in t + r):
            axes = [tuple(r[3 * i + k] + 0.0 for i in range(3)) for k in range(3)]
            if all(abs(sum(x * y for x, y in zip(axes[i], axes[j])) - (i == j)) < 1e-9
                   for i in range(3) for j in range(i, 3)):
                return axes, [-1000.0 * sum(r[3 * i + k] * t[k] for k in range(3)) + 0.0 for i in range(3)]
        at = b.find(one, at + 1, end)
    return None


def _reference_lines(b, start, end, older=False):
    """The directions of the edges or axes the pattern's record names, in order: after `C7 CF FF
    FF` twice, 4 zero bytes, the code 7000 and 16 bytes (8 in older files, whose dimensions have no
    text), the length, a point and the direction."""
    mark = b"\xc7\xcf\xff\xff" * 2 + b"\0\0\0\0\x58\x1b\0\0"
    out = []
    to = 56 if older else 64
    at = b.find(mark, start, end)
    while at >= 0:
        if at + to + 24 <= end:
            d = struct.unpack_from("<3d", b, at + to)
            if all(math.isfinite(v) and abs(v) < 2 for v in d) and abs(math.hypot(*d) - 1) < 1e-9:
                out.append(d)
        at = b.find(mark, at + 1, end)
    return out


def placement(b, start, end, kind, second=False):
    """Which way a pattern's copies go, from its record. Each spacing dimension is drawn from the
    feature copied towards its first copy, so its frame's x axis is that direction, with its
    sign; the angle's is drawn about the pattern's axis. A frame is used only where it agrees
    with the line the record names (or it names none that can be read)."""
    def frame(name):
        d = _dimension(b, name, start, end)
        return _dimension_frame(b, d[0], d[1]) if d else None

    def along(v, lines):
        return not lines or any(abs(abs(sum(x * y for x, y in zip(v, d))) - 1) < 1e-6 for d in lines)
    first = _dimension(b, "D1", start, end)
    lines = _reference_lines(b, start, end, bool(first) and b[first[0] - 6:first[0] - 3] != b"\xff\xfe\xff")
    if kind == "circular":
        got = frame("D2")
        return {"origin": got[1], "axis": list(got[0][2])} if got and along(got[0][2], lines) else {}
    out = {}
    for key, name in (("dir1", "D3"), ("dir2", "D4"))[:2 if second else 1]:
        got = frame(name)
        if not got or not along(got[0][0], lines):
            return {}
        out[key] = list(got[0][0])
    return out


def skipped_copies(b, records, start, end):
    """Read complete pattern-item records as steps along the two directions."""
    end = min(end, len(b))
    out, done = [], start
    for r in records:
        if r.offset < done or r.offset < start or r.offset >= end or not r.cls.endswith("PatternItemId_c"):
            continue
        if r.new_class:
            if r.offset + 6 > end:
                continue
            p = r.offset + 6 + _u16(b, r.offset + 4)
        else:
            p = r.offset + 2
        tag = None
        while p + 19 <= end:
            i, j = struct.unpack_from("<ii", b, p)
            if not (0 <= i < 1000 and -1 <= j < 1000) or any(b[p + 8:p + 17]):
                break
            if [i, j] not in out:
                out.append([i, j])
            p += 17
            t = _u16(b, p)
            if not t & 0x8000 or tag is not None and tag != t:
                break
            tag = t
            p += 2
        done = p
    return out


def _class_family(f):
    """The class an anchor is matched by. An extrude's class may have been corrected from
    KeyWords after its tag was read, so all extrude classes are one family and the numbering
    decides which of their introducing records a tag belongs to."""
    return "extrude" if f.cls in _EXTRUDES else f.cls


def _listable(f):
    """Whether a mirror or pattern can name this feature: a sketch, on one plane or in space,
    only marks a place in the numbering."""
    return f.kind not in _UNLISTED and "ProfileFeature" not in f.cls


# How much likelier a listed number is the feature just before its pattern than another place
# that fits the numbering equally well: twice the log of odds of four to one.
_JUST_BEFORE = 2.772588722239781


def _assign(wanted, places):
    """Align the numbers, then again preferring the feature just before each mirror or pattern
    where the numbering cannot tell two neighbours apart. How far a preference reaches is set by
    how evenly the numbering ran the first time."""
    first = _align(wanted, places, 0.0)
    if first is None:
        return None
    second = _align(wanted, places, _JUST_BEFORE * first[1] / len(wanted))
    return second[0]


def _align(wanted, places, preference):
    """Align numbered references with ordered feature places using class anchors.
    Returns the places and the cost of the alignment.

    wanted maps numbers to (latest permitted offset, introduced class family, listed).
    places contain (offset, archive count, class family, introduced class, name, listable).
    """
    # Each path stores its last place, lead, offset, cost and a linked history.
    ways = [(None, 0.0, 0.0, 0.0, None)]
    for number, (before, brings, is_listed) in sorted(wanted.items()):
        following = []
        just_before = max((i for i, p in enumerate(places) if p[0] < before and p[5]), default=None) if is_listed else None
        # Every transition adds a nonnegative cost. Once a path's accumulated
        # cost exceeds the best result, later paths cannot improve it.
        previous = sorted(enumerate(ways), key=lambda item: item[1][3])
        for i, (offset, counted, family, new_class, _name, listable) in enumerate(places):
            if (offset >= before or brings is not None and not (new_class and family == brings)
                    or is_listed and not listable):
                continue
            lead = number - counted
            best = None
            for rank, (last, old_lead, old_offset, cost, history) in previous:
                if best is not None and cost > best[0]:
                    break
                if last is not None and last >= i:
                    continue
                delta = lead - old_lead
                score = cost + delta * delta / ((offset - old_offset) / 1000.0 + 1.0) * (9.0 if delta < 0 else 1.0)
                if best is None or score < best[0] or score == best[0] and rank < best[1]:
                    best = (score, rank, history)
            if best is not None:
                score = best[0] - (preference if i == just_before else 0.0)
                following.append((i, lead, offset, score, (number, i, best[2])))
        if following:
            ways = following
        elif is_listed:
            return None
    best_way = min(ways, key=lambda way: way[3])
    history = best_way[4]
    result = {}
    while history is not None:
        number, i, history = history
        result[number] = i
    return result, best_way[3]


def read_sources(b, records, feats):
    """Populate sources only when the complete set of listed numbers can be aligned."""
    starts = sorted(f.offset for f in feats if f.kind != "absorbed")
    lists = []
    for f in feats:
        if f.kind not in ("mirror", "pattern"):
            continue
        i = bisect_left(starts, f.offset + 1)
        end = starts[i] if i < len(starts) else len(b)
        numbers = listed(b, f.offset, end)
        if numbers:
            lists.append((f, numbers))
    if not lists:
        return
    wanted = {}
    for f, numbers in lists:
        for number in numbers:
            old = wanted.get(number)
            wanted[number] = (min(old[0], f.offset) if old else f.offset, old[1] if old else None, True)

    # Every feature that repeats an already introduced class carries that class's number in its
    # tag, and the object that introduced the class has the next number.
    offsets = [r.offset for r in records]
    order = [f for f in sorted(feats, key=lambda f: f.offset) if 0 <= f.offset <= len(b) - 2]
    for f in order:
        tag = _u16(b, f.offset)
        if not f.cls or not tag & 0x8000 or tag == 0xffff:
            continue
        number = (tag & 0x7fff) + 1
        old = wanted.get(number)
        wanted[number] = (min(old[0], f.offset) if old else f.offset,
                          old[1] if old and old[1] is not None else _class_family(f),
                          old[2] if old else False)

    places = []
    for f in order:
        k = bisect_left(offsets, f.offset)
        if k < len(offsets) and offsets[k] == f.offset:
            count = records[k].number
        elif k:
            count = records[k - 1].number + 1
        else:
            continue
        places.append((f.offset, count, _class_family(f), _u16(b, f.offset) == 0xffff, f.name, _listable(f)))
    assigned = _assign(wanted, places)
    if assigned is not None:
        for f, numbers in lists:
            indices = sorted({assigned[n] for n in numbers if n in assigned})
            f.sources = [places[i][4] for i in indices]


def read_pattern_records(b, records, feats):
    """Complete mirror and pattern fields after the feature tree has been ordered."""
    starts = sorted(f.offset for f in feats)
    for f in feats:
        if f.cls not in _PATTERNS:
            continue
        i = bisect_left(starts, f.offset + 1)
        end = starts[i] if i < len(starts) else len(b)
        skip = skipped_copies(b, records, f.offset, end)
        if skip:
            f.pattern["skip"] = skip
    read_sources(b, records, feats)
