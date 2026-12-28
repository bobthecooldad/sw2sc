"""A loft's sections and guide curves: the sketches its records name, in the order written."""
from __future__ import annotations

import struct


def read_loft(b: bytes, recs: list, start: int, end: int, sketches: set) -> tuple[list, list]:
    """The sketches (feature ids among `sketches`) a loft's records name: its profiles, in the order
    it goes through them, and those its guide curves are drawn in. Each profile and guide record
    (`moCompProfile_c`) holds its sketch's id after 12 zero bytes; the guides follow the first
    `moWireContact_c`."""
    sections, guides = [], []
    own = [r for r in recs if start < r.offset < end]
    wired = False
    for i, r in enumerate(own):
        wired = wired or r.cls == "moWireContact_c"
        if r.cls != "moCompProfile_c":
            continue
        stop = next((x.offset for x in own[i + 1:]
                     if x.cls in ("moCompProfile_c", "moGeneralCurveRef_w", "moWireContact_c")), end)
        stop = min(stop, len(b))
        named = next((n for o in range(r.offset, stop - 15) if b[o:o + 12] == bytes(12)
                      for n in struct.unpack_from("<I", b, o + 12) if n in sketches), None)
        if named is None:
            continue
        if not wired:
            sections.append(named)
        elif named not in guides and named not in sections:
            guides.append(named)
    return sections, guides


def planes_on_guides(sections: list, guides: list) -> None:
    """A guide curve touches every profile, so a profile sketch with more than one plane read is on
    the one that puts most of its corners on the guides' ends: that one is tried first."""
    ends = [e for g in guides for line in g.sketch.spatial_lines for e in line[1:]]
    for f in sections:
        sk = f.sketch
        corners = [sk.points[k] for line in sk.lines for k in line[:2] if k in sk.points]

        def on(plane):
            (x, y, _n), o = plane[0], plane[1]
            n = 0
            for c in corners:
                at = [o[k] + c[0] * x[k] + c[1] * y[k] for k in range(3)]
                n += any(all(abs(e[k] - at[k]) < 1e-7 for k in range(3)) for e in ends)
            return n

        if sk.planes:
            i = max(range(len(sk.planes)), key=lambda i: on(sk.planes[i]))
            if on(sk.planes[i]):
                sk.planes.insert(0, sk.planes.pop(i))
