"""Combined bodies: the operation and which bodies it takes, read from the combine's own record.
See docs/clean-room.md, "Whole-body mirrors and combines"."""
from __future__ import annotations

import re
import struct

_HEADERS = (153, 141)      # from the end of the feature's name to the list of its bodies; the second in old files
_BODY = re.compile(rb"(?=[\x80-\xff]\x02\x00{6}(.{4})\1)", re.S)   # a body: its number, twice
_TRAILER = b"\xc7\xcf\xff\xff" + bytes(4)
_OPERATIONS = {0: "join", 1: "cut"}   # no other number has been seen


def read_combine(b: bytes, start: int, end: int):
    """(operation or None, the numbers of its bodies with the main one first, or [])."""
    end = min(end, len(b))
    return _operation(b, start, end), _bodies(b, start, end)


def _operation(b: bytes, start: int, end: int):
    at = b.rfind(_TRAILER, start, end)
    if at < 0:
        return None
    at += len(_TRAILER)
    word = lambda k: struct.unpack_from("<I", b, at + k)[0] if at + k + 4 <= end else None
    if not 9000 <= (word(0) or 0) < 100000:     # older ones keep no counter to find the operation by
        return None
    k = 12 if word(12) else 16
    if word(k) == 0xFFFFFFFF:
        k += 4
    if not word(k) or word(k + 4) != 0:
        return None
    return _OPERATIONS.get(word(k + 8))


def _bodies(b: bytes, start: int, end: int) -> list:
    name = b.find(b"\xff\xfe\xff", start, end)
    if name < 0 or name + 4 > end:
        return []
    past = name + 4 + 2 * b[name + 3]
    for skip in _HEADERS:
        h = past + skip
        if h + 14 > end:
            continue
        one, count, _tag, two, n = struct.unpack_from("<IHHIH", b, h)
        if (one, count, two) != (1, 1, 1) or not 2 <= n <= 1000 or h + 14 + 2 * n > end:
            continue
        got = [struct.unpack("<I", m[1])[0] for m in _BODY.finditer(b, h + 14 + 2 * n, end)]
        got = [x for x in got if 0 < x < 0x10000]
        return got if len(got) == n and len(set(got)) == n else []
    return []


def reason(operation, bodies) -> str:
    """Why a combine is left out."""
    if operation is None:
        return "combine: its operation isn't read"
    if not bodies:
        return "combine: its main and tool bodies aren't read"
    return f"combine: {operation} of {len(bodies)} bodies, not matched to the bodies of the design yet"
