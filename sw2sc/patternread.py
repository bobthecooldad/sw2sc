"""Read the source features and skipped instances named by a mirror or pattern.

Object numbers in the list can run ahead of the archive reader's count. Class
introductions provide anchors for aligning the numbers to features in stream
order. A list is left unresolved when no ordered assignment can be made.
"""
from __future__ import annotations

from bisect import bisect_left
import struct


_BRINGS = {"mirror", "pattern", "fillet", "sheetfold", "sheetedge", "cut",
           "boss", "chamfer", "hole", "sheettab"}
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


def _assign(wanted, places):
    """Align numbered references with ordered feature places using class anchors.

    wanted maps numbers to (latest permitted offset, introduced kind, listed).
    places contain (offset, archive count, kind, introduced class, name).
    """
    # Each path stores its last place, lead, offset, cost and a linked history.
    ways = [(None, 0.0, 0.0, 0.0, None)]
    for number, (before, brings, is_listed) in sorted(wanted.items()):
        following = []
        # Every transition adds a nonnegative cost. Once a path's accumulated
        # cost exceeds the best result, later paths cannot improve it.
        previous = sorted(enumerate(ways), key=lambda item: item[1][3])
        for i, (offset, counted, kind, new_class, _name) in enumerate(places):
            if offset >= before or brings is not None and not (new_class and kind == brings):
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
                following.append((i, lead, offset, best[0], (number, i, best[2])))
        if following:
            ways = following
        elif is_listed:
            return None
    history = min(ways, key=lambda way: way[3])[4]
    result = {}
    while history is not None:
        number, i, history = history
        result[number] = i
    return result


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

    offsets = [r.offset for r in records]
    order = sorted(feats, key=lambda f: f.offset)
    for f in order:
        if f.kind not in _BRINGS or f.offset < 0 or f.offset + 2 > len(b):
            continue
        k = bisect_left(offsets, f.offset)
        tag = _u16(b, f.offset)
        if k < len(offsets) and offsets[k] == f.offset or not tag & 0x8000 or tag == 0xffff:
            continue
        number = (tag & 0x7fff) + 1
        old = wanted.get(number)
        wanted[number] = (min(old[0], f.offset) if old else f.offset,
                          old[1] if old and old[1] is not None else f.kind,
                          old[2] if old else False)

    places = []
    for f in order:
        if f.kind in ("absorbed", "sketch", "plane", "sheetrule") or not 0 <= f.offset <= len(b) - 2:
            continue
        k = bisect_left(offsets, f.offset)
        if k < len(offsets) and offsets[k] == f.offset:
            count = records[k].number
        elif k:
            count = records[k - 1].number + 1
        else:
            continue
        places.append((f.offset, count, f.kind, _u16(b, f.offset) == 0xffff, f.name))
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
