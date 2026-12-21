"""Byte-level dump of one sketch's entity stream, cross-referencing every id space a relation
handle could number against. Read only, no kernel.

    python tools/raw_sketch.py PART.sldprt SKETCH_NAME [--delta N]

SolidWorks numbers a sketch's curves in more than one space, and they disagree (stream_census
measures 58% agreement where both are present). This shows, for one sketch, the raw records:
  - point records: pid and the (tag, cid) handle list each carries (the point-handle-list cid
    space that keys curve_of),
  - entity curve records (S): their u32 id and the point-list positions of their ends/centre
    (the curve-record id space that keys srec_geom),
  - the relations: their raw (kind, hid) curve handles.
Then, for each relation curve handle, whether hid is an S-record id, a point-handle cid, or
neither, and at which small delta each space would hit. This is what explains the +/-1 drift:
whether the relation numbers by the curve-record id, the point-handle cid, or a third count.
"""
from __future__ import annotations

import argparse
import collections
import os
import re
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from sw2sc import features, sketchread  # noqa: E402
from sw2sc.swfile import SwFile  # noqa: E402


def point_handle_lists(b, s, e):
    """(pid, [(tag, cid), ...]) for every point record, straight from the bytes: the handle list
    that follows a point's x,y. Mirrors _read_sketch_once's scan but keeps the raw (tag, cid)."""
    out = []
    for m in re.finditer(rb"\xff\xff[\x07\x1f]\x00", b[s:e]):
        i = s + m.start()
        j = b.find(b"\x1e\x00", i + 30, i + 80)
        if j < 0 or j + 22 > len(b) or not (b[j - 2:j] == b"\xf0\x3f" or b[j - 10:j] == b"\xf0\x3f" + bytes(8)):
            continue
        pid = struct.unpack_from("<I", b, i - 4)[0]
        if pid == 0xFFFFFFFF:
            continue
        k = j + 18 + 4
        handles = []
        for _ in range(16):
            if b[k:k + 2] == b"\xff\xff":
                ln = struct.unpack_from("<H", b, k + 4)[0]
                k += 6 + ln
                continue
            tag = struct.unpack_from("<H", b, k)[0]
            if not tag & 0x8000 or tag == 0xFFFF:
                break
            k += 2
            cid = struct.unpack_from("<H", b, k)[0]
            if b[k + 2:k + 6] != b"\xff\xff\xff\xff":
                break
            handles.append((tag, cid))
            k += 10
        out.append((pid, handles))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("part")
    ap.add_argument("sketch")
    ap.add_argument("--delta", type=int, default=6)
    a = ap.parse_args()
    sw = SwFile(a.part)
    b = sw.streams.get(features.feature_stream(sw) or features.STREAM)
    feats = features.read(sw)
    sk = next((f.sketch for f in (feats or []) if f.kind == "sketch" and f.sketch.name == a.sketch), None)
    if sk is None:
        print("sketch not found; have:", [f.sketch.name for f in (feats or []) if f.kind == "sketch"])
        return
    s, e = sk.offset, sk.end
    print(f"sketch {sk.name!r} window {s}..{e}  lines={len(sk.lines)} arcs={len(sk.arcs)} circles={len(sk.circles)}")

    # S records (entity curve records): u32 id + ends/centre as point-list positions
    ents = sketchread._entities(b, s, e)
    srecs = [x for x in ents if x[0] == "S" and x[1] != 0xFFFFFFFF]
    pts = [x for x in ents if x[0] == "P"]
    print(f"\nentity records: {len(pts)} points, {len(srecs)} curve(S) records")
    print("S-record id space (srec_geom keys):")
    for _t, sid, ac, cf, flag, tail in srecs:
        kind = "arc/circle" if tail[1] == 0xFFFE else "line"
        print(f"   S id={sid:#06x} ({sid}) kind={kind} ends=({ac},{cf}) flag={flag} tail0={tail[0]}")
    print("srec_geom keys:", sorted(sk.srec_geom))

    # point-handle-list cid space
    phl = point_handle_lists(b, s, e)
    phl_cids = collections.defaultdict(set)   # class-tag -> cids
    all_phl_cids = set()
    for pid, handles in phl:
        for tag, cid in handles:
            all_phl_cids.add(cid)
            phl_cids[tag].add(cid)
    print(f"\npoint-handle-list cid space: {len(all_phl_cids)} distinct cids across {len(phl)} point records")
    print("curve_of keys:", sorted(sk.curve_of))

    # relations: raw handles, cross-referenced
    print(f"\nrelations ({len(sk.relations)}):")
    srec_ids = {x[1] for x in srecs}
    for t, groups in sk.relations:
        for g in groups:
            desc = []
            for k, h in g:
                if k not in ("line", "arc"):
                    desc.append(f"{k}:{h}")
                    continue
                in_srec = h in srec_ids
                in_phl = h in all_phl_cids
                in_curve0 = (k, h) in sk.curve_of
                ds = [d for d in range(-a.delta, a.delta + 1) if d and (k, h + d) in sk.curve_of]
                desc.append(f"{k}:{h}[srec={'Y' if in_srec else 'n'} phl={'Y' if in_phl else 'n'} "
                            f"curve0={'Y' if in_curve0 else 'n'} shift={ds}]")
            print(f"   kind={t}: " + " ".join(desc))


if __name__ == "__main__":
    main()
