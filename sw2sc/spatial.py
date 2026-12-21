"""Read unambiguous straight segments of a SolidWorks 3D sketch from point handles.

The sketch's point records carry the line handle and its curve number.  Each
line must occur at exactly two distinct model-space points. Arc and other handles
remain unresolved, and the caller keeps the sketch marked partial.
"""
from __future__ import annotations

import math
import re
import struct

_POINT = re.compile(rb"\xff\xff[\x07\x1f]\x00")
_ONE = struct.pack("<d", 1.0)


def _line_flags(b: bytes, start: int, end: int, line_pairs: set) -> dict:
    """Match segment construction flags to their recorded model-space endpoints.

    Point-handle ids and segment ids have separate numbering. Keep an endpoint
    pair only when its segment records agree on the flag.
    """
    points, segments, by_id = [], [], {}
    for m in _POINT.finditer(b, max(0, start), end):
        h = m.start()
        if h < 4 or h + 35 > end or b[h + 13:h + 17] != b"\0\0\x80\xbf" or b[h + 33:h + 35] != b"\x80\xbf":
            continue
        j = b.find(b"\xf0\x3f", h, min(end, h + 80)) - 6
        if j < h or b[j:j + 8] != _ONE:
            continue
        t = j + (16 if j + 16 <= end and b[j + 8:j + 16] == bytes(8) else 8)
        if t + 2 <= end and b[t:t + 2] == b"\x0e\0":
            p = struct.unpack_from("<3d", b, t + 2) if t + 26 <= end else None
            p = p if p and all(math.isfinite(v) and abs(v) < 10 for v in p) else None
            points.append(p)
            pid = struct.unpack_from("<I", b, h - 4)[0]
            if pid <= 0xffff:
                # A repeated id with different coordinates cannot identify a point.
                by_id[pid] = p if pid not in by_id or by_id[pid] == p else None
        elif t + 32 <= end:
            a, c, flag = struct.unpack_from("<3H", b, t)
            if flag in (0, 1) and b[t + 28:t + 32] == b"\xff\xff\x1f\0":
                segments.append((a, c, flag))
    def flags_for(resolve):
        flags = {}
        for a, c, flag in segments:
            pa, pc = resolve(a), resolve(c)
            if pa is None or pc is None or pa == pc:
                continue
            key = tuple(sorted((pa, pc)))
            flags.setdefault(key, set()).add(flag)
        return flags

    positions = flags_for(lambda i: points[i] if i < len(points) else None)
    ids = flags_for(lambda i: by_id.get(i + 1))
    # Some streams number segment endpoints by point id, others by record
    # position. Switch only when at least two normal segments corroborate
    # complete line handles and the id interpretation has more support.
    score = lambda flags: sum(flags.get(pair) == {1} for pair in line_pairs)  # noqa: E731
    if score(ids) >= 2 and score(ids) > score(positions):
        # Preserve positional evidence for lines absent from the selected id
        # mapping. An explicit id flag takes precedence, including conflicts.
        positions.update(ids)
    return positions


def read_spatial_lines(b: bytes, start: int, end: int, tags: dict) -> list:
    """Return (curve id, start, end) in metres for each complete line handle."""
    end = min(end, len(b))
    groups, bad = {}, set()
    for m in _POINT.finditer(b, max(0, start), end):
        h = m.start()
        if h < 4 or h + 35 > end or b[h + 13:h + 17] != b"\0\0\x80\xbf" or b[h + 33:h + 35] != b"\x80\xbf":
            continue
        pid = struct.unpack_from("<I", b, h - 4)[0]
        if pid > 0xffff:
            continue
        j = b.find(b"\xf0\x3f", h, min(end, h + 80)) - 6
        if j < h or b[j:j + 8] != _ONE:
            continue
        k = j + (18 if b[j + 8:j + 16] == bytes(8) else 10)
        if k + 28 > end:
            continue
        xyz = struct.unpack_from("<3d", b, k)
        kind = struct.unpack_from("<H", b, k + 24)[0]
        if not all(math.isfinite(v) and abs(v) < 10 for v in xyz):
            continue
        x = k + 28
        handles = []
        complete = False
        for _ in range(16):
            if x + 10 > end:
                break
            if b[x:x + 2] == b"\xff\xff":
                size = struct.unpack_from("<H", b, x + 4)[0]
                if x + 6 + size > end:
                    break
                name = b[x + 6:x + 6 + size].decode("latin1")
                x += 6 + size
            else:
                tag = struct.unpack_from("<H", b, x)[0]
                if not tag & 0x8000 or tag == 0xffff:
                    complete = True
                    break
                name = tags.get(tag)
                x += 2
            if x + 10 > end or b[x + 2:x + 6] != b"\xff" * 4:
                break
            cid = struct.unpack_from("<H", b, x)[0]
            x += 10
            if name == "sgLineHandle":
                handles.append(cid)
        # A damaged point cannot invalidate independently corroborated segments.
        # Any line named before the damage remains unresolved.
        for cid in handles:
            if not complete or kind not in (0, 1, 8):
                bad.add(cid)
            else:
                pts = groups.setdefault(cid, [])
                if xyz not in pts:
                    pts.append(xyz)
    pairs = {tuple(sorted(ps)) for cid, ps in groups.items()
             if cid not in bad and len(ps) == 2 and math.dist(*ps) >= 1e-9}
    flags = _line_flags(b, start, end, pairs)
    return [(cid, *groups[cid]) for cid in sorted(groups)
            if cid not in bad and len(groups[cid]) == 2 and math.dist(*groups[cid]) >= 1e-9
            and flags.get(tuple(sorted(groups[cid]))) == {1}]
