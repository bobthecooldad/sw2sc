"""Read stored sketch lettering without assuming a font or inventing its placement.

The contour table describes closed runs of planar points. Kind 1 has two points
and kind 2 has intermediate samples. The samples do not establish an analytic
curve or a text baseline. Keep the original values until placement and editing
can be checked against the source and target solids.
"""
from __future__ import annotations

from dataclasses import dataclass
import math
import struct


@dataclass
class Segment:
    kind: int
    points: list[tuple[float, float, float]]


@dataclass
class Text:
    words: str
    display_position: tuple[float, float, float]
    mode: int
    font: str | None
    height: float | None
    size_hint: int | None
    contours: list[list[Segment]]


def _string(b, p, end):
    if p + 4 > end or b[p:p + 3] != b"\xff\xfe\xff":
        return None
    n = b[p + 3]
    p += 4
    if n == 255:
        if p + 2 > end:
            return None
        n = struct.unpack_from("<H", b, p)[0]
        p += 2
    if n > 4096 or p + 2 * n > end:
        return None
    try:
        return b[p:p + 2 * n].decode("utf-16le"), p + 2 * n
    except UnicodeDecodeError:
        return None


def _payloads(b, tags, name, start, end):
    """Offsets of class payloads, including first declarations and references."""
    needle = name.encode("ascii")
    p = b.find(needle, start, end)
    out = []
    while p >= 0:
        if (p >= start + 6 and b[p - 6:p - 4] == b"\xff\xff"
                and struct.unpack_from("<H", b, p - 2)[0] == len(needle)):
            out.append((p - 6, p + len(needle)))
        p = b.find(needle, p + len(needle), end)
    for tag, cls in tags.items():
        if cls != name or not 0x8000 <= tag < 0xffff:
            continue
        needle = struct.pack("<H", tag)
        p = b.find(needle, start, end)
        while p >= 0:
            out.append((p, p + 2))
            p = b.find(needle, p + 2, end)
    return sorted(set(out))


def _contours(b, p, end):
    if p + 4 > end:
        return None
    n = struct.unpack_from("<I", b, p)[0]
    p += 4
    if not 0 < n <= 256 or p + 4 * n > end:
        return None
    counts = struct.unpack_from("<" + "I" * n, b, p)
    p += 4 * n
    k = sum(counts)
    if any(c == 0 for c in counts) or k > 4096 or p + 8 * k > end:
        return None
    kinds = struct.unpack_from("<" + "I" * k, b, p)
    p += 4 * k
    lengths = struct.unpack_from("<" + "I" * k, b, p)
    p += 4 * k
    if (any(t not in (1, 2) or (t == 1 and m != 2) or (t == 2 and m < 3)
            for t, m in zip(kinds, lengths))
            or sum(lengths) > 65536 or p + 24 * sum(lengths) > end):
        return None
    segments = []
    for kind, length in zip(kinds, lengths):
        pts = [struct.unpack_from("<ddd", b, p + 24 * i) for i in range(length)]
        p += 24 * length
        if (any(not all(math.isfinite(v) and abs(v) < 1e6 for v in pt)
                or abs(pt[2]) > 1e-10 for pt in pts)
                or math.dist(pts[0], pts[-1]) <= 1e-12):
            return None
        segments.append(Segment(kind, pts))
    contours, pos = [], 0
    for count in counts:
        loop = segments[pos:pos + count]
        pos += count
        if any(math.dist(seg.points[-1], loop[(i + 1) % count].points[0]) > 1e-9
               for i, seg in enumerate(loop)):
            return None
        contours.append(loop)
    return contours, p


def _placements(b, p, end, contours):
    """Each contour's place, where the record keeps lettering letter by letter, else None.

    After the contours come two flags, a character count, each character's place in the sketch
    and how many of the contours are its own. A letter's contours are stored from its place.
    """
    if p + 12 > end:
        return None
    a, b_, n = struct.unpack_from("<III", b, p)
    if a > 1 or b_ > 1 or not 0 < n <= 4096 or p + 12 + 28 * n > end:
        return None
    own = struct.unpack_from("<" + "I" * n, b, p + 12 + 24 * n)
    if sum(own) != contours:
        return None
    out = []
    for i, count in enumerate(own):
        at = struct.unpack_from("<ddd", b, p + 12 + 24 * i)
        if not all(math.isfinite(v) and abs(v) < 1e6 for v in at) or abs(at[2]) > 1e-10:
            return None
        out += [at] * count
    return out


def _text(b, p, end, tags):
    value = _string(b, p, end)
    if value is None:
        return None
    words, p = value
    if not words or p + 28 > end:
        return None
    position = struct.unpack_from("<ddd", b, p)
    mode = struct.unpack_from("<I", b, p + 24)[0]
    if not all(math.isfinite(v) and abs(v) < 1e6 for v in position):
        return None
    p += 28
    font = height = hint = None
    # older versions keep four more bytes in the character format
    if mode == 1:
        if p + 2 > end:
            return None
        tag = struct.unpack_from("<H", b, p)[0]
        if tag == 0xffff:
            name = b"utCharFormat_c"
            if p + 6 + len(name) > end or struct.unpack_from("<H", b, p + 4)[0] != len(name) \
                    or b[p + 6:p + 6 + len(name)] != name:
                return None
            p += 6 + len(name)
        elif 0x8000 <= tag < 0xffff and tags.get(tag, "utCharFormat_c") == "utCharFormat_c":
            # 0x7fff: a large file writes the class number in the next four bytes
            p += 6 if tag == 0x7fff else 2
        else:
            return None
        value = _string(b, p, end)
        if value is None:
            return None
        font, p = value
        if p + 100 > end:
            return None
        raw_height = struct.unpack_from("<d", b, p)[0]
        if not math.isfinite(raw_height):
            return None
        height = raw_height if raw_height > 0 else None
        hint = struct.unpack_from("<I", b, p + 8)[0]
        formats = [p + 100, p + 104]
    elif mode == 3:
        if p + 38 > end or struct.unpack_from("<HI", b, p) not in ((0, 0), (0, 2)):
            return None
        if not all(math.isfinite(x) for x in struct.unpack_from("<dddd", b, p + 6)):
            return None
        formats = [p + 38]
    else:
        return None
    found = next((c for c in (_contours(b, q, end) for q in formats) if c), None)
    if found is None:
        return None
    contours, p = found
    places = _placements(b, p, end, len(contours))
    for i, loop in enumerate(contours):
        x, y = (places[i] if places else position)[:2]
        for segment in loop:
            segment.points = [(u + x, v + y, w) for u, v, w in segment.points]
    return Text(words, places[0] if places else position, mode, font, height, hint, contours)


def read(b, tags, start, end):
    """Return whether a text handle was found and the independently parsed records."""
    end = min(end, len(b))
    handles = [(a, p) for a, p in _payloads(b, tags, "sgTextHandle", start, end)
               # the first two bytes are a small number of the handle's own
               if p + 6 <= end and b[p + 1:p + 6] == b"\x00\xff\xff\xff\xff"]
    # Each lettering is a counted string followed by its place and outlines. Only the first is
    # sure to carry a class number the reader knows, and the whole layout is checked, so every
    # string after the first handle is tried. A later sketch's handle may carry only a class
    # number the reader doesn't know; where an earlier sketch named the class, every string of
    # the sketch is tried.
    if not handles and b.find(b"sgTextHandle", 0, start) < 0:
        return False, []
    texts = []
    p = b.find(b"\xff\xfe\xff", handles[0][0] if handles else start, end)
    while p >= 0:
        value = _text(b, p, end, tags)
        if value is not None:
            texts.append(value)
        p = b.find(b"\xff\xfe\xff", p + 3, end)
    return bool(handles or texts), texts


def unique_saved_plane(texts, planes, vertices, tolerance=1e-8):
    """Return the unique sketch plane on which every stored text endpoint meets the saved solid.

    The contours are already in sketch-local metres. A candidate is accepted
    only when every endpoint is within ``tolerance`` metres of a saved-solid vertex. Candidate
    planes that place the endpoints at the same world coordinates are one placement; zero or more
    than one distinct matching placement leaves the source frame unresolved.
    """
    # a layout that names no font (mode 3) is placed the same way and written as its outlines only
    if not texts or not all(t.contours for t in texts):
        return None
    vertices = [tuple(v) for v in vertices]
    if not vertices or not math.isfinite(tolerance) or tolerance <= 0:
        return None
    endpoints = []
    for loop in (c for t in texts for c in t.contours):
        for segment in loop:
            endpoints.extend((segment.points[0], segment.points[-1]))
    if not endpoints:
        return None
    local = [(p[0], p[1]) for p in endpoints]
    placements = []
    for index, (axes, origin, _how) in enumerate(planes):
        x, y, _normal = axes
        world = [tuple(origin[k] + u * x[k] + v * y[k] for k in range(3)) for u, v in local]
        if any(min(math.dist(p, q) for q in vertices) > tolerance for p in world):
            continue
        same = next((i for i, (prior, _indices) in enumerate(placements)
                     if all(math.dist(a, b) <= tolerance for a, b in zip(prior, world))), None)
        if same is None:
            placements.append((world, [index]))
        else:
            placements[same][1].append(index)
    return placements[0][1][0] if len(placements) == 1 else None


def prepare_saved_text(sw, feats):
    """Resolve text-only sketches against the saved solid before checking the feature tree.

    Returns the same vertices to the design writer. Other unread entities remain blockers.
    """
    if not any(f.sketch and f.sketch.texts for f in feats):
        return None
    from . import geometry, parasolid, xtgeom
    vertices = []
    # every vertex read is an exact point of the saved solid, so a source or face the reader
    # can't follow only leaves fewer to match
    for _, data in geometry.parasolid_sources(sw):
        try:
            conv = xtgeom.Converter(parasolid.read(data))
            for body in conv.bodies():
                for shell in body.outer + body.voids:
                    for face in shell.faces:
                        for loop in face.loops:
                            if loop.vertex:
                                vertices.append(loop.vertex.point)
                            for edge, _ in loop.edges:
                                vertices.extend(v.point for v in (edge.start, edge.end) if v)
        except (ValueError, KeyError, IndexError, TypeError, ArithmeticError):
            continue
    promote_saved_text(feats, vertices)
    return vertices or None


def promote_saved_text(feats, vertices):
    """Promote only a uniquely placed text sketch with no other unread entities."""
    from . import features
    placed = set()
    # lettering that no solid feature takes, or that only a wrap takes (onto a face its outlines
    # can't lie on), is where its record puts it: nothing on the saved solid can say more
    taken = {name for f in feats if f.cls != "moEmboss_c"
             for name in [f.profile, getattr(f, "path", None), *getattr(f, "sections", []),
                          *getattr(f, "guides", [])] if isinstance(name, str)}
    for f in feats:
        sk = f.sketch
        if (f.cls != features.SKETCH or f.kind not in ("sketch", "tbd") or not sk
                or f.reason not in ("", "sketch curves not read")
                or len(sk.problems) != 1 or not sk.problems[0].startswith("sketch text: ")):
            continue
        plane = unique_saved_plane(sk.texts, sk.planes, vertices)
        if plane is None and f.name not in taken and sk.texts and sk.planes:
            plane = sk.choice
        if plane is None:
            continue
        sk.choice = plane
        sk.problems.clear()
        f.kind, f.reason = "sketch", ""
        placed.add(f.name)
    for f in feats:
        if f.profile not in placed:
            continue
        if f.kind in ("boss", "cut"):
            f.from_face = False
        if f.kind == "tbd" and f.reason == "its sketch's curves weren't read":
            kind = {features.BOSS: "boss", features.CUT: "cut"}.get(f.cls)
            if kind:
                f.kind, f.reason, f.from_face = kind, "", False
