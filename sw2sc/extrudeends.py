"""Read an extrusion's direction flag and end condition from its `moEndSpec_c` record.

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
"""
from __future__ import annotations

import struct
from collections import Counter

_DECLARED = b"\x0b\x00moEndSpec_c"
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


def annotate(sw, feats: list | None) -> list | None:
    """Give each extrusion the direction flag its file records, and its end type where the record
    list didn't give one. A feature with no spec of the checked layout, with two of them, or with
    a class tag other than the file's usual one is left as it was read."""
    from .features import feature_stream
    stream = feature_stream(sw) if feats else None
    b = sw.streams.get(stream) if stream else None
    if not b:
        return feats
    offsets = sorted({f.offset for f in feats})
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


def recorded_direction(f, operation: str | None = None) -> str | None:
    """The side of its sketch the file records for an extrusion made as `operation`, or None."""
    reverse = getattr(f, "reverse_direction", None)
    if reverse is None or f.mid_plane:
        return None
    cut = operation == "cut" or (operation is None and f.kind == "cut")
    return "positive" if reverse == cut else "negative"


def order_ways(f, operation: str | None, ways: list) -> list:
    """An extrusion's (direction, span, start) choices in the order to try them. The recorded
    direction comes before the others, except that a symmetric choice already put first (two
    recorded sides, for one) stays first. A start inferred from the solid built so far stands in
    for a sketch plane the file didn't give, so it comes after those on the sketch's own plane."""
    side = recorded_direction(f, operation)
    first = {side, "symmetric"} if ways and ways[0][0] == "symmetric" else {side}
    return sorted(ways, key=lambda w: (side is not None and w[0] not in first, w[2] is not None))
