"""The sketch regions an extrude takes, read from its own record.

An extrude of part of a sketch keeps what was picked in a `moContourChooser_c`, written between
the sketch's record and the extrude's own. It holds a u16 count of picked regions (0: nothing was
picked, the whole sketch is used) and one `moOneContour_c` per region: a u16 count of edges, then
an edge reference (`moEdgeRef_c`) for each edge round the region. An edge reference is

    <class> 01 00*7  <u32 4 or 5>  <u8> <u8 0..7> 00 00  00*4  <16 bytes>  00 00

and four references of `<class> 00 00 <moFR_c>`: the region's face, the curve before, the curve
after and the edge's own curve. A `moFR_c` ends `<u32 sketch id> <u32 stamp>`, and for a curve
`<u32 segment number> 00*4`. The first `01` is a u32 up to 3 and the zeros after it can hold a 1 at
the fifth byte; in place of the last `00 00` there can be a vertex, which ends `02 00*11`. The segment number is the u32 before a curve record's own id in the
sketch (`_entities`). The curve's class says which side of it the region lies on, going along the
curve as its record does: `moSegmLeftTrimEdgeIdRep_c` has it on the right (outside a circle) and
`moSegmRightTrimEdgeIdRep_c` on the left (inside a circle). An arc or circle whose record has the
sense -1 is drawn clockwise, and there it is the other way round.

The sketch keeps a list of all its regions in the same layout, each with a u32 from 100000 where the
choice has its class and its count. That list is not a choice and is passed over.

A closed outline that is picked whole is not a region of that record. It follows them, before the
extrude's own record, as `<class> <u16 count> <count u32 segment numbers> 01 00 <u32 place in the list>
01 00 00 00 FF*12`: one curve of it or all of them. An outline whose curves are all since deleted from
the sketch picks nothing. Outlines that are all the sketch has are no choice.

The list of outlines is `<u16 kind> <suObArray class> <u16 count>` and the outlines, the class of each
`moSketchChain_c`. Kind 1 picks them. Kind 2 picks none of them, whichever are named: the regions picked with it
stand, and without any the whole sketch is used.

Nothing is guessed: a record that does not read whole, or names a curve the sketch reader did not
read, is reported and leaves the feature as it was."""
from __future__ import annotations

import math
import re
import struct

from .splines import is_record, outline as spline_outline

_INTRO = rb"\xff\xff[\x00-\x40]\x00"
_TAG = rb"[\x00-\xff][\x80-\xff]"
_KIND = rb"(?:[\x01-\x03]\0\0\0[\x00\x01]|\x04\0\0\0[\x00-\x03])\0\0\0[\x04\x05]\0\0\0"
_EDGE = re.compile(rb"(?:" + _INTRO + rb"\x0b\x00moEdgeRef_c|" + _TAG + rb")" + _KIND +
                   rb"[\x00-\xff][\x00-\x07]\0\0\0{4}.{16}", re.S)
_CONTOUR = re.compile(rb"(?:" + _INTRO + rb"\x0e\x00moOneContour_c|" + _TAG + rb")(?=[\x00-\xff][\x00-\x07](?:"
                      + _TAG + rb"|" + _INTRO + rb"\x0b\x00moEdgeRef_c)" + _KIND + rb")", re.S)
_CHOOSER = re.compile(rb"(?:" + _INTRO + rb"\x12\x00moContourChooser_c|" + _TAG + rb")([\x01-\xff]\x00)(?="
                      + _CONTOUR.pattern + rb")", re.S)
_VERTEX_END = re.compile(rb"\x02\0{11}(?=" + _TAG + rb"\0\0|" + _INTRO + rb"[\x04-\x40]\0mo)", re.S)
_OUTLINE_END = re.compile(rb"\x01\0(.{2})\0\0\x01\0\0\0\xff{12}", re.S)
_WHOLE_SKETCH = re.compile(rb"\x02\0(?:" + _INTRO + rb"\x09\0suObArray|" + _TAG + rb").{2}(?:" + _INTRO +
                           rb"\x0f\0moSketchChain_c|" + _TAG + rb")\Z", re.S)
_NO_CURVE = "a region has a curve the sketch does not"
_WRITTEN_OUT = 600    # the longest a reference that spells out its document has been seen to be


def _class(b: bytes, p: int):
    """The class at p, as its name where it is declared there and its number elsewhere, and the
    offset after it."""
    if p + 6 > len(b):
        return None, p
    v = struct.unpack_from("<H", b, p)[0]
    if v == 0xFFFF:
        n = b[p + 4]
        name = b[p + 6:p + 6 + n]
        if b[p + 3] or b[p + 5] or not re.fullmatch(rb"[A-Za-z_][A-Za-z0-9_]+", name):
            return None, p
        return name.decode("ascii"), p + 6 + n
    return (v, p + 2) if v >= 0x8000 else (None, p)


def _reference(b: bytes, p: int, sketches: set, known):
    """One reference: (its class, (sketch id, stamp), segment number or None, the next offset)."""
    cls, q = _class(b, p)
    if cls is None or b[q:q + 2] != b"\0\0":
        return None
    frame, r = _class(b, q + 2)
    if frame is None:
        return None
    for a in (r + 2, *range(r + 4, r + _WRITTEN_OUT)):
        if a + 16 > len(b):
            return None
        at = struct.unpack_from("<II", b, a)
        if known is None:
            if at[0] not in sketches or at[1] < 0x10000000:
                continue
        elif at != known:
            continue
        number, zero = struct.unpack_from("<II", b, a + 8)
        if number and not zero:
            return cls, at, number, a + 16
        if not number:       # a face, or no neighbour: the number is 0, and newer files add a u16
            nxt = a + 14 if b[a + 12:a + 14] == b"\0\0" else a + 12
            return cls, at, None, nxt
    return None


def _contour(b: bytes, p: int, sketches: set, known):
    """The region whose edge count is at p: ([(before, after, own number, own class)], sketch, next)."""
    count = struct.unpack_from("<H", b, p)[0]
    p += 2
    edges = []
    indexed = []
    for n in range(count):
        m = _EDGE.match(b, p) if n == 0 else _EDGE.search(b, p, p + 100)
        if not m:
            return None
        _cls, header = _class(b, m.start())
        kind, index = struct.unpack_from("<II", b, header)
        p = m.end()
        if kind == 4:
            p = _indexed_vertex(b, p, sketches, known)
            if p is None:
                return None
        elif b[p:p + 2] == b"\0\0":
            p += 2
        else:                   # a vertex goes with it, ended by 02 00*11
            m = _VERTEX_END.search(b, p, p + 2 * _WRITTEN_OUT)
            p = m.end() if m else _model_edge(b, p, sketches, known)
            if p is None:
                return None
        refs = []
        for _ in range(4):
            ref = _reference(b, p, sketches, known)
            if ref is None:
                return None
            known, p = ref[1], ref[3]
            refs.append(ref)
        edges.append((refs[1][2], refs[2][2], refs[3][2], refs[3][0]))
        if kind == 4:
            if count != 4 or index != n or refs[0][2] is not None or not refs[1][2] or not refs[1][2] == refs[2][2] == refs[3][2]:
                return None
            indexed.append(refs[3][2])
    if indexed and (len(indexed) != 4 or len(set(indexed)) != 1):
        return None
    edges = _joined(edges)
    return (edges, known, p) if edges else None


def _indexed_vertex(b: bytes, p: int, sketches: set, known):
    """The references after a vertex of a circle written as four indexed edges."""
    for start in range(p, min(len(b), p + 2 * _WRITTEN_OUT)):
        try:
            ref = _reference(b, start, sketches, known)
            if ref is None or ref[2] is not None:
                continue
            at, key = ref[3], ref[1]
            numbers = []
            for _ in range(3):
                ref = _reference(b, at, sketches, key)
                if ref is None:
                    break
                numbers.append(ref[2])
                at = ref[3]
            if len(numbers) == 3 and numbers[0] and len(set(numbers)) == 1:
                return start
        except (ValueError, struct.error):
            continue
    return None


def _model_edge(b: bytes, p: int, sketches: set, known):
    """Where the references of a model edge start, after a vertex that does not end as the others do:
    the first place four references to faces read. None where there is none."""
    for start in range(p, p + 2 * _WRITTEN_OUT):
        at, seen = start, known
        for _ in range(4):
            ref = _reference(b, at, sketches, seen)
            if ref is None or ref[2] is not None:
                break
            seen, at = ref[1], ref[3]
        else:
            return start
    return None


def _joined(edges: list):
    """The edges without those that are no curve of the sketch (edges of the model, with no number),
    where one lies between two pieces of one curve: the pieces are that curve again. None where one
    lies anywhere else."""
    if all(e[2] is not None for e in edges):
        return edges
    out, lead, gap = [], False, False
    for edge in edges:
        if edge[2] is None:
            lead, gap = lead or not out, bool(out)
        elif out and out[-1][2] == edge[2] and (gap or out[-1][1] is None or edge[0] is None):
            out[-1], gap = (out[-1][0], edge[1], edge[2], out[-1][3]), False
        elif gap:
            return None
        else:
            out.append(edge)
    if (lead or gap) and len(out) > 1:       # (it lies between the last piece and the first)
        if out[0][2] != out[-1][2]:
            return None
        last = out.pop()
        out[0] = (last[0], out[0][1], out[0][2], out[0][3])
    return out


def _region_bound(b: bytes, p: int):
    """The stored bounding sphere of a region, where present."""
    if b[p:p + 6] != b"\0\0\0\0\x01\0":
        return None
    cls, q = _class(b, p + 6)
    if cls is None or b[q:q + 4] != b"\x01\0\0\0" or q + 36 > len(b):
        return None
    values = struct.unpack_from("<dddd", b, q + 4)
    return (cls, values) if all(math.isfinite(v) for v in values) and values[3] > 0 else None


def _round_corner_regions(sk, regions, bounds):
    """Resolve the straight supports of selected corner cells around an inscribed circle.

    The records can name trimmed edges which have no separate sketch curve record.
    Their bounding spheres, the circle and the four straight supports together
    identify the cells. Reject any case where those records leave a choice.
    """
    if len(regions) != 4 or len(bounds) != 4:
        return None
    circle_regions = [i for i, r in enumerate(regions) if len(r) == 1 and r[0][0].startswith("c") and r[0][1] == "inside"]
    if len(circle_regions) != 1:
        return None
    ci = circle_regions[0]
    circle = regions[ci][0][0]
    n = int(circle[1:]) - 1
    if not 0 <= n < len(sk.circles):
        return None
    center, radius = sk.circles[n]
    if center not in sk.points or radius <= 0:
        return None
    cx, cy = sk.points[center]
    tol = max(1e-9, radius * 1e-6)
    near = lambda a, b: abs(a - b) <= tol  # noqa: E731
    results = []
    for axes, origin, _how in sk.planes:
        local = []
        for x, y, z, r in bounds:
            delta = (x - origin[0], y - origin[1], z - origin[2])
            local.append((sum(a * b for a, b in zip(delta, axes[0])),
                          sum(a * b for a, b in zip(delta, axes[1])),
                          sum(a * b for a, b in zip(delta, axes[2])), r))
        if not (near(local[ci][0], cx) and near(local[ci][1], cy) and near(local[ci][3], 2 * math.sqrt(2) * radius)):
            continue
        result, used, aliases = [], set(), {}
        for i, region in enumerate(regions):
            x, y, z, r = local[i]
            if not near(z, local[ci][2]) or abs(z) > tol:
                break
            if i == ci:
                result.append([(circle, "inside")])
                continue
            if len(region) != 3 or (circle, "outside") not in region or not near(r, math.sqrt(2) * radius):
                break
            if not (near(abs(x - cx), radius / 2) and near(abs(y - cy), radius / 2)):
                break
            sx, sy = (1 if x > cx else -1), (1 if y > cy else -1)
            if (sx, sy) in used:
                break
            used.add((sx, sy))
            supports = []
            for axis, target, lo, hi in ((0, cx + sx * radius, cy, cy + sy * radius),
                                         (1, cy + sy * radius, cx, cx + sx * radius)):
                candidates = []
                for j, (a, b) in enumerate(sk.lines):
                    if j in sk.construction or a not in sk.points or b not in sk.points:
                        continue
                    pa, pb = sk.points[a], sk.points[b]
                    if not near(pa[axis], target) or not near(pb[axis], target):
                        continue
                    if min(pa[1-axis], pb[1-axis]) > min(lo, hi) + tol or max(pa[1-axis], pb[1-axis]) < max(lo, hi) - tol:
                        continue
                    cross = (pb[0] - pa[0]) * (y - pa[1]) - (pb[1] - pa[1]) * (x - pa[0])
                    candidates.append((f"l{j + 1}", "left" if cross > 0 else "right"))
                if len(candidates) != 1:
                    break
                supports.append(candidates[0])
            if len(supports) != 2:
                break
            remaining = list(supports)
            for cid, side in region:
                if cid == circle:
                    continue
                if cid.startswith("?"):
                    continue
                if (cid, side) not in remaining:
                    break
                remaining.remove((cid, side))
            else:
                result.append([(circle, "outside"), *supports])
                continue
            break
        else:
            if len(used) == 3 and result not in results:
                results.append(result)
    return results[0] if len(results) == 1 else None


def picked_contours(b: bytes, start: int, end: int, sketches: set, bounds=None):
    """The last region choice in b[start:end], the one the extrude recorded at `end` reads:
    (sketch id, [edges of each region]), None where there is none, or a string saying why not."""
    last = None
    # (the sketch's own list of its regions reads alike, a u32 from 100000 where the choice has its
    # class and the count; it lies before the class is declared, or is told by that number)
    declared = b.find(b"moContourChooser_c")
    for m in _CHOOSER.finditer(b, max(start, declared - 6), end):
        if b[m.start():m.start() + 2] == b"\xff\xff" or not 0 <= struct.unpack_from("<I", b, m.start())[0] - 100000 < 1000:
            last = m
    if last is None:
        return None
    p, known, out, saved_bounds = last.end(), None, [], []
    for n in range(struct.unpack("<H", last[1])[0]):
        m = _CONTOUR.match(b, p) if n == 0 else _CONTOUR.search(b, p, p + 200)
        got = m and _contour(b, m.end(), sketches, known)
        if not got:
            return f"region {n + 1} of its record does not read"
        edges, known, p = got
        out.append(edges)
        saved_bounds.append(_region_bound(b, p))
    if bounds is not None and all(saved_bounds) and len({x[0] for x in saved_bounds}) == 1:
        bounds.extend(x[1] for x in saved_bounds)
    return known[0], out


def picked_outlines(b: bytes, start: int, end: int) -> list:
    """The outlines picked in b[start:end], in order, each as the segment numbers it is named by; none
    where the list only names the sketch they belong to."""
    # The records can be written in a different order from their list positions.
    by_position: dict = {}
    for m in _OUTLINE_END.finditer(b, start, end):
        position = struct.unpack("<H", m[1])[0]
        # (the count is where a longer or shorter list would have the high half of a number: 0)
        for n in range(1, min(4096, (m.start() - start - 4) // 4 + 1)):
            at = m.start() - 4 * n
            if struct.unpack_from("<H", b, at - 2)[0] == n:
                if position == 0 and _WHOLE_SKETCH.search(b, max(start, at - 50), at - 2):
                    return []
                by_position.setdefault(position, list(struct.unpack_from(f"<{n}I", b, at)))
                break
            if b[at + 2:at + 4] != b"\0\0":
                break
    out = []
    while len(out) in by_position:
        out.append(by_position[len(out)])
    return out


def rings(edges: list):
    """The edges of a region as closed runs, each edge naming the ones before and after it, or
    None where they do not close. An outline and the holes in it can also be written as one run,
    going from each to the next and back (`_linked_runs`)."""
    if any((e[0] is None) != (e[1] is None) for e in edges):
        return _linked_runs(edges)
    return _closed_runs(edges)


def _linked_runs(edges: list):
    """The closed runs of an outline written with the holes in it as one run. The way from one loop
    to another and back is no curve: it is written as an edge that names nothing before it, the
    curve it leaves after it, and the curve it comes to as its own. A curve is in two pieces where
    it leaves, or the loop goes on with its next curve, and neither end there names a neighbour."""
    def way(n):
        (before, after, own), nxt = edges[n][:3], edges[(n + 1) % len(edges)]
        return before is None and after not in (None, own) and edges[n - 1][2] == after and (nxt[0], nxt[2]) != (own, after)
    loops: list = []        # (the curves of each, its edges)
    for n, edge in enumerate(edges):
        if way(n):
            continue
        names, run = {c for c in edge[:3] if c is not None}, [(n, edge)]
        for loop in [x for x in loops if x[0] & names]:
            loops.remove(loop)
            names, run = names | loop[0], run + loop[1]
        loops.append((names, run))
    out = []
    for names, run in sorted(loops, key=lambda x: min(n for n, _edge in x[1])):
        run = [list(edge) for _n, edge in sorted(run, key=lambda x: x[0])]
        if len(names) == 1:     # (a curve that is a whole loop, in pieces where others touch it)
            out.append([tuple(run[0])])
            continue
        run = [e for e in run if e[0] is not None or e[1] is not None]      # (a piece between two ways)
        whole = []
        for n, edge in enumerate(run):
            last = run[n - 1]
            if (last[1] is None) != (edge[0] is None):
                return None
            if edge[0] is None and last[2] != edge[2]:
                last[1], edge[0] = edge[2], last[2]
        for edge in run:
            if edge[0] is None and whole:
                whole[-1][1] = edge[1]
            else:
                whole.append(edge)
        if whole and whole[0][0] is None:       # (the run starts partway along a curve)
            whole[0][0] = whole.pop()[0]
        closed = _closed_runs([tuple(e) for e in whole])
        if closed is None or len(closed) != 1:
            return None
        out += closed
    return out


def _closed_runs(edges: list):
    out, run = [], []
    for n, edge in enumerate(edges):
        if run and (run[-1][2], run[-1][1]) != (edge[0], edge[2]):
            return None
        run.append(edge)
        nxt = edges[n + 1] if n + 1 < len(edges) else (None, None, None)
        if len(run) == 1:       # a circle on its own has itself, or nothing, for neighbours
            closed = edge[0] in (None, edge[2]) and edge[1] in (None, edge[2])
        else:                   # (two curves can meet more than once: go on while the edges do)
            closed = (edge[2], edge[1]) == (run[0][0], run[0][2]) and (nxt[0], nxt[2]) != (edge[2], edge[1])
        if closed and len(run) == 1 and (nxt[0], nxt[2]) == (edge[2], edge[2]):
            closed = False
        if closed:
            out.append(run)
            run = []
    return None if run or not out else out


def with_closing_edge(edges: list) -> list:
    """A long loop can be written without its last piece, which the first edge names before it and the
    last one after it, or nothing: the edges with that piece added. Its side is as the curve's other
    pieces have it, None where it has none. The edges as they are where they close."""
    first, last = edges[0], edges[-1]
    missing = first[0]
    if len(edges) < 2 or missing in (None, first[2], last[2]) or last[1] not in (None, missing) or rings(edges) is not None:
        return edges
    side = next((e[3] for e in edges if e[2] == missing), None)
    out = [*edges[:-1], (last[0], missing, *last[2:]), (last[2], first[2], missing, side)]
    return edges if rings(out) is None else out


def side_classes(b: bytes, contours: list) -> dict:
    """The side ("left" or "right") each class in the regions' edges stands for. A class is a number
    after its declaration, given out in the order the classes are declared in the file."""
    places = {side: b.find(name) for side, name in
              (("right", b"moSegmLeftTrimEdgeIdRep_c"), ("left", b"moSegmRightTrimEdgeIdRep_c"))}
    out = {"moSegmLeftTrimEdgeIdRep_c": "right", "moSegmRightTrimEdgeIdRep_c": "left"}
    declared = [side for side in sorted(places, key=places.get) if places[side] >= 0]
    used = sorted({edge[3] for edges in contours for edge in edges if isinstance(edge[3], int)})
    if len(used) == len(declared):
        out.update(zip(used, declared))
    return out


def _curve(sk, record, points: list, anticlockwise: bool):
    """The one curve of the sketch a curve record is, and whether the record runs along it (for an
    arc or a circle: anticlockwise, as SolidCraft's do). A curve the handles do not give is added:
    the record has all of it, its ends and centre being points of the sketch."""
    _s, _cid, a, c, _flag, tail = record
    at = lambda n: points[n][2:4] if n < len(points) and points[n][4] else None  # noqa: E731
    pa, pc = at(a), at(c)
    if pa is None or pc is None:
        return None
    P = sk.points
    near = lambda pid, q: pid in P and math.dist(P[pid], q) < 1e-7  # noqa: E731
    ends = lambda u, v: near(u, pa) and near(v, pc)  # noqa: E731
    found, centre = [], at(tail[0])
    if tail[1] != 0xFFFE:
        found = [(f"l{n + 1}", ends(u, v)) for n, (u, v) in enumerate(sk.lines) if ends(u, v) or ends(v, u)]
    elif centre is not None:
        if math.dist(pa, pc) < 1e-7:
            found = [(f"c{n + 1}", anticlockwise) for n, (u, r) in enumerate(sk.circles)
                     if near(u, centre) and abs(math.dist(pa, centre) - r) < 1e-7]
        else:
            found = [(f"a{n + 1}", anticlockwise) for n, (u, v, w) in enumerate(sk.arcs)
                     if near(w, centre) and (ends(u, v) or ends(v, u))]
            if len(found) == 2:     # the two parts of one circle: each runs from the end the other ends at
                found = [(_part_of_circle(sk, *(int(cid[1:]) - 1 for cid, _along in found), pa if anticlockwise else pc),
                          anticlockwise)]
    if is_record(tail):
        found = [(f"s{n + 1}", near(fit[0], pa)) for n, fit in enumerate(sk.splines) if ends(fit[0], fit[-1]) or ends(fit[-1], fit[0])]
        return found[0] if len(found) == 1 else None
    if found:
        return found[0] if len(found) == 1 else None
    ids = [points[n][1] if n < len(points) else None for n in (a, c, tail[0])]
    if any(pid not in P or math.dist(P[pid], at(n)) > 1e-7 for pid, n in zip(ids[:2], (a, c))):
        return None
    if tail[1] != 0xFFFE:
        if math.dist(pa, pc) < 1e-7:
            return None
        sk.lines.append((ids[0], ids[1]))
        return f"l{len(sk.lines)}", True
    if centre is None or ids[2] not in P or math.dist(P[ids[2]], centre) > 1e-7 or math.dist(pa, centre) < 1e-7:
        return None
    if math.dist(pa, pc) < 1e-7:
        sk.circles.append((ids[2], math.dist(pa, centre)))
        return f"c{len(sk.circles)}", anticlockwise
    sk.arcs.append((ids[0], ids[1], ids[2]))
    return f"a{len(sk.arcs)}", anticlockwise


def _part_of_circle(sk, m: int, n: int, start) -> str:
    """Which of the arcs m and n, between the same ends round the same centre, is drawn anticlockwise
    from `start`. Where neither is settled yet, m starts at its first end and n at the other."""
    P = sk.points
    first = sk.arc_starts.get(m)
    if first is None:
        other = sk.arc_starts.get(n)
        first = next((p for p in sk.arcs[m][:2] if other is not None and math.dist(P[p], P[other]) > 1e-7), sk.arcs[m][0])
    last = next(p for p in sk.arcs[n][:2] if math.dist(P[p], P[first]) > 1e-7)
    sk.arc_starts.update({m: first, n: last})
    return f"a{(m if math.dist(P[first], start) < 1e-7 else n) + 1}"


def _extent(sk, ring: list) -> tuple:
    from .sketchread import _arc_ends
    xs, ys = [], []
    for cid, _side in (x for x in ring if x[0][0] != "?"):
        n = int(cid[1:]) - 1
        if cid[0] == "c":
            (x, y), r = sk.points[sk.circles[n][0]], sk.circles[n][1]
            xs += [x - r, x + r]
            ys += [y - r, y + r]
        elif cid[0] == "s":
            for x, y in spline_outline(sk, n):
                xs.append(x)
                ys.append(y)
        else:
            for pid in (sk.lines[n] if cid[0] == "l" else sk.arcs[n][:2]):
                xs.append(sk.points[pid][0])
                ys.append(sk.points[pid][1])
            if cid[0] == "a":       # where it goes furthest out between its ends
                a, c = _arc_ends(sk, *sk.arcs[n], n)
                (x, y), (ax, ay), (cx, cy) = (sk.points[pid] for pid in (sk.arcs[n][2], a, c))
                r, first = math.hypot(ax - x, ay - y), math.atan2(ay - y, ax - x)
                sweep = (math.atan2(cy - y, cx - x) - first) % math.tau
                for k, (dx, dy) in enumerate(((1, 0), (0, 1), (-1, 0), (0, -1))):
                    if (k * math.pi / 2 - first) % math.tau < sweep:
                        xs.append(x + r * dx)
                        ys.append(y + r * dy)
    return min(xs), min(ys), max(xs), max(ys)


def _numbered(b: bytes, start: int, end: int) -> tuple:
    """A sketch's point records, and its curve records by segment number, each with whether it runs
    anticlockwise."""
    from .sketchread import _entities
    numbers: list = []
    records = _entities(b, start, end, True, numbers)
    by_number: dict = {}
    for (number, anticlockwise), record in zip(numbers, (x for x in records if x[0] in "SE")):
        by_number.setdefault(number, []).append((record, anticlockwise))
    return [x for x in records if x[0] == "P"], by_number


def _arc_start(sk, n: int, numbered: tuple, points: list) -> int:
    """The end of arc n it is drawn from anticlockwise, as its curve record says."""
    record, anticlockwise = numbered
    first = points[record[2 if anticlockwise else 3]][2:4]
    return min(sk.arcs[n][:2], key=lambda pid: math.dist(sk.points[pid], first))


def chain_curves(b: bytes, sk, start: int) -> list:
    """The sketch's curves its chain record names, in order (`Sketch.chain`), where each runs on from
    the one before; empty where one is not in the sketch, or they do not join. The arcs among them
    then run the way their records say."""
    import copy
    if not sk.chain:
        return []
    points, by_number = _numbered(b, start, sk.end)
    trial, out, before, starts = copy.deepcopy(sk), [], None, {}
    for number in sk.chain:
        got = by_number.get(number, ())
        curve = _curve(trial, got[0][0], points, got[0][1]) if number and len(got) == 1 else None
        if curve is None or curve[0] in out:
            return []
        ends = [points[n][2:4] for n in got[0][0][2:4]]
        if before is not None and not any(math.dist(p, q) < 1e-7 for p in before for q in ends):
            return []
        before = ends
        out.append(curve[0])
        if curve[0][0] == "a":
            n = int(curve[0][1:]) - 1
            starts[n] = _arc_start(trial, n, got[0], points)
    drawn = lambda s: (len(s.lines), len(s.arcs), len(s.circles))  # noqa: E731
    if drawn(trial) != drawn(sk):
        return []
    sk.arc_starts.update(starts)
    return out


def numbered_curves(b: bytes, sk, start: int) -> dict:
    """The sketch's curves by the number their records carry, which is also the number of the side
    face an extrude or a revolve makes from the curve. Only where one record has the number and it
    is one curve as read; a curve drawn twice has two numbers."""
    points, by_number = _numbered(b, start, sk.end)
    drawn = lambda s: (len(s.lines), len(s.arcs), len(s.circles))  # noqa: E731
    out, before = {}, drawn(sk)
    for number, got in by_number.items():
        if not number or len(got) != 1:
            continue
        curve = _curve(sk, got[0][0], points, got[0][1])
        if drawn(sk) != before:     # a curve the handles did not give
            for curves, n in zip((sk.lines, sk.arcs, sk.circles), before):
                del curves[n:]
        elif curve is not None:
            out[number] = curve[0]
    return out


def mark_construction(b: bytes, sk, start: int) -> None:
    """Lines every record of which says construction (its flag is 0) are construction lines."""
    from .sketchread import _entities
    records = _entities(b, start, sk.end)
    points = [x for x in records if x[0] == "P"]
    at = lambda n: points[n][2:4] if n < len(points) and points[n][4] else None  # noqa: E731
    drawn = [(at(a), at(c), flag) for kind, _cid, a, c, flag, tail in (x for x in records if x[0] == "S") if tail[1] != 0xFFFE]
    drawn = [x for x in drawn if x[0] is not None and x[1] is not None]
    for n, (u, v) in enumerate(sk.lines):
        if n in sk.construction or u not in sk.points or v not in sk.points:
            continue
        near = lambda pid, q: math.dist(sk.points[pid], q) < 1e-7  # noqa: E731
        flags = {flag for p, q, flag in drawn if near(u, p) and near(v, q) or near(u, q) and near(v, p)}
        if flags == {0}:
            sk.construction = set(sk.construction) | {n}


def settle_centres(b: bytes, sk, start: int) -> None:
    """Take an arc whose centre can be either of two points (`Sketch.alt_centres`) as its own record
    draws it: the record has its centre, and is taken where that is as far from both ends."""
    if not sk.alt_centres:
        return
    points, by_number = _numbered(b, start, sk.end)
    at = lambda n: points[n][2:4] if n < len(points) and points[n][4] else None  # noqa: E731
    for n in list(sk.alt_centres):
        ends = [sk.points[pid] for pid in sk.arcs[n][:2]]
        said = {}
        for record, _anticlockwise in (x for got in by_number.values() for x in got):
            _s, _cid, a, c, _flag, tail = record
            pa, pc, centre = at(a), at(c), at(tail[0])
            if tail[1] != 0xFFFE or pa is None or pc is None or centre is None:
                continue
            if any(math.dist(p, ends[0]) < 1e-7 and math.dist(q, ends[1]) < 1e-7 for p, q in ((pa, pc), (pc, pa))) \
                    and math.dist(pa, centre) > 1e-7 and abs(math.dist(pa, centre) - math.dist(pc, centre)) < 1e-7:
                said[tail[0]] = centre
        if len(said) != 1:
            continue
        (place, centre), = said.items()
        pid = next((p for p, q in sk.points.items() if math.dist(q, centre) < 1e-7), points[place][1])
        if pid in sk.points and math.dist(sk.points[pid], centre) >= 1e-7:
            continue
        sk.points[pid] = tuple(centre)
        sk.arcs[n] = (*sk.arcs[n][:2], pid)
        del sk.alt_centres[n]


def circles_to_arcs(b: bytes, sk, start: int) -> None:
    """Take a circle for the arc it is: no record draws it, and one arc's record round the same
    centre made a face and is not in the sketch."""
    if not sk.circles:
        return
    points, by_number = _numbered(b, start, sk.end)
    at = lambda n: points[n][2:4] if n < len(points) and points[n][4] else None  # noqa: E731
    same = lambda p, q: math.dist(p, q) < 1e-7  # noqa: E731
    rounds = []
    for number, got in by_number.items():
        for record, anticlockwise in got:
            ends = at(record[2]), at(record[3])
            centre = at(record[5][0]) if record[5][1] == 0xFFFE else None
            if centre is not None and None not in ends:
                rounds.append((number, record, anticlockwise, *ends, centre))
    for n in reversed(range(len(sk.circles))):
        pid, radius = sk.circles[n]
        if n in sk.construction_circles or pid not in sk.points:
            continue
        here = [x for x in rounds if same(x[5], sk.points[pid])]
        if any(same(x[3], x[4]) and abs(math.dist(x[3], x[5]) - radius) < 1e-7 for x in here):
            continue
        left = [x for x in here if x[0] and x[1][4] and not same(x[3], x[4]) and not any(
            u in sk.points and v in sk.points and w in sk.points and same(sk.points[w], x[5])
            and (same(sk.points[u], x[3]) and same(sk.points[v], x[4]) or same(sk.points[u], x[4]) and same(sk.points[v], x[3]))
            for u, v, w in sk.arcs)]
        if len(left) != 1:
            continue
        before = len(sk.arcs)
        if _curve(sk, left[0][1], points, left[0][2]) is None or len(sk.arcs) == before:
            continue
        sk.arc_starts = {**sk.arc_starts, before: _arc_start(sk, before, left[0][1:3], points)}
        del sk.circles[n]
        sk.construction_circles = {i - (i > n) for i in sk.construction_circles}
        for key, cid in list(sk.curve_of.items()):
            if cid == f"c{n + 1}":
                sk.curve_of[key] = f"a{before + 1}"
            elif cid[0] == "c" and int(cid[1:]) > n + 1:
                sk.curve_of[key] = f"c{int(cid[1:]) - 1}"


def twice_circles(b: bytes, sk, start: int) -> set:
    """The circles with two or more whole records, none of which made a face. The profile may be
    meant without them, so the rebuild tries that too."""
    if not sk.circles:
        return set()
    points, by_number = _numbered(b, start, sk.end)
    at = lambda n: points[n][2:4] if n < len(points) and points[n][4] else None  # noqa: E731
    whole = []          # (number, centre, radius)
    for number, got in by_number.items():
        for record, _ in got:
            a, c = at(record[2]), at(record[3])
            centre = at(record[5][0]) if record[5][1] == 0xFFFE else None
            if centre is not None and a is not None and c is not None and math.dist(a, c) < 1e-7:
                whole.append((number, centre, math.dist(a, centre)))
    out = set()
    for n, (pid, radius) in enumerate(sk.circles):
        if n in sk.construction_circles or pid not in sk.points:
            continue
        here = [x[0] for x in whole if math.dist(x[1], sk.points[pid]) < 1e-7 and abs(x[2] - radius) < 1e-7]
        if len(here) > 1 and not any(here):
            out.add(n)
    return out


def read(b: bytes, feats: list) -> None:
    """Give each extrude the regions its record picks (`Feature.regions`), the sketches of each
    sweep the curves of their chain (`Sketch.chain_curves`), and each profile its curves by number
    (`Sketch.numbered`)."""
    for f in feats:
        if f.kind == "sketch" and f.sketch:
            mark_construction(b, f.sketch, f.offset)
            settle_centres(b, f.sketch, f.offset)
            circles_to_arcs(b, f.sketch, f.offset)
            f.sketch.twice_circles = twice_circles(b, f.sketch, f.offset)
    _read_regions(b, feats)
    starts = {f.name: f.offset for f in feats if f.kind == "sketch" and f.sketch}
    sketches = {f.name: f.sketch for f in feats if f.kind == "sketch" and f.sketch}
    for name in {f.profile for f in feats if f.kind in ("boss", "cut", "revolve", "revcut") and f.profile in sketches}:
        sketches[name].numbered = numbered_curves(b, sketches[name], starts[name])


def _read_regions(b: bytes, feats: list) -> None:
    offsets = sorted(f.offset for f in feats)
    sketches = {f.name: f for f in feats if f.kind == "sketch" and f.sketch}
    by_id = {f.fid: f for f in feats if f.kind == "sketch" and f.sketch}
    for f in feats:
        if f.kind in ("sweep", "sweepcut", "loft", "loftcut"):
            for g in (sketches.get(n) for n in (f.profile, f.path, *f.sections)):
                if g is not None:
                    g.sketch.chain_curves = chain_curves(b, g.sketch, g.offset)
            continue
        own = sketches.get(f.profile) if f.kind in ("boss", "cut") else None
        if own is None or f.thin_mm is not None or f.selected_loops is not None:
            continue
        start, end = max((x for x in offsets if x < f.offset), default=0), f.offset
        if own.offset > f.offset:       # a copy of a sketch used before: the choice is in its own record
            start, end = own.offset, min((x for x in offsets if x > own.offset), default=len(b))
            first = sketches.get(own.name.rsplit("<", 1)[0], own)
        else:
            first = own
        bounds = []
        got = picked_contours(b, start, end, set(by_id), bounds)
        outlines = picked_outlines(b, start, end)
        if got is None:
            if not outlines:
                continue
            got = first.fid, []
        if not isinstance(got, str):
            source = by_id[got[0]]
            alone = sum(g.profile == f.profile for g in feats) == 1
            mine = own.sketch if source is own else _with_construction_of(own.sketch, source.sketch)
            got = "its regions are of another sketch" if mine is None \
                else picked_regions(b, source.sketch, source.offset, got[1], mine, outlines)
            if not isinstance(got, str) and bounds:
                sk, selected = got
                if any(cid.startswith("?") for r in selected for cid, _side in r):
                    resolved = _round_corner_regions(sk, selected, bounds)
                    if resolved is not None:
                        got = sk, resolved
            if not isinstance(got, str) and not alone and not _same_curves(mine, got[0]):
                got = _NO_CURVE    # (another feature uses the sketch as it is)
        if got == "":
            continue
        if isinstance(got, str):
            f.regions_unread = got
        elif any(cid[0] == "?" for r in got[1] for cid, _side in r):
            f.regions_unread, f.edge_regions = _NO_CURVE, got
        else:
            own.sketch, f.regions = got


def _with_construction_of(sk, source):
    """The sketch `sk`, a second reading of `source`, with what either has as construction: a sketch
    used again has few of its curve records the second time. None where their curves differ."""
    import copy
    a, b = copy.copy(sk), copy.copy(source)
    lines, circles = set(sk.construction) | set(source.construction), set(sk.construction_circles) | set(source.construction_circles)
    splines = set(sk.construction_splines) | set(source.construction_splines)
    arcs = set().union(sk.construction_arcs, sk.arc_construction, source.construction_arcs, source.arc_construction)
    for s in (a, b):
        s.construction, s.construction_arcs, s.construction_circles = set(lines), set(arcs), set(circles)
        s.construction_splines = set(splines)
    return a if _same_curves(a, b) else None


def _same_curves(a, b) -> bool:
    """Whether two readings of a sketch hold the same curves in the same places."""
    def shape(sk):
        P = sk.points
        at = lambda pid: tuple(round(v, 8) + 0.0 for v in P[pid])  # noqa: E731
        try:
            return ([(at(u), at(v)) for u, v in sk.lines], [tuple(map(at, x)) for x in sk.arcs],
                    [(at(u), round(r, 8)) for u, r in sk.circles], set(sk.construction),
                    set(sk.construction_arcs) | set(sk.arc_construction), set(sk.construction_circles),
                    [tuple(map(at, x)) for x in sk.splines], set(sk.construction_splines))
        except KeyError:
            return None
    return shape(a) is not None and shape(a) == shape(b)


def area(sk, regions: list) -> float:
    """An area in square metres that the regions' own can't be larger than."""
    boxes = [_extent(sk, r) for r in regions]
    return sum((x[2] - x[0]) * (x[3] - x[1]) for x in boxes)


def profiles(sk, regions: list, by_curves: bool = False) -> dict:
    """The regions as a SolidCraft profile: by their curves where each is a whole closed loop of
    the sketch, else with the side of each curve too, which tells apart the regions the same
    curves bound. `by_curves` leaves the sides out: a region where one curve ends partway along
    another can be one SolidCraft knows by its curves only."""
    from .sketchread import _loops
    loops = [list(dict.fromkeys(c for c, _side in r)) for r in regions]
    whole = {frozenset(ids) for ids, _poly in _loops(sk)}
    # (but two regions of the same curves are told apart by their sides)
    alike = len({frozenset(loop) for loop in loops}) < len(loops)
    if by_curves and not alike or all(frozenset(loop) in whole for loop in loops) or any(side is None for r in regions for _c, side in r):
        return {"type": "curves", "loops": loops}
    return {"type": "sided_curves", "loops": [
        [{"curve": c, "side": sides[0] if len(sides) == 1 else "both"} for c, sides in _sides(r).items()] for r in regions]}


def _sides(region: list) -> dict:
    out: dict = {}
    for cid, side in region:
        if side not in out.setdefault(cid, []):
            out[cid].append(side)
    return out


def picked_regions(b: bytes, source, start: int, contours: list, sk=None, outlines=()):
    """(The sketch, the outline of each region as [(curve, side or None)]), or a string saying why
    not. `source` is the sketch the record names and `sk` the one the extrude has, where a sketch
    used twice was read as two. The sketch comes back as a copy where the regions need a curve the
    handles did not give, or one read as construction: a region of the record is bounded by it.
    A region's inner outlines are left out: SolidCraft takes what lies inside a region as its holes.
    `outlines` are the outlines picked whole besides, by their curves. "" where they are all the
    sketch has."""
    import copy
    from .design import _construction_arc
    from .sketchread import _loops
    picked = outlines
    sk = copy.deepcopy(source if sk is None else sk)
    points, by_number = _numbered(b, start, source.end)
    sides = side_classes(b, contours)
    contours = [with_closing_edge(edges) for edges in contours]
    curves: dict = {}
    for edges in contours:
        for _before, _after, number, _cls in edges:
            if number in curves:
                continue
            got = by_number.get(number, ())
            curve = _curve(sk, got[0][0], points, got[0][1]) if len(got) == 1 else None
            if curve is None:       # an edge of the body the sketch lies on, or a curve drawn again since
                curves[number] = f"?{number}", True
                continue
            curves[number] = curve
            cid = curve[0]
            n = int(cid[1:]) - 1
            if cid[0] == "l":
                sk.construction = set(sk.construction) - {n}
            elif cid[0] == "c":
                sk.construction_circles = set(sk.construction_circles) - {n}
            elif cid[0] == "s":
                sk.construction_splines = set(sk.construction_splines) - {n}
            elif cid[0] == "a" and _construction_arc(sk, n):
                sk.construction_arcs = set(sk.construction_arcs) - {n}
                sk.arc_construction = set(sk.arc_construction) - {n}
            if cid[0] == "a":       # the way round it is drawn
                sk.arc_starts[n] = _arc_start(sk, n, got[0], points)
    out = []
    for edges in contours:
        runs = rings(edges)
        if runs is None:
            return "a region's edges do not close"
        outlines = []
        for run in runs:
            outline = []
            for _before, _after, number, cls in run:
                cid, along = curves[number]
                side = sides.get(cls) if cid[0] != "s" else None
                # (of a curve the sketch does not have, the side of its record, whichever way that runs)
                if side and cid[0] == "l" and not along:
                    side = "left" if side == "right" else "right"
                elif side and cid[0] not in "l?":
                    side = "inside" if (side == "left") == along else "outside"
                if not outline or outline[-1] != (cid, side) and not (cid[0] == "?" and outline[-1][0] == cid):
                    outline.append((cid, side))
            if len(outline) > 1 and (outline[0] == outline[-1] or outline[0][0][0] == "?" and outline[0][0] == outline[-1][0]):
                outline.pop()
            outlines.append(outline)
        around = next((r for r in outlines if all(cid[0] == "?" for cid, _side in r)), None)
        if around is not None:      # (all round it: an edge of the body)
            outlines = [around]
        elif len(outlines) > 1:
            boxes = [_extent(sk, r) for r in outlines]
            outer = [n for n, x in enumerate(boxes) if all(
                m == n or (x[0] < y[0] and x[1] < y[1] and x[2] > y[2] and x[3] > y[3]) for m, y in enumerate(boxes))]
            if len(outer) != 1:
                return "a region's outer outline is not clear"
            outlines = [outlines[outer[0]]]
        out.append(outlines[0])
    whole = []
    for named in picked:
        if not any(number in by_number for number in named):
            continue
        ids = set()
        for number in named:
            got = by_number.get(number, ())
            curve = _curve(sk, got[0][0], points, got[0][1]) if len(got) == 1 else None
            if curve is None:
                return "a picked outline is not clear"
            ids.add(curve[0])
        loops = [loop for loop, _poly in _loops(sk) if ids <= set(loop) and (len(named) == 1 or ids == set(loop))]
        if len(loops) != 1:
            return "a picked outline is not clear"
        whole.append([(c, "inside" if c[0] == "c" else None) for c in loops[0]])
    if whole and not contours and {frozenset(c for c, _side in r) for r in whole} == {frozenset(loop) for loop, _poly in _loops(sk)}:
        return ""
    boxes = [_extent(sk, r) for r in whole]
    if any(x[0] < y[0] and x[1] < y[1] and x[2] > y[2] and x[3] > y[3] for x in boxes for y in boxes):
        return "a picked outline may be a hole in another"
    for region in whole:
        if all({c for c, _side in r} != {c for c, _side in region} for r in out):
            out.append(region)
    return (sk, out) if out else "its picked outlines are gone"
