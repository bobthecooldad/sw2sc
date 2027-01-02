"""Reading a sketch's entities from a SolidWorks part's object stream: its points, lines, arcs
and circles, the dimensions and relations that drive them, and the curve, segment and parameter
records behind them. Split out of features.py."""
from __future__ import annotations

import bisect
import copy
import html
import math
import re
import struct
from collections import Counter

from . import archive, splines
from .features import BOSS, CUT, FILLET, HOLE, SKETCH, Sketch, TOL, _data_start, is_feature_class


# --- sketch entities --------------------------------------------------------------------------
def _class_tags(recs: list) -> dict:
    return {0x8000 | (r.number - 1): r.cls for r in recs if r.new_class}


def _region_curves(b: bytes, s: int, e: int, tags: dict) -> list:
    """The curves the sketch's region records name, as (kind, curve id): the region is the closed
    shape SolidWorks made, so it says which curves bound it and, for each, whether it is a line
    or an arc — the one place a curve read from a single point can be told from a circle. Each
    curve is written `<tag> <id> FF FF FF FF 00 00`, the tag being the file's own number for
    `sgLineHandle` / `sgArcHandle`."""
    out = []
    i = b.find(b"moSketchRegion_c", s, e)
    while i >= 0:
        j = i + len(b"moSketchRegion_c")
        stop = b.find(b"moSketchChain_c", j, e)
        stop = stop if stop > 0 else min(e, j + 8192)
        words = [struct.unpack_from("<H", b, k)[0] for k in range(j, max(j, stop - 1), 2)]
        for k in range(len(words) - 3):
            cls = tags.get(words[k])
            if cls in ("sgArcHandle", "sgLineHandle") and words[k + 1] < 4000 \
                    and words[k + 2] == 0xFFFF and words[k + 3] == 0xFFFF:
                kind = "arc" if cls == "sgArcHandle" else "line"
                if (kind, words[k + 1]) not in out:
                    out.append((kind, words[k + 1]))
        i = b.find(b"moSketchRegion_c", stop, e)
    return out


def _chain_points(b: bytes, s: int, e: int) -> list:
    """The curves a sketch's `moSketchChain_c` record names, in order: a `u16` count, then that
    many `u32` segment numbers, the number before a curve record's id (`_entities`)."""
    out: list = []
    i = b.find(b"moSketchChain_c", s, e)
    if i < 0:
        return out
    j = i + len(b"moSketchChain_c")
    n = struct.unpack_from("<H", b, j)[0]
    if not 0 < n < 4096 or j + 2 + 4 * n > len(b):
        return out
    for k in range(n):
        pid = struct.unpack_from("<I", b, j + 2 + 4 * k)[0]
        if pid == 0xFFFFFFFF:
            return out   # a count that ran past the record: nothing to trust
        out.append(pid)
    return out


def _half_axes(points: dict):
    """A function giving a centre's possible half-axes, (end, length, direction): the points that
    have another opposite them. Each centre is worked out once.

    Every pair of a centre and a point is looked at, so a sketch of thousands of points (an
    outline drawn as short lines) needs the look to be cheap: places are whole numbers of TOL,
    and the place opposite a point is looked up among those at or next to a point. Only points
    that pass are measured."""
    near = lambda a, b: math.dist(a, b) < TOL
    row = 1 << 64
    place = lambda p: round(p[0] / TOL) * row + round(p[1] / TOL)
    order, at, cells = {}, {}, {}
    for n, (q, p) in enumerate(points.items()):
        if math.isfinite(p[0]) and math.isfinite(p[1]):
            order[q] = n
            at.setdefault(place(p), []).append(q)
    # the rounding of a centre (twice), a point and its opposite add up to 2, the tolerance to 3
    for k, qs in at.items():
        for i in range(-3, 4):
            for j in range(-3, 4):
                cells.setdefault(k + i * row + j, []).extend(qs)
    places, known = list(at), {}

    def of(centre):
        if centre in known:
            return known[centre]
        cp, halves = points[centre], []
        twice = 2 * place(cp) if centre in order else None
        found = [] if twice is None else [k for k in places if twice - k in cells]
        for a in sorted((a for k in found for a in at[k]), key=order.get):
            ap = points[a]
            opposite = (2 * cp[0] - ap[0], 2 * cp[1] - ap[1])
            if not any(o != a and near(points[o], opposite) for o in cells[twice - place(ap)]):
                continue
            radius = math.dist(ap, cp)
            if a == centre or radius < 1000 * TOL:
                continue
            if any(abs(r - radius) < TOL and near((cp[0] + u[0] * radius, cp[1] + u[1] * radius), ap)
                   for _id, r, u in halves):
                continue
            halves.append((a, radius, ((ap[0] - cp[0]) / radius, (ap[1] - cp[1]) / radius)))
        known[centre] = halves
        return halves
    return of


def _fit_ellipse(points: dict, on: list, half_axes=None):
    """Fit an ellipse using recorded opposite axis endpoints and points naming its handle."""
    if not 1 <= len(on) <= 2 or any(q not in points for q in on):
        return None
    half_axes = half_axes or _half_axes(points)
    for centre, cp in points.items():
        halves = half_axes(centre)
        for i, h1 in enumerate(halves):
            for h2 in halves[i + 1:]:
                dot = sum(a * b for a, b in zip(h1[2], h2[2]))
                if abs(dot) > 1e-6 or abs(h1[1] - h2[1]) < 1000 * TOL:
                    continue
                major, minor = (h1, h2) if h1[1] > h2[1] else (h2, h1)
                def fits(q):
                    dx, dy = points[q][0] - cp[0], points[q][1] - cp[1]
                    u = dx * major[2][0] + dy * major[2][1]
                    v = dx * minor[2][0] + dy * minor[2][1]
                    return abs((u / major[1]) ** 2 + (v / minor[1]) ** 2 - 1) < 1e-6
                if all(fits(q) for q in on):
                    return centre, major[0], minor[1], major[2]
    return None


def _read_ellipses(sk: Sketch, on: dict) -> None:
    """Read whole ellipses or split trimmed ellipses into rational conic pieces."""
    points = dict(sk.points)
    half_axes = _half_axes(points) if on else None
    for cid, ids in on.items():
        ids = list(dict.fromkeys(ids))
        fitted = _fit_ellipse(points, ids, half_axes)
        if fitted is None:
            sk.problems.append(f"ellipse {cid}: not read ({len(ids)} points on it; its centre and axes not found)")
            continue
        centre, major, radius, direction = fitted
        cp = points[centre]
        a = math.dist(points[major], cp)
        ex, ey = direction

        def at(t):
            return (cp[0] + a * math.cos(t) * ex - radius * math.sin(t) * ey,
                    cp[1] + a * math.cos(t) * ey + radius * math.sin(t) * ex)

        def param(q):
            dx, dy = q[0] - cp[0], q[1] - cp[1]
            return math.atan2((-dx * ey + dy * ex) / radius, (dx * ex + dy * ey) / a)

        def add_point(xy):
            pid = 20_000_000 + len(sk.points)
            sk.points[pid] = xy
            return pid

        if len(ids) == 1:
            sk.ellipses.append((centre, major, radius))
        else:
            t0, t1 = (param(points[q]) for q in ids)
            sweep = (t1 - t0) % (2 * math.pi)
            start, end, ts = ids[0], ids[1], t0
            if sweep > math.pi:
                start, end, ts = ids[1], ids[0], t1
                sweep = 2 * math.pi - sweep
            count = max(1, math.ceil(sweep / (math.pi / 2) - 1e-9))
            step, start_id = sweep / count, start
            for k in range(count):
                tb = ts + step * (k + 1)
                end_id = end if k + 1 == count else add_point(at(tb))
                weight = math.cos(step / 2)
                mp = at(tb - step / 2)
                apex = add_point((cp[0] + (mp[0] - cp[0]) / weight, cp[1] + (mp[1] - cp[1]) / weight))
                sk.conics.append((start_id, end_id, apex, weight / (1 + weight)))
                start_id = end_id
        for n, (la, lb) in enumerate(sk.lines):
            pa, pb = points[la], points[lb]
            mid = ((pa[0] + pb[0]) / 2, (pa[1] + pb[1]) / 2)
            dx, dy = pb[0] - pa[0], pb[1] - pa[1]
            length = math.hypot(dx, dy)
            cosine = abs(dx * ex + dy * ey) / length if length > TOL else 0.5
            if math.dist(mid, cp) < TOL and (cosine > 1 - 1e-9 or cosine < 1e-9):
                sk.construction.add(n)


def _handle_shift(sk: Sketch, raw: set) -> int:
    """Choose the point-handle offset only when the stored dimensions support it."""
    def fits(shift):
        count = 0
        for _name, cls, value, handles in sk.dims:
            if cls not in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"):
                continue
            ids = [hid + 1 + shift for kind, hid in handles if kind == "sgPointHandle"]
            ps = [sk.points[pid] for pid in ids if pid not in raw and pid in sk.points]
            if len(ps) != 2:
                continue
            dx, dy = abs(ps[1][0] - ps[0][0]), abs(ps[1][1] - ps[0][1])
            want = dx if cls == "sgPntPntHorDist" else dy if cls == "sgPntPntVertDist" else math.hypot(dx, dy)
            if abs(want - value) < 1e-9 or (cls == "sgPntPntDist" and
                                           (abs(dx - value) < 1e-9 or abs(dy - value) < 1e-9)):
                count += 1
        return count
    origin = sk.points.get(1)
    return int(fits(1) > fits(0) and not (origin and abs(origin[0]) < 1e-12 and abs(origin[1]) < 1e-12))


def _counted_centres(sk: Sketch, curves: dict) -> None:
    """Resolve arc and circle centres using the counts after each point's handles.

    The count names how many curves use a point as their centre. A centre already
    assigned by the geometric reader is a candidate for correction only when its
    recorded count is zero and no counted point occupies the same position.
    """
    points = dict(sk.points)
    free = {q: n for q, n in sk.centre_of.items() if 0 < n < 1000 and q in points}
    for centre in [c for c, _r in sk.circles] + [c for _a, _b, c in sk.arcs]:
        if centre in free:
            free[centre] -= 1
    for (kind, cid), ids in curves.items():
        if kind != "sgArcHandle":
            continue
        curve = sk.curve_of.get(("arc", cid), "")
        if not curve.startswith(("a", "c")):
            continue
        index = int(curve[1:]) - 1
        is_circle = curve.startswith("c")
        if is_circle:
            if not 0 <= index < len(sk.circles):
                continue
            centre = sk.circles[index][0]
        else:
            if not 0 <= index < len(sk.arcs):
                continue
            centre = sk.arcs[index][2]
        if centre not in points or sk.centre_of.get(centre) != 0 or any(
                count > 0 and q in points and math.dist(points[q], points[centre]) < TOL
                for q, count in sk.centre_of.items()):
            continue
        ends = list(dict.fromkeys(ids))
        if not ends or any(q not in points for q in ends):
            continue
        def distance(q):
            return math.dist(points[q], points[ends[0]])
        candidates = [q for q, n in free.items() if n > 0 and distance(q) > TOL
                      and all(abs(math.dist(points[q], points[e]) - distance(q)) < TOL for e in ends)]
        if not candidates:
            continue
        replacement = min(candidates, key=lambda q: (distance(q), q))
        free[replacement] -= 1
        if is_circle:
            sk.circles[index] = (replacement, distance(replacement))
        else:
            a, b, _centre = sk.arcs[index]
            sk.arcs[index] = (a, b, replacement)


def _recover_ellipse_tags(points: dict, by_tag: dict, tags: dict) -> None:
    """Identify a handle from fitted ellipses, excluding their recorded axes."""
    if not by_tag:
        return
    half_axes = _half_axes(points)
    for tag, items in list(by_tag.items()):
        fits = []
        for _cid, ps in items:
            ends = list(dict.fromkeys(ps))
            fit = _fit_ellipse(points, ends, half_axes)
            if fit is None:
                break
            centre = points[fit[0]]
            axis = (len(ends) == 2 and
                    math.dist(tuple((x + y) / 2 for x, y in zip(points[ends[0]], points[ends[1]])), centre) < TOL)
            fits.append(axis)
        if len(fits) == len(items) and not any(fits):
            del by_tag[tag]
            tags[tag] = "sgEllipseHandle"


def _recover_unknown_curves(points: dict, by_tag: dict, tags: dict, curves: dict, plain: list) -> None:
    """Classify remaining handle tags from endpoint and centre evidence."""
    line, arc = "sgLineHandle", "sgArcHandle"
    line_ends = [list(dict.fromkeys(ps)) for (kind, _cid), ps in curves.items() if kind == line
                 and len(set(ps)) == 2]
    def distance(a, b):
        return math.dist(points[a], points[b])
    def has_centre(a, b):
        return any(q != a and q != b and abs(distance(q, a) - distance(q, b)) < TOL
                   and distance(q, a) > TOL for q in points)
    for tag, items in by_tag.items():
        if tags.get(tag) == arc:
            continue
        ends = [p for pair in line_ends for p in pair]
        all_ends = [p for _cid, ps in items for p in dict.fromkeys(ps)]
        if (all(len(set(ps)) == 2 and has_centre(*list(dict.fromkeys(ps))) for _cid, ps in items)
                and 2 * sum((ends + all_ends).count(p) >= 2 for p in all_ends) >= len(all_ends)):
            for cid, ps in items:
                key = (arc, cid)
                if key not in curves:
                    curves[key] = list(ps)
                    plain[:] = [p for p in plain if p not in ps]
            tags[tag] = arc
    left = [tag for tag in by_tag if tags.get(tag) != arc]
    if len(left) != 1 or any(kind == line for kind, _cid in curves):
        return
    items = by_tag[left[0]]
    all_ends = [p for _cid, ps in items for p in dict.fromkeys(ps)]
    read_ends = {p for ps in curves.values() for p in ps}
    if (all(1 <= len(set(ps)) <= 2 for _cid, ps in items)
            and 2 * sum(len(set(ps)) == 2 for _cid, ps in items) > len(items)
            and 2 * sum(all_ends.count(p) >= 2 or p in read_ends for p in all_ends) >= len(all_ends)):
        for cid, ps in items:
            curves.setdefault((line, cid), list(ps))
            plain[:] = [p for p in plain if p not in ps]
        tags[left[0]] = line


def _read_sketch(b: bytes, tags: dict, sk: Sketch, s: int, e: int, learned: dict | None = None,
                 old: bool = False) -> None:
    """Points (u32 id, `FF FF 1F 00`, …, `1E 00`, x, y) and the curves each lies on (handles:
    class tag or new-class header, u16 curve id, FF FF FF FF, 4 zero bytes).

    Where the stream's numbering has drifted, a handle class brought in inline (new-class
    header) is then used by a tag the numbering doesn't give that class: such a tag is taken as
    the handle class brought in most recently that no tag has yet (learned per sketch, and
    used for the sketch's dimensions and relations too). `learned`: such tags from the sketches
    before (a class is brought in once, in the first sketch using it); it gets this one's."""
    trial = dict(learned or {})
    tags2, listed = _read_sketch_once(b, tags, sk, s, e, trial, old=old)
    # A tag the numbering gives the arc class whose curves all have two points, none of which
    # finds a centre, may be the line class when the numbering drifted. Read again and
    # keep the reading with fewer unread curves.
    fails = {int(m.group(1)) for pr in sk.problems
             for m in [re.fullmatch(r"arc (\d+): no centre found \(ends \[\d+, \d+\]\)", pr)] if m}
    if len(fails) >= 2:
        for t, cids in listed.items():
            if tags2.get(t) != "sgArcHandle" or not fails & set(cids) or                     any(len(set(ps)) != 2 for ps in cids.values()):
                continue
            sk2 = Sketch(sk.name, sk.offset, sk.end)
            sk2.diameter_names, sk2.shown, sk2.shown_unit = sk.diameter_names, sk.shown, sk.shown_unit
            trial2 = dict(learned or {})
            _read_sketch_once(b, tags, sk2, s, e, trial2, {t: "sgLineHandle"}, old=old)
            n2 = sum("no centre found" in pr for pr in sk2.problems)
            n1 = sum("no centre found" in pr for pr in sk.problems)
            if n2 < n1 and len(sk2.problems) < len(sk.problems):
                sk.__dict__.update(sk2.__dict__)
                trial = trial2
            break
    splines.read(b, tags, sk, s, e)
    if learned is not None:
        learned.update(trial)


def _curve_starts_at_30(b: bytes, k: int) -> bool:
    """Whether the `1E 00` at `k` is a curve record's first end, the 31st point of the sketch's
    list, and not the mark a point's coordinates follow. A curve record goes on with its last end
    (u16), its flag (u16, 0 construction or 1), two zero bytes and its direction as a double, 1 or
    -1. In a point record those bytes are the end of x and the start of y."""
    return (k + 16 <= len(b) and b[k + 4:k + 8] in (bytes(4), b"\x01\0\0\0")
            and struct.unpack_from("<d", b, k + 8)[0] in (1.0, -1.0))


def _read_sketch_once(b: bytes, tags: dict, sk: Sketch, s: int, e: int, learned: dict | None = None,
                      force: dict | None = None, old: bool = False):
    """One reading of a sketch (see `_read_sketch`); `force` gives tags a class whatever the
    numbering says. Returns the tags used and each tag's curves (tag -> curve id -> points)."""
    base = tags
    sk.short_handles = _short_handles(b, s, e)
    tags = dict(tags)
    tags.update(learned or {})   # (learned where the numbering gave a tag the wrong class too)
    tags.update(force or {})
    inline: list[str] = []   # handle classes brought in inline here, no tag known for them yet
    unknown: dict = {}       # (tag, curve id) -> points, for handle tags of no known class
    known_tag = {v: t for t, v in tags.items() if v.endswith("Handle")}
    curves: dict[tuple[str, int], list[int]] = {}
    plain: list[int] = []   # points on no curve (arc centres among them), in record order
    entries: list = []      # every handle in a point's list: (tag or None, class brought in, curve id, point)
    pts_order: list[int] = []
    # (files before about 2010 write `07` where later ones write `1F`)
    for m in re.finditer(rb"\xff\xff[\x07\x1f]\x00", b[s:e]):
        i = s + m.start()
        j = b.find(b"\x1e\x00", i + 30, i + 80)
        # the point's x, y follow `F0 3F 1E 00`; newer files put 8 zero bytes before the `1E 00`
        if j < 0 or j + 22 > len(b) or not (b[j - 2:j] == b"\xf0\x3f" or b[j - 10:j] == b"\xf0\x3f" + bytes(8)):
            continue
        if _curve_starts_at_30(b, j):
            continue  # (its number can be a point's too: it is no second record of that point)
        pid = struct.unpack_from("<I", b, i - 4)[0]
        if pid == 0xFFFFFFFF:
            continue  # positions of dimension text, not points
        x, y = struct.unpack_from("<dd", b, j + 2)
        if not (abs(x) < 100 and abs(y) < 100):
            continue
        sk.points[pid] = (x, y)
        if i + 18 <= len(b):
            sk.point_flags[pid] = b[i + 17]     # 0 a point SolidWorks made, 1 / 2 one the user placed (so far)
        # a point the user placed: kind 1 after its coordinates and state 4 in its header (curve
        # ends have kind 0; no hole was found at a free point only of another kind or state)
        if b[j + 18:j + 20] == b"\x01\x00" and b[i + 37] == 4 and pid not in sk.placed_points:
            sk.placed_points.append(pid)
        k = j + 18 + 4
        n_on = 0
        pts_order.append(pid)
        for _ in range(16):
            if b[k:k + 2] == b"\xff\xff":
                ln = struct.unpack_from("<H", b, k + 4)[0]
                cname = b[k + 6:k + 6 + ln].decode("latin1")
                tag = None          # (a class brought in here: no tag)
                if cname.endswith("Handle") and cname not in inline:
                    inline.append(cname)
                k += 6 + ln
            else:
                tag = struct.unpack_from("<H", b, k)[0]
                if not tag & 0x8000 or tag == 0xFFFF:
                    break
                cname = tags.get(tag, "")
                k += 2
            cid = struct.unpack_from("<H", b, k)[0]
            if b[k + 2:k + 6] != b"\xff\xff\xff\xff":
                break
            entries.append((tag, cname if tag is None else None, cid, pid))
            if cname in ("sgLineHandle", "sgArcHandle"):
                curves.setdefault((cname, cid), []).append(pid)
                n_on += 1
            elif tag is not None and cname not in ("sgLineHandle", "sgArcHandle"):
                unknown.setdefault((tag, cid), []).append(pid)   # a handle whose class isn't known
            k += 6 if sk.short_handles else 10
        # A point's handle list ends with FE FF FF FF; the preceding u16 is
        # the count of arcs and circles that name the point as their centre.
        marker = next((m for m in range(k + 2, k + 8) if b[m:m + 4] == b"\xfe\xff\xff\xff"), None)
        if marker is not None:
            sk.centre_of[pid] = struct.unpack_from("<H", b, marker - 2)[0]
        if not n_on:
            plain.append(pid)
    # Handle tags of no known class (the numbering drifted, or gave a point's handle list a
    # point class: a point lies on curves, never on a point). A class's tag is the object count
    # when it was brought in, so classes brought in inline here take the unknown tags in order:
    # the earliest class the smallest tag. Checked: a line has two ends.
    by_tag: dict = {}
    for (t, cid), ps in unknown.items():
        by_tag.setdefault(t, []).append((cid, ps))
    # A handle whose points fit ellipses, but do not describe their axes, can
    # identify an ellipse class introduced in an earlier sketch.
    _recover_ellipse_tags(sk.points, by_tag, tags)
    order = [c for c in inline if c in ("sgLineHandle", "sgArcHandle")]
    # The same, where the numbering is off by a class or so: it can give a tag the class of a
    # neighbour, a curve class among them. A tag it gives a class this sketch brings in is no
    # more certain than one it doesn't know, so those take the classes in order too.
    curve_cls = ("sgLineHandle", "sgArcHandle")
    listed: dict = {}
    for t, _c, cid, pid in entries:
        if t is not None:
            listed.setdefault(t, {}).setdefault(cid, []).append(pid)
    cand = sorted(t for t in listed if t not in (learned or {}) and
                  not (tags.get(t) in curve_cls and tags.get(t) not in order) and
                  tags.get(t) != "sgEllipseHandle")
    if order and len(cand) == len(order) and any(tags.get(t) in curve_cls for t in cand) and \
            not any(c == "sgLineHandle" and any(len(set(ps)) > 2 for ps in listed[t].values())
                    for t, c in zip(cand, order)):
        give = dict(zip(cand, order))
        curves = {}
        for t, c, cid, pid in entries:
            nm = c if t is None else give.get(t, tags.get(t, ""))
            if nm in curve_cls:
                curves.setdefault((nm, cid), []).append(pid)
        tags.update(give)
        on = {pid for ps in curves.values() for pid in ps}
        plain[:] = [x for x in pts_order if x not in on]
        by_tag = {}
    utags = sorted(by_tag)
    if order and len(utags) == len(order):
        for t, cname in zip(utags, order):
            if cname == "sgLineHandle" and any(len(set(ps)) > 2 for _c, ps in by_tag[t]):
                break
        else:
            for t, cname in zip(utags, order):
                for cid, ps in by_tag[t]:
                    curves.setdefault((cname, cid), []).extend(ps)
                tags[t] = cname
            on = {pid for items in by_tag.values() for _c, ps in items for pid in ps}
            plain[:] = [x for x in plain if x not in on]
            by_tag = {}
    # an unknown handle tag every curve of which has one point only is a circle's (a line or an
    # arc has two ends); its points are on a curve after all
    for t, items in by_tag.items():
        if all(len(set(ps)) == 1 for _c, ps in items):
            for cid, ps in items:
                key = ("sgArcHandle", cid)
                if key not in curves:
                    curves[key] = list(ps)
                    if ps[0] in plain:
                        plain.remove(ps[0])
                    tags[t] = "sgArcHandle"
    _recover_unknown_curves(sk.points, by_tag, tags, curves, plain)
    if learned is not None:
        learned.update({t: v for t, v in tags.items() if base.get(t) != v and v.endswith("Handle")})
    P = sk.points
    d = lambda a, c: math.hypot(P[a][0] - P[c][0], P[a][1] - P[c][1])
    sk.region = _region_curves(b, s, e, tags)   # what the file's own region is made of
    sk.chain = _chain_points(b, s, e)           # the curves its chain runs along, in order
    # An arc's centre: SolidWorks numbers an arc's points as it makes them (start, end, centre),
    # so the centre is the first point on no curve numbered after the arc's own points, among
    # those at the same distance from both ends. A full circle has one point, then its centre.
    used: set[int] = set()
    partial: dict[int, list[int]] = {}   # lines read with one end only
    line_ends = [tuple(dict.fromkeys(ps)) for (cn, _c), ps in curves.items() if cn == "sgLineHandle" and len(set(ps)) == 2]

    # a circle's point and its centre are numbered one after the other: where the next number is
    # a point on no arc (a line may start at the centre), it is that circle's, and no other's
    one_end = {ps[0] for (cn, _c), ps in curves.items() if cn == "sgArcHandle" and len(set(ps)) == 1}
    on_arc = {p for (cn, _c), ps in curves.items() if cn == "sgArcHandle" for p in ps}
    reserved = {q + 1 for q in one_end if q + 1 in P and q + 1 not in on_arc and d(q, q + 1) > TOL}

    def centre_for(ends: list[int]) -> int | None:
        top = max(ends)
        if len(ends) == 1 and top + 1 in reserved:
            return top + 1
        if len(ends) == 1 and top + 1 in one_end:
            # its next number is another circle's point (circles drawn one after another, their
            # centres on points already there): the nearest point not a circle's or an arc's
            near = sorted((c for c in P if c not in on_arc and c not in reserved and d(c, top) > TOL),
                          key=lambda c: d(c, top))
            if near:
                return near[0]
        if len(ends) == 1:  # a circle: its centre is the next point on no curve
            cands = sorted(c for c in plain if c > top and c not in used and c not in reserved and d(c, ends[0]) > TOL)
            if not cands:   # concentric circles (a ring) share their centre
                cands = sorted(c for c in plain if c > top and d(c, ends[0]) > TOL)
            if not cands:
                # none after it (a circle drawn on a point already there, e.g. a rectangle's
                # corner): the nearest point on no curve
                near = sorted((c for c in plain if c not in used and d(c, ends[0]) > TOL), key=lambda c: d(c, ends[0])) or \
                    sorted((c for c in plain if d(c, ends[0]) > TOL), key=lambda c: d(c, ends[0]))   # a ring's shared centre
                return near[0] if near else None
            return cands[0]
        return _arc_centre(ends, P, plain, used, line_ends, curves)


    for (cname, cid), ps in sorted(curves.items(), key=lambda kv: max(kv[1])):
        ps = list(dict.fromkeys(ps))
        if cname == "sgLineHandle":
            if len(ps) == 2:
                sk.lines.append((ps[0], ps[1]))
                sk.curve_of[("line", cid)] = f"l{len(sk.lines)}"
            else:
                sk.problems.append(f"line {cid} has {len(ps)} end points")
                partial[cid] = ps
        elif len(ps) in (1, 2):
            c = centre_for(ps)
            if c is None:
                sk.problems.append(f"arc {cid}: no centre found (ends {ps})")
                continue
            used.add(c)
            if len(ps) == 2:
                sk.arcs.append((ps[0], ps[1], c))
                sk.curve_of[("arc", cid)] = f"a{len(sk.arcs)}"
            else:
                sk.circle_markers.add(ps[0])
                sk.circles.append((c, d(c, ps[0])))
                sk.curve_of[("arc", cid)] = f"c{len(sk.circles)}"
        else:
            sk.problems.append(f"arc {cid} has {len(ps)} points")
    _counted_centres(sk, curves)
    # every located point record is the file's own: ones the curve reading didn't use are kept
    # too, so relations and dimensions can resolve operands that reference them (inert otherwise).
    # The record positions are also kept: a relation's point handle can be such a position.
    # Points found only in the raw records can make a one-ended line appear to
    # have several possible endpoints. Keep them out of the completion pass.
    defer_raw = not old and any(re.fullmatch(r"line \d+ has 1 end points", p) for p in sk.problems)
    first_pos: dict = {}
    raw_added = set()
    raw_ids = []
    for x in _entities(b, s, e):
        if x[0] != "P":
            continue
        ok = x[4] and x[1] != 0xFFFFFFFF and x[1] not in first_pos
        if x[1] not in first_pos:
            first_pos[x[1]] = len(raw_ids)
        raw_ids.append(x[1] if ok else None)
        if ok and not defer_raw and x[1] not in sk.points:
            sk.points[x[1]] = (x[2], x[3])
            raw_added.add(x[1])
    sk.raw_point_ids = raw_ids
    sk.unattached = _unattached_points(b, s, e)
    # the curve records' own id space: relation handles sometimes number curves by these cids
    # rather than by the point handles' curve ids (measured on the samples)
    srec_geom = {}
    for x in _entities(b, s, e):
        if x[0] != "S" or x[1] == 0xFFFFFFFF or x[1] > 0xFFFF:
            continue
        pa = raw_ids[x[2]] if x[2] < len(raw_ids) else None
        pc = raw_ids[x[3]] if x[3] < len(raw_ids) else None
        if pa is None or pc is None or pa not in sk.points or pc not in sk.points:
            continue
        if x[5][1] == 0xFFFE:
            pk = raw_ids[x[5][0]] if x[5][0] < len(raw_ids) else None
            if pk is None or pk in (pa, pc) or pk not in sk.points:
                continue
            r = math.dist(sk.points[pk], sk.points[pa])
            if r < TOL or abs(math.dist(sk.points[pk], sk.points[pc]) - r) > 1e-6 * max(r, 1e-3):
                continue
            srec_geom[("arc", x[1])] = (pa, pc, pk)
        elif pa != pc:
            srec_geom[("line", x[1])] = (pa, pc)
    sk.srec_geom = srec_geom
    on_edges = _entities(b, s, e, edges=True)
    sk.record_lines = _record_lines(on_edges, raw_ids, sk.points)
    sk.record_circles = _record_circles(on_edges, raw_ids, sk.points)
    segs, segment_shift = _read_segments(b, sk, s, e, partial, old)
    on_ellipse = {}
    for tag, inline_class, cid, pid in entries:
        cls = inline_class if tag is None else tags.get(tag, "")
        if cls == "sgEllipseHandle":
            on_ellipse.setdefault(cid, []).append(pid)
    _read_ellipses(sk, on_ellipse)
    _curves_from_records(b, sk, s, e, partial)
    raw_points = [x for x in _entities(b, s, e) if x[0] == "P" and x[4] and x[1] != 0xFFFFFFFF]
    for _t, pid, x, y, _located in raw_points:
        if not defer_raw and pid not in sk.points:
            sk.points[pid] = (x, y)
            raw_added.add(pid)
    _recover_closed_record_profile(b, sk, s, e)
    sk.point_order = list(dict.fromkeys(x[1] for x in raw_points))
    sk.point_order.extend(pid for pid in sk.points if pid not in sk.point_order)
    # a line read with one end only (the other a point that isn't read: projected geometry,
    # often a centreline) is left out and noted; if an outline needed it, its loop doesn't close
    # and the rebuild check says so
    for pr in [x for x in sk.problems if re.fullmatch(r"line \d+ has 1 end points", x)]:
        sk.problems.remove(pr)
        sk.dropped.append(pr)
    # The region's curves are kept for the reading to be checked against (SolidWorks writes one
    # record per closed region). They are not yet used to change the reading: the handle class
    # it names is `sgArcHandle`, which covers circles as well as arcs, so one point and an arc
    # tag is not enough to tell an arc whose other end wasn't written from a circle.
    _tangent_centres(sk)
    _alternative_centres(sk)
    from . import sketchtext
    has_text, sk.texts = sketchtext.read(b, tags, s, e)
    if has_text or ("sgTextHandle" in tags.values() and b.find(b"sgTextHandle", s, e) >= 0):
        detail = ("source contours read; placement and editable text remain unverified" if sk.texts
                  else "source contours could not be read")
        sk.problems.append("sketch text: " + detail)
    _read_dimensions(b, tags, sk, s, e, declared=base)
    _dimensioned_circles(sk)
    _read_relations(b, tags, sk, s, e)
    _complete_one_ended(sk, partial, segs, segment_shift)
    sk.handle_shift = _handle_shift(sk, raw_added)
    if defer_raw:
        for _t, pid, x, y, _located in raw_points:
            if pid not in sk.points:
                sk.points[pid] = (x, y)
                raw_added.add(pid)
    sk.counts = _whole_numbers(b, s, e)
    # a size under the name of a number of copies is what the name stood for earlier
    sk.dims = [d for d in sk.dims if d[0] not in sk.counts]
    _current_dimensions(b, tags, sk, s, e)
    _shown_dimensions(b, tags, sk, s, e)
    sk.origin_external = b.find("Point1@Origin".encode("utf-16le"), s, e) >= 0
    _recover_dimension_lines(sk)
    _recover_dimension_circles(sk)
    _recover_attachment_lines(b, sk, s, e)
    _recover_symmetric_dimension_lines(sk)
    _recover_relation_lines(b, sk, s, e)
    if (any(t == 9 for t, _groups in sk.relations) and
            any(t in (7, 8) and any(kind == "line" and (kind, h) not in sk.curve_of
                for g in groups for kind, h in g) for t, groups in sk.relations)):
        flags = {}
        for x in _entities(b, s, e):
            if x[0] == "S":
                flags[x[1]] = x[4] if x[1] not in flags else None
        _recover_relation_record_lines(sk, flags)
    _recover_axis_operands(b, sk, s, e)
    _centres_from_relations(sk)
    _symmetric_points(sk)
    _equal_circles(sk)
    _recover_pattern_circles(sk, curves)
    _recorded_arc_centres(sk)
    _construction_rounds(sk, on_edges, raw_ids)
    sk.ensure_implicit_origin()
    return tags, listed


def _arc_centre(ends, points, plain, used, line_ends, curves):
    """Rank possible centres using radius lines and tangencies to adjacent arcs.

    This follows the same evidence and tie breaking as the native reader.
    """
    def distance(a, b):
        return math.hypot(points[a][0] - points[b][0], points[a][1] - points[b][1])

    def tangent_joins(c):
        n = 0
        for e in ends:
            for a, b in line_ends:
                if e in (a, b):
                    o = b if e == a else a
                    ux, uy = points[o][0] - points[e][0], points[o][1] - points[e][1]
                    rx, ry = points[e][0] - points[c][0], points[e][1] - points[c][1]
                    if abs(ux * rx + uy * ry) <= 1e-6 * math.hypot(ux, uy) * math.hypot(rx, ry):
                        n += 1
        return n

    # Each neighbouring arc can supply a radius direction through a possible
    # centre equidistant from that arc's ends. Compute those witnesses once.
    neighbours = []
    for e in ends:
        for (kind, _cid), ps in curves.items():
            v = list(dict.fromkeys(ps))
            if kind != "sgArcHandle" or len(v) != 2 or e not in v or all(x in v for x in ends):
                continue
            o = v[1] if v[0] == e else v[0]
            witnesses = [(xy[0] - points[e][0], xy[1] - points[e][1]) for q, xy in points.items()
                         if q not in (e, o) and abs(distance(q, e) - distance(q, o)) < TOL
                         and distance(q, e) > TOL]
            neighbours.append((e, witnesses))

    def more_joins(c):
        n = 0
        for e in ends:
            for a, b in line_ends:
                for x, o in ((a, b), (b, a)):
                    if distance(x, e) < TOL and distance(o, c) < TOL:
                        n += 1
        for e, witnesses in neighbours:
            cx, cy = points[c][0] - points[e][0], points[c][1] - points[e][1]
            if any(abs(cx * qy - cy * qx) <= 1e-6 * math.hypot(cx, cy) * math.hypot(qx, qy)
                   for qx, qy in witnesses):
                n += 1
        return n

    plain = set(plain)
    def pool(c):
        return 0 if c in plain and c not in used else 1 if c in plain else 2

    candidates = [c for c in points if c not in ends and
                  abs(distance(c, ends[0]) - distance(c, ends[1])) < TOL and distance(c, ends[0]) > TOL]
    if not candidates:
        return None
    joins = {c: more_joins(c) for c in candidates}
    best = max(joins.values())
    if best > 0:
        candidates = [c for c in candidates if joins[c] == best]
    else:
        lowest = min(map(pool, candidates))
        candidates = [c for c in candidates if pool(c) == lowest]
    top = max(ends)
    return min(candidates, key=lambda c: (-tangent_joins(c), pool(c), c <= top, distance(c, ends[0]), c))


def _exchanged_centres(sk: Sketch, radii: list[float], ids: list[int]) -> None:
    """Resolve a complete permutation of circle centres at recorded radii.

    Every undimensioned circle must have one independent centre/radius match.
    Reusing a centre or leaving any circle ambiguous preserves the original reading.
    """
    p = sk.points
    off = [i for i, (c, r) in enumerate(sk.circles) if c in p and
           not any(abs(r - value) <= 1e-9 for value in radii)]
    if len(off) < 2:
        return
    changes = []
    for i in off:
        c, r = sk.circles[i]
        through = [q for q in ids if q != c and abs(math.dist(p[q], p[c]) - r) <= 1e-9]
        hits = [(sk.circles[k][0], value) for k in off for value in radii
                if any(sk.circles[k][0] != t and
                       abs(math.dist(p[sk.circles[k][0]], p[t]) - value) <= 1e-9 for t in through)]
        if len(hits) != 1 or any(old[0] == hits[0][0] for _index, old in changes):
            return
        changes.append((i, hits[0]))
    for i, circle in changes:
        sk.circles[i] = circle


def _dimensioned_circles(sk: Sketch) -> None:
    """A circle whose radius is none of the sketch's circle dimensions, where it has some: its
    centre was taken at the wrong point (a block's second hole centred on the sketch origin, its
    true centre on a centreline). Through the point it was read through, the one point at a
    dimensioned radius (not another circle's centre) is its centre."""
    radii = sorted({abs(v) / 2 for _nm, cls, v, _h in sk.dims if cls == "sgCircleDim" and v})
    if not radii:
        return
    P = sk.points
    d = lambda a, c: math.hypot(P[a][0] - P[c][0], P[a][1] - P[c][1])  # noqa: E731
    _exchanged_centres(sk, radii, sorted(P))
    for n, (c, r) in enumerate(sk.circles):
        if any(abs(r - R) <= 1e-9 for R in radii):
            continue
        through = [q for q in sorted(P) if q != c and abs(d(c, q) - r) <= 1e-9]
        if len(through) != 1:
            continue
        t = through[0]
        centres = {cc for k, (cc, _r) in enumerate(sk.circles) if k != n}
        hits = [(q, R) for q in sorted(P) for R in radii if q not in (t, c) and q not in centres and abs(d(q, t) - R) <= 1e-9]
        if len(hits) == 1:
            sk.circles[n] = hits[0]


def _symmetric_points(sk: Sketch) -> None:
    """Recover an unlocated point from symmetric pairs about the same recorded axis.

    A point at the actual sketch origin is retained. An unresolved handle class
    requires two other pairs to establish the same axis before a point is moved.
    """
    pairs, unnamed = [], False
    for kind, groups in sk.relations:
        if kind != 11:
            continue
        for group in groups:
            pts = [hid + 1 + sk.handle_shift for cls, hid in group if cls in ("point", "?")]
            lines = [hid for cls, hid in group if cls == "line"]
            if len(pts) == 2 and len(lines) == 1:
                unnamed |= any(cls == "?" for cls, _hid in group)
                pairs.append((pts[0], pts[1], lines[0]))
    origin = 1 + sk.handle_shift
    at_origin = sk.points.get(origin)
    if at_origin is None or not all(abs(c) < 1e-12 for c in at_origin):
        origin = None
    zero = lambda p: all(abs(c) < 1e-12 for c in p)

    def same_axis(a, b):
        (am, an), (bm, bn) = a, b
        return abs(an[0] * bn[1] - an[1] * bn[0]) < 1e-6 and \
            abs((bm[0] - am[0]) * an[0] + (bm[1] - am[1]) * an[1]) < 1e-6

    for p, q, line in pairs:
        if p not in sk.points or q not in sk.points:
            continue
        a, b = sk.points[p], sk.points[q]
        if zero(a) and p != origin and not (zero(b) and q != origin):
            fix, source = p, b
        elif zero(b) and q != origin and not (zero(a) and p != origin):
            fix, source = q, a
        else:
            continue
        shown = []
        for u, v, other_line in pairs:
            if other_line != line or fix in (u, v) or u not in sk.points or v not in sk.points:
                continue
            pu, pv = sk.points[u], sk.points[v]
            dx, dy = pv[0] - pu[0], pv[1] - pu[1]
            length = math.hypot(dx, dy)
            if not zero(pu) and not zero(pv) and length > 1e-9:
                shown.append((((pu[0] + pv[0]) / 2, (pu[1] + pv[1]) / 2), (dx / length, dy / length)))
        if unnamed:
            axis = next((a for a in shown if sum(same_axis(a, b) for b in shown) >= 2), None)
        else:
            axis = shown[0] if shown else None
        if axis is None:
            continue
        middle, normal = axis
        distance = sum((source[i] - middle[i]) * normal[i] for i in range(2))
        reflected = tuple(source[i] - 2 * distance * normal[i] for i in range(2))
        if any(abs(c) > 1e-9 for c in reflected):
            sk.points[fix] = reflected


def _centres_from_relations(sk: Sketch) -> None:
    """A circle read from one point whose centre wasn't found: its centre's point record may be
    missing, its id still next to the circle's point (a circle's point and centre are numbered
    one after the other). A coincident relation (9) that puts that id on a point read places the
    centre there (Concentric: a circle's centre coincident with the sketch origin)."""
    for pr in list(sk.problems):
        m = re.fullmatch(r"arc (\d+): no centre found \(ends \[(\d+)\]\)", pr)
        if not m:
            continue
        cid, end = int(m.group(1)), int(m.group(2))
        at = None
        for t, groups in sk.relations:
            if t != 9:
                continue
            for g in groups:
                ids = [h + 1 for kind, h in g if kind == "point"]   # a point handle's id is the point's - 1
                if len(ids) != 2:
                    continue
                for a, c in (ids, ids[::-1]):
                    if a in (end - 1, end + 1) and a not in sk.points and c in sk.points and c != end:
                        at = at or c
        if at is None or math.dist(sk.points[at], sk.points[end]) < TOL:
            continue
        sk.problems.remove(pr)
        sk.circles.append((at, math.dist(sk.points[at], sk.points[end])))
        sk.curve_of[("arc", cid)] = f"c{len(sk.circles)}"


def _equal_circles(sk: Sketch) -> None:
    """Resolve an unequal reading of two circles tied by a recorded equality.

    Exactly one circle must have a unique alternative centre at the other radius.
    Coincident point records at the same position count as one candidate.
    """
    eps = 1e-9
    p = dict(sk.points)
    pairs = []
    for kind, groups in sk.relations:
        if kind != 14:
            continue
        arcs = [sk.curve_of.get(("arc", h), "") for g in groups for k, h in g if k == "arc"]
        arcs = [int(cid[1:]) - 1 for cid in arcs if cid.startswith("c") and cid[1:].isdigit()]
        if len(arcs) == 2 and arcs[0] != arcs[1]:
            pairs.append(arcs)
    on_line = {q for line in sk.lines for q in line}
    for a, b in pairs:
        (ca, ra), (cb, rb) = sk.circles[a], sk.circles[b]
        if abs(ra - rb) < eps or ca not in p or cb not in p:
            continue
        centres = {c for c, _r in sk.circles} | {c for _a, _b, c in sk.arcs}

        def moved(c, radius, target):
            through = [q for q in p if q != c and abs(math.dist(p[q], p[c]) - radius) < eps]
            hits = {q for t in through for q in p if q != t and q not in centres
                    and abs(math.dist(p[q], p[t]) - target) < eps}
            hits = sorted(hits, key=lambda q: (q in on_line, q))
            return hits[0] if hits and all(math.dist(p[q], p[hits[0]]) < eps for q in hits) else None

        na, nb = moved(ca, ra, rb), moved(cb, rb, ra)
        if na is not None and nb is None:
            sk.circles[a] = (na, rb)
        elif na is None and nb is not None:
            sk.circles[b] = (nb, ra)


def _recover_pattern_circles(sk: Sketch, curves: dict) -> None:
    """Recover a circle's misplaced centre from independently recorded rigid copies.

    Relation 57 links corresponding curves in a pattern. Two other linked circles must
    establish the same rigid motion from their recorded circumference points and centres.
    The moved source must also pass through the target's own recorded point. Ambiguous or
    incomplete evidence leaves the original reading unchanged.
    """
    eps = 1e-9
    circles = {}
    for (kind, hid), cid in sk.curve_of.items():
        if kind != 'arc' or not cid.startswith('c') or not cid[1:].isdigit():
            continue
        i = int(cid[1:]) - 1
        markers = list(dict.fromkeys(curves.get(('sgArcHandle', hid), ())))
        if (not 0 <= i < len(sk.circles) or len(markers) != 1 or markers[0] not in sk.points
                or sk.circles[i][0] not in sk.points):
            continue
        centre, radius = sk.circles[i]
        p, m = sk.points[centre], sk.points[markers[0]]
        if (not all(math.isfinite(v) for v in (*p, *m, radius)) or radius <= eps
                or abs(math.dist(p, m) - radius) > eps):
            continue
        circles[hid] = (i, p, m, radius)
    links = set()
    for kind, groups in sk.relations:
        if kind != 57:
            continue
        for group in groups:
            arcs = [h for k, h in group if k == 'arc']
            if len(arcs) == 2 and arcs[0] != arcs[1] and all(h in circles for h in arcs):
                a, b = arcs
                links.update(((a, b), (b, a)))
    if not 3 <= len(links) <= 192:
        return
    links = sorted(links)
    proposals = {}
    for src, dst in links:
        si, sp, sm, sr = circles[src]
        di, _dp, dm, dr = circles[dst]
        if abs(sr - dr) <= eps:
            continue
        witnesses = [(a, b) for a, b in links if len({src, dst, a, b}) == 4
                     and abs(circles[a][3] - sr) <= eps and abs(circles[b][3] - sr) <= eps]
        for n, (a, b) in enumerate(witnesses):
            for c, d in witnesses[n + 1:]:
                if len({src, dst, a, b, c, d}) != 6:
                    continue
                am, bm, cm, dm2 = (circles[h][2] for h in (a, b, c, d))
                length = math.dist(am, cm)
                if length <= eps or abs(length - math.dist(bm, dm2)) > eps:
                    continue
                ux, uy = cm[0] - am[0], cm[1] - am[1]
                vx, vy = dm2[0] - bm[0], dm2[1] - bm[1]
                co, sn = (ux*vx + uy*vy) / length**2, (ux*vy - uy*vx) / length**2

                def move(p):
                    x, y = p[0] - am[0], p[1] - am[1]
                    return bm[0] + co*x - sn*y, bm[1] + sn*x + co*y

                if (math.dist(move(circles[a][1]), circles[b][1]) > eps
                        or math.dist(move(circles[c][1]), circles[d][1]) > eps
                        or math.dist(move(sm), dm) > eps):
                    continue
                centre = move(sp)
                if abs(math.dist(centre, dm) - sr) <= eps:
                    proposals.setdefault(di, []).append((centre, sr))
    for i, options in sorted(proposals.items()):
        centre, radius = options[0]
        if any(math.dist(centre, p) > eps or abs(radius - r) > eps for p, r in options[1:]):
            continue
        pid = max(20_000_000, max(sk.points, default=0) + 1)
        sk.points[pid] = centre
        sk.circles[i] = (pid, radius)


def _recorded_arc_centres(sk: Sketch) -> None:
    """Use an unambiguous segment centre when the chosen centre exceeds its count.

    Segment and handle identifiers can be in different numbering spaces. Match the
    endpoints themselves and require the segment's centre to be a counted point.
    """
    P = sk.points
    # a circle round a point nothing counts as a centre, or one more curves claim than it counts,
    # takes the centre the segment record from a point on its rim round to itself names
    claims = Counter([a[2] for a in sk.arcs] + [c[0] for c in sk.circles])
    for n, (centre, radius) in enumerate(sk.circles):
        count = sk.centre_of.get(centre)
        if centre not in P or not (count == 0 or count is not None and claims[centre] > count):
            continue
        found = [(x, q) for x, y, q in (g for (kind, _h), g in sk.srec_geom.items() if kind == "arc" and len(g) == 3)
                 if x == y and x in sk.circle_markers and q in P and 0 < sk.centre_of.get(q, 0) < 1000
                 and abs(math.dist(P[centre], P[x]) - radius) < TOL]
        if len(found) == 1:
            x, q = found[0]
            if q != centre and math.dist(P[q], P[x]) > TOL:
                claims[centre] -= 1
                sk.circles[n] = (q, math.dist(P[q], P[x]))
    for n, (a, b, centre) in enumerate(sk.arcs):
        if centre not in P or sk.centre_of.get(centre) != 0:
            continue
        if any(count > 0 and q in P and math.dist(P[q], P[centre]) < TOL
               for q, count in sk.centre_of.items()):
            continue
        candidates = set()
        for (kind, _handle), geom in sk.srec_geom.items():
            if kind != "arc" or len(geom) != 3:
                continue
            x, y, q = geom
            if {x, y} != {a, b} or q not in P or not 0 < sk.centre_of.get(q, 0) < 1000:
                continue
            radius = math.dist(P[q], P[a])
            if radius > TOL and abs(radius - math.dist(P[q], P[b])) <= 1e-6 * radius:
                candidates.add(q)
        if len(candidates) == 1:
            sk.arcs[n] = (a, b, candidates.pop())
            sk.alt_centres.pop(n, None)

    # A point can be a valid centre for another curve yet be selected for too
    # many curves. Require a unique arc and segment for the endpoint pair, and
    # enough unused recorded capacity for every proposed reassignment.
    # The point count's treatment of ellipse-derived curves is not established.
    if sk.ellipses or sk.conics:
        return
    uses = Counter(c for _a, _b, c in sk.arcs)
    uses.update(c for c, _r in sk.circles)
    pairs = Counter(frozenset((a, b)) for a, b, _c in sk.arcs)
    records = {}
    for (kind, _handle), geom in sk.srec_geom.items():
        if kind == "arc" and len(geom) == 3:
            a, b, c = geom
            records.setdefault(frozenset((a, b)), []).append(c)
    proposals = []
    for n, (a, b, centre) in enumerate(sk.arcs):
        count = sk.centre_of.get(centre, 0)
        pair = frozenset((a, b))
        qs = records.get(pair, [])
        if not 0 < count < 1000 or uses[centre] <= count or pairs[pair] != 1 or len(qs) != 1:
            continue
        q = qs[0]
        capacity = sk.centre_of.get(q, 0)
        if q == centre or not 0 < capacity < 1000 or any(p not in P for p in (a, b, centre, q)):
            continue
        radius = math.dist(P[q], P[a])
        if (math.dist(P[centre], P[q]) <= TOL or radius <= TOL
                or abs(radius - math.dist(P[q], P[b])) > 1e-6 * radius):
            continue
        proposals.append((n, centre, q))
    outgoing = Counter(c for _n, c, _q in proposals)
    incoming = Counter(q for _n, _c, q in proposals)
    for n, centre, q in proposals:
        if (outgoing[centre] > uses[centre] - sk.centre_of[centre]
                or incoming[q] > sk.centre_of[q] - uses[q]):
            continue
        a, b, _c = sk.arcs[n]
        sk.arcs[n] = (a, b, q)
        sk.alt_centres.pop(n, None)

    # Reciprocal swaps preserve centre counts. Require unique endpoint records
    # for both arcs and require each record to name the other's current centre.
    exchanges = {}
    for n, (a, b, centre) in enumerate(sk.arcs):
        key = frozenset((a, b))
        qs = records.get(key, [])
        if pairs[key] != 1 or len(qs) != 1:
            continue
        q = qs[0]
        if (q == centre or not 0 < sk.centre_of.get(centre, 0) < 1000
                or not 0 < sk.centre_of.get(q, 0) < 1000
                or any(i not in P for i in (a, b, centre, q))):
            continue
        radius, old_radius = math.dist(P[q], P[a]), math.dist(P[centre], P[a])
        if (not math.isfinite(radius) or not math.isfinite(old_radius)
                or radius <= TOL or old_radius <= TOL
                or abs(radius - math.dist(P[q], P[b])) > 1e-6 * radius
                or abs(old_radius - math.dist(P[centre], P[b])) > 1e-6 * old_radius):
            continue
        exchanges.setdefault((centre, q), []).append(n)
    for (centre, q), indexes in exchanges.items():
        reverse = exchanges.get((q, centre), [])
        if len(indexes) != 1 or len(reverse) != 1 or indexes[0] >= reverse[0]:
            continue
        a, b = indexes[0], reverse[0]
        x, y, _ = sk.arcs[a]
        sk.arcs[a] = (x, y, q)
        x, y, _ = sk.arcs[b]
        sk.arcs[b] = (x, y, centre)
        sk.alt_centres.pop(a, None)
        sk.alt_centres.pop(b, None)


def _tangent_centres(sk: Sketch) -> None:
    """An arc whose centre, as read, leaves every line meeting it at a corner, where another point
    of the sketch is as far from both its ends and makes every one of those lines tangent: that
    point is its centre (a hub's outline read with the top of a lobe as its big arc's centre, the
    true centre the origin)."""
    P = sk.points

    def tangent(e, o, cx, cy):
        ux, uy = P[o][0] - P[e][0], P[o][1] - P[e][1]
        rx, ry = P[e][0] - cx, P[e][1] - cy
        return abs(ux * rx + uy * ry) <= 1e-6 * math.hypot(ux, uy) * math.hypot(rx, ry)

    for n, (a, c, ctr) in enumerate(sk.arcs):
        meet = [(e, lb if e == la else la) for la, lb in sk.lines for e in (a, c) if e in (la, lb)]
        if not meet or any(tangent(e, o, *P[ctr]) for e, o in meet):
            continue
        for q in sorted(P):
            if q in (a, c, ctr):
                continue
            qx, qy = P[q]
            da, dc = math.hypot(P[a][0] - qx, P[a][1] - qy), math.hypot(P[c][0] - qx, P[c][1] - qy)
            if da > TOL and abs(da - dc) <= 1e-6 * da and all(tangent(e, o, qx, qy) for e, o in meet):
                sk.arcs[n] = (a, c, q)
                break


def _alternative_centres(sk: Sketch) -> None:
    """An arc's other possible centre. Through its two ends there are two circles of its
    radius, mirror images across the chord; the point taken as its centre may be the wrong one
    (an older record may omit the true centre and retain its mirror). Where no line meets the arc tangentially at either end (a tangency would
    settle it), the mirror is kept as an alternative for the rebuild check to choose."""
    P = sk.points
    for n, (a, c, ctr) in enumerate(sk.arcs):
        (ax, ay), (bx, by), (cx, cy) = P[a], P[c], P[ctr]
        chord = math.hypot(bx - ax, by - ay)
        if chord < TOL:
            continue
        tangent = False
        for la, lb in sk.lines:
            for e in (a, c):
                if e in (la, lb):
                    o = lb if e == la else la
                    ux, uy = P[o][0] - P[e][0], P[o][1] - P[e][1]
                    rx, ry = P[e][0] - cx, P[e][1] - cy
                    if abs(ux * rx + uy * ry) <= 1e-6 * math.hypot(ux, uy) * math.hypot(rx, ry):
                        tangent = True
        if tangent:
            continue
        # reflect the centre across the chord's line
        dx, dy = (bx - ax) / chord, (by - ay) / chord
        t = (cx - ax) * dx + (cy - ay) * dy
        fx, fy = ax + t * dx, ay + t * dy
        mx, my = 2 * fx - cx, 2 * fy - cy
        if math.hypot(mx - cx, my - cy) > TOL:
            sk.alt_centres[n] = (mx, my)


def select_sketch_loops(sk: Sketch, loops: list | None) -> Sketch:
    """Keep confirmed contours and their dimensions, with reference lines as construction and
    no unrelated points. Repeated handles on a dimension are one reference, not more evidence."""
    if loops is None:
        return sk
    import copy
    keep = {c for loop in loops for c in loop}
    reference_lines = set()
    P = dict(sk.points)
    P.setdefault(0, (0.0, 0.0))
    contour_points = set()
    for cid in keep:
        index = int(cid[1:]) - 1 if cid[1:].isdigit() else -1
        if cid.startswith("l") and 0 <= index < len(sk.lines):
            contour_points.update(sk.lines[index])
        elif cid.startswith("a") and 0 <= index < len(sk.arcs):
            contour_points.update(sk.arcs[index])
        elif cid.startswith("s") and 0 <= index < len(sk.splines):
            contour_points.update(sk.splines[index])
        elif cid.startswith("c") and 0 <= index < len(sk.circles):
            contour_points.add(sk.circles[index][0])
    for _name, cls, value, handles in sk.dims:
        if cls != "sgPntLineDist":
            continue
        points = [([0] if h == 0 else []) + [p for p in (h, h + 1) if p in P]
                  for c, h in dict.fromkeys(handles) if c == "sgPointHandle"]
        curves = list(dict.fromkeys(("line", h) for c, h in handles if c == "sgLineHandle" and ("line", h) in sk.curve_of))
        for options in points:
            for pid in options:
                for curve in curves:
                    cid = sk.curve_of.get(curve, "")
                    if not cid.startswith("l"):
                        continue
                    index = int(cid[1:]) - 1
                    if not 0 <= index < len(sk.lines):
                        continue
                    a, b = sk.lines[index]
                    if a not in P or b not in P:
                        continue
                    pa, pb = P[a], P[b]
                    dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                    length = math.hypot(dx, dy)
                    distance = abs((P[pid][0] - pa[0]) * dy - (P[pid][1] - pa[1]) * dx) / length if length else -1
                    if abs(distance - value) < 1e-9:
                        normal = (-dy / length, dx / length)
                        projections = [P[p][0] * normal[0] + P[p][1] * normal[1] for p in contour_points]
                        span = max(projections) - min(projections) if projections else 0.0
                        if cid in keep or abs(span - abs(value)) < 1e-9:
                            reference_lines.add(cid)
    reference_curves = set()
    for _name, cls, _value, handles in sk.dims:
        if cls in ("sgLLDist", "sgAnglDim", "sgPntLineDist"):
            for kind, hid in handles:
                cid = sk.curve_of.get(("line", hid)) if kind == "sgLineHandle" else None
                if cid and cid.startswith("l"):
                    reference_lines.add(cid)
        if cls in ("sgCircleDim", "sgPntLineDist"):
            # (an arc-centre-to-line dimension names both, so this is not an elif)
            for kind, hid in handles:
                cid = sk.curve_of.get(("arc", hid)) if kind == "sgArcHandle" else None
                if cid and cid.startswith(("a", "c")):
                    reference_curves.add(cid)
    # a relation's curves are kept too (as construction), so the clone can carry the
    # constraints; the selected loops alone stay profile geometry
    for _t, groups in sk.relations:
        for g in groups:
            for kind, hid in g:
                if kind == "line":
                    cid = sk.curve_of.get(("line", hid))
                    if cid and cid.startswith("l"):
                        reference_lines.add(cid)
                elif kind == "arc":
                    cid = sk.curve_of.get(("arc", hid))
                    if cid and cid.startswith(("a", "c")):
                        reference_curves.add(cid)
    added_references = reference_lines - keep
    added_curve_references = reference_curves - keep
    keep |= reference_lines | reference_curves
    out = copy.deepcopy(sk)
    out.point_order = list(sk.point_order or sk.points)
    new_lines = {}
    out.lines = []
    for old, (a, c) in enumerate(sk.lines):
        if f"l{old + 1}" in keep:
            new_lines[old] = len(out.lines)
            out.lines.append((a, c))
    out.construction = {new_lines[old] for old in sk.construction if old in new_lines}
    out.construction |= {new_lines[old] for old in new_lines if f"l{old + 1}" in added_references}
    arc_old = [n for n in range(len(sk.arcs)) if f"a{n + 1}" in keep]
    circle_old = [n for n in range(len(sk.circles)) if f"c{n + 1}" in keep]
    out.arcs = [sk.arcs[n] for n in arc_old]
    out._sweep_flips = {new for new, old in enumerate(arc_old) if old in getattr(sk, "_sweep_flips", ())}
    out.circles = [sk.circles[n] for n in circle_old]
    spline_old = [n for n in range(len(sk.splines)) if f"s{n + 1}" in keep]
    out.splines = [sk.splines[n] for n in spline_old]
    out.spline_curves = [sk.spline_curves[n] for n in spline_old if n < len(sk.spline_curves)]
    out.construction_splines = {new for new, old in enumerate(spline_old) if old in sk.construction_splines}
    out.construction_arcs = {new for new, old in enumerate(arc_old) if f"a{old + 1}" in added_curve_references}
    out.construction_circles = {new for new, old in enumerate(circle_old) if f"c{old + 1}" in added_curve_references}
    renumbered = {f"l{old + 1}": f"l{new + 1}" for old, new in new_lines.items()}
    renumbered.update({f"a{old + 1}": f"a{new + 1}" for new, old in enumerate(arc_old)})
    renumbered.update({f"c{old + 1}": f"c{new + 1}" for new, old in enumerate(circle_old)})
    renumbered.update({f"s{old + 1}": f"s{new + 1}" for new, old in enumerate(spline_old)})
    out.curve_of = {key: renumbered[value] for key, value in sk.curve_of.items() if value in keep and value in renumbered}
    allowed = set(out.curve_of)

    def relevant(groups):
        return all(kind == "point" or (kind, hid) in allowed for group in groups for kind, hid in group)

    candidate_relations = [(kind, groups) for kind, groups in sk.relations if relevant(groups)]
    out.dims = []
    for name, cls, value, handles in sk.dims:
        handles = list(dict.fromkeys(handles))
        raw = [("point" if kind == "sgPointHandle" else "line" if kind == "sgLineHandle" else "arc" if kind == "sgArcHandle" else kind, hid)
               for kind, hid in handles]
        if not handles or relevant([raw]):
            out.dims.append((name, cls, value, handles))
    used = set()
    for a, b in out.lines:
        used.update((a, b))
    for a, b, centre in out.arcs:
        used.update((a, b, centre))
    used.update(centre for centre, _r in out.circles)
    used.update(pid for spline in out.splines for pid in spline)
    for _name, _cls, _value, handles in out.dims:
        for kind, hid in handles:
            if kind == "sgPointHandle":
                used.update([0] if hid == 0 else [p for p in (hid, hid + 1) if p in P])
                for index in (hid, hid - 1):
                    if 0 <= index < len(out.point_order) and out.point_order[index] in P:
                        used.add(out.point_order[index])
    # a relation's points under every numbering reading (inert when kept; the writer's
    # unique-match discipline still decides which reading is written)
    for _t, groups in sk.relations:
        for g in groups:
            for kind, hid in g:
                if kind == "point":
                    used.update([0] if hid == 0 else [p for p in (hid, hid + 1) if p in P])
                    for index in (hid, hid - 1):
                        if 0 <= index < len(out.point_order) and out.point_order[index] in P:
                            used.add(out.point_order[index])
    out.relations = []
    for kind, groups in candidate_relations:
        kept = []
        for group in groups:
            has_curve = any(kind != "point" for kind, _hid in group)
            points = [hid + 1 for kind, hid in group if kind == "point" and hid + 1 in P]
            if has_curve or (points and all(pid in used for pid in points)):
                kept.append(group)
                if has_curve:
                    used.update(points)
        if kept:
            out.relations.append((kind, kept))
    used.discard(0)
    out.points = {pid: point for pid, point in sk.points.items() if pid in used}
    out.offsets = []
    return out


def _recover_dimension_lines(sk: Sketch) -> None:
    """Recover unresolved line-distance references from their saved relations.

    A reference is built only from incidence points whose line is fixed by at least two points,
    or by an orientation and one point. Every distance using the reference must match exactly.
    """
    P = dict(sk.points)
    P.setdefault(0, (0.0, 0.0))
    order = sk.point_order or list(sk.points)
    missing = sorted({h for _name, cls, _value, handles in sk.dims if cls == "sgLLDist"
                      for kind, h in handles if kind == "sgLineHandle" and ("line", h) not in sk.curve_of})
    if not missing:
        return

    def point_options(handle: int, mode: str) -> list[int]:
        if mode == "offset":
            pid = handle + 1
        elif mode == "direct":
            pid = handle
        elif mode == "position":
            pid = order[handle] if handle < len(order) else None
        else:
            pid = order[handle - 1] if 0 < handle <= len(order) else None
        return [pid] if pid in P else []

    def on_curve(pid: int, kind: str, hid: int) -> bool:
        cid = sk.curve_of.get((kind, hid))
        if cid is None or not cid:
            return False
        if kind == "line" and cid.startswith("l"):
            a, b = sk.lines[int(cid[1:]) - 1]
            pa, pb, p = P[a], P[b], P[pid]
            dx, dy = pb[0] - pa[0], pb[1] - pa[1]
            length = math.hypot(dx, dy)
            return length > 0 and abs((p[0] - pa[0]) * dy - (p[1] - pa[1]) * dx) <= 1e-9 * length
        if kind == "arc":
            if cid.startswith("a"):
                a, _b, centre = sk.arcs[int(cid[1:]) - 1]
                radius = math.dist(P[a], P[centre])
            else:
                centre, radius = sk.circles[int(cid[1:]) - 1]
            return abs(math.dist(P[pid], P[centre]) - radius) <= 1e-9
        return False

    def make_candidate(points: list[int], orientation: str | None):
        unique = list(dict.fromkeys(points))
        if len(unique) >= 2:
            pairs = [(a, b) for i, a in enumerate(unique) for b in unique[i + 1:] if math.dist(P[a], P[b]) > TOL]
            if not pairs:
                return None
            line = pairs[0]
        elif len(unique) == 1 and orientation is not None:
            a = unique[0]
            u, v = P[a]
            if orientation == "horizontal":
                b = next((pid for pid in sorted(P) if pid != a and abs(P[pid][1] - v) < 1e-12), None)
                if b is None:
                    b = max(P) + 1
                    P[b] = (u + 0.01, v)
                    sk.points[b] = (u + 0.01, v)
            else:
                b = next((pid for pid in sorted(P) if pid != a and abs(P[pid][0] - u) < 1e-12), None)
                if b is None:
                    b = max(P) + 1
                    P[b] = (u, v + 0.01)
                    sk.points[b] = (u, v + 0.01)
            line = (a, b)
        else:
            return None
        return line

    candidates: dict[int, list[tuple[int, int]]] = {}
    for hid in missing:
        orientations = []
        incidence: dict[tuple[int, int, str], list[int]] = {}
        for kind, groups in sk.relations:
            for group in groups:
                if ("line", hid) not in group:
                    continue
                if kind in (4, 5) and len(group) == 1:
                    orientations.append("horizontal" if kind == 4 else "vertical")
                    continue
                if kind not in (9, 12, 13):
                    continue
                points = [hid2 for kind2, hid2 in group if kind2 == "point"]
                others = [h for h in group if h[0] != "point"]
                for mode in ("offset", "direct", "position", "position1"):
                    resolved = []
                    for hid2 in points:
                        options = point_options(hid2, mode)
                        if len(options) != 1:
                            resolved = []
                            break
                        pid = options[0]
                        if kind == 13 and others and not any(on_curve(pid, kind2, hid2) for kind2, hid2 in others):
                            resolved = []
                            break
                        resolved.append(pid)
                    if resolved:
                        incidence.setdefault((hid, mode), []).extend(resolved)
        found = []
        for orientation in orientations or [None]:
            for _key, points in incidence.items() if incidence else [(None, [])]:
                line = make_candidate(points, orientation)
                if line is None:
                    continue
                a, b = line
                pa, pb = P[a], P[b]
                if math.dist(pa, pb) < TOL:
                    continue
                same = None
                for old in found:
                    oa, ob = old
                    (x1, y1), (x2, y2) = pa, pb
                    (u1, v1), (u2, v2) = P[oa], P[ob]
                    cross = abs((x2 - x1) * (v2 - v1) - (y2 - y1) * (u2 - u1))
                    scale = math.hypot(x2 - x1, y2 - y1) * math.hypot(u2 - u1, v2 - v1)
                    same_point = abs((x1 - u1) * (v2 - v1) - (y1 - v1) * (u2 - u1)) <= 1e-9 * math.hypot(u2 - u1, v2 - v1)
                    if scale > 0 and cross <= 1e-9 * scale and same_point:
                        same = old
                        break
                if same is None:
                    found.append(line)
        if found:
            candidates[hid] = found

    def line_of(handle: int, proposed: dict[int, tuple[int, int]]):
        if ("line", handle) in sk.curve_of:
            cid = sk.curve_of[("line", handle)]
            if cid.startswith("l"):
                return sk.lines[int(cid[1:]) - 1]
            return None
        return proposed.get(handle)

    def valid_distance(d, proposed: dict[int, tuple[int, int]]) -> bool:
        lines = [line_of(h, proposed) for kind, h in d[3] if kind == "sgLineHandle"]
        if len(lines) != 2 or any(line is None for line in lines) or lines[0] == lines[1]:
            return False
        a, b = lines[0]
        c, dpt = lines[1]
        pa, pb, pc, pd = P[a], P[b], P[c], P[dpt]
        u, v = (pb[0] - pa[0], pb[1] - pa[1]), (pd[0] - pc[0], pd[1] - pc[1])
        lu, lv = math.hypot(*u), math.hypot(*v)
        if not lu or not lv or abs(u[0] * v[1] - u[1] * v[0]) > 1e-9 * lu * lv:
            return False
        distance = abs((pc[0] - pa[0]) * v[1] - (pc[1] - pa[1]) * v[0]) / lv
        return abs(distance - abs(d[2])) < 1e-9

    accepted = {}
    for hid, options in candidates.items():
        uses = [d for d in sk.dims if d[1] == "sgLLDist" and any(kind == "sgLineHandle" and h == hid for kind, h in d[3])]
        other_missing = [h for d in uses for kind, h in d[3] if kind == "sgLineHandle" and h in candidates and h != hid]
        if other_missing:
            continue
        valid = [line for line in options if all(valid_distance(d, {hid: line}) for d in uses)]
        if len(valid) == 1:
            accepted[hid] = valid[0]
    unresolved_pairs = []
    for d in sk.dims:
        if d[1] != "sgLLDist":
            continue
        pair = [h for kind, h in d[3] if kind == "sgLineHandle" and h in candidates]
        if len(pair) == 2:
            unresolved_pairs.append((d, pair))
    for d, pair in unresolved_pairs:
        # Validate this pair against its own dimensions. Unrelated pairs have
        # independent references and cannot be evaluated by this proposal.
        related = [dim for dim in sk.dims if dim[1] == "sgLLDist" and any(
            kind == "sgLineHandle" and h in pair for kind, h in dim[3])]
        valid_pairs = []
        for a in candidates[pair[0]]:
            for b in candidates[pair[1]]:
                proposed = {pair[0]: a, pair[1]: b}
                if all(valid_distance(dim, proposed) for dim in related):
                    valid_pairs.append(proposed)
        if len(valid_pairs) == 1:
            accepted.update(valid_pairs[0])

    for hid, (a, b) in sorted(accepted.items()):
        sk.lines.append((a, b))
        sk.construction.add(len(sk.lines) - 1)
        sk.curve_of[("line", hid)] = f"l{len(sk.lines)}"


def _recover_symmetric_dimension_lines(sk: Sketch) -> None:
    """Recover a construction reference corroborated by two dimensioned symmetric pairs.

    The file may name an unrecorded line in two line-to-line dimensions. Require
    each known line to have an independently dimensioned opposite line, and require
    their midlines to agree. This creates a construction reference only.
    """
    tol = 1e-9

    def dot(a, b):
        return a[0]*b[0] + a[1]*b[1]

    def line(h):
        cid = sk.curve_of.get(('line', h), '')
        if not cid.startswith('l') or not cid[1:].isdigit():
            return None
        i = int(cid[1:]) - 1
        if not 0 <= i < len(sk.lines):
            return None
        a, b = sk.lines[i]
        if a not in sk.points or b not in sk.points:
            return None
        p, q = sk.points[a], sk.points[b]
        if not all(math.isfinite(v) for v in (*p, *q)) or math.dist(p, q) <= tol:
            return None
        return p, q

    def handles(dim):
        hs = dim[3]
        if dim[1] != 'sgLLDist' or len(hs) != 2 or any(k != 'sgLineHandle' for k, _ in hs):
            return None
        a, b = (h for _, h in hs)
        return (a, b) if a != b else None

    missing = sorted({h for d in sk.dims if handles(d) for h in handles(d)
                      if ('line', h) not in sk.curve_of})
    for hid in missing:
        if ('line', hid) in sk.srec_geom or any(('line', hid) in group
                for _, groups in sk.relations for group in groups):
            continue
        uses = [d for d in sk.dims if ('sgLineHandle', hid) in d[3]]
        if len(uses) < 2 or any(not handles(d) for d in uses):
            continue
        witnesses = []
        for d in uses:
            pair = handles(d)
            other = pair[1] if pair[0] == hid else pair[0]
            base = line(other)
            distance = abs(d[2])
            if base is None or not math.isfinite(distance) or distance <= tol:
                break
            p, q = base
            length = math.dist(p, q)
            normal = (-(q[1] - p[1]) / length, (q[0] - p[0]) / length)
            offset = dot(normal, p)
            opposites = []
            for control in sk.dims:
                cp = handles(control)
                if (not cp or other not in cp or not math.isfinite(control[2])
                        or abs(abs(control[2]) - 2*distance) > tol):
                    continue
                opposite = cp[1] if cp[0] == other else cp[0]
                target = line(opposite)
                if target is None:
                    continue
                r, s = target
                dx, dy = s[0]-r[0], s[1]-r[1]
                if abs(normal[0]*dx + normal[1]*dy) > 1e-9 * math.hypot(dx, dy):
                    continue
                if abs(abs(dot(normal, r)-offset) - 2*distance) <= tol:
                    opposites.append(r)
            witnesses.append((other, distance, base, normal, opposites))
        if len(witnesses) != len(uses) or len({w[0] for w in witnesses}) < 2:
            continue
        first = witnesses[0]
        if not first[4] or max(w[1] for w in witnesses) - min(w[1] for w in witnesses) <= tol:
            continue
        normal = first[3]
        centers = []
        # Compare all offsets in the first line's coordinate system, including reversed lines.
        for opposite in first[4]:
            center = (dot(normal, first[2][0]) + dot(normal, opposite)) / 2
            if any(abs(center-old) <= tol for old in centers):
                continue
            def fits(witness):
                _source, distance, base, direction, opposites = witness
                offset = dot(normal, base[0])
                cross = normal[0]*direction[1] - normal[1]*direction[0]
                return (abs(cross) <= tol and abs(abs(offset-center)-distance) <= tol
                        and any(abs(dot(normal, p) - (2*center-offset)) <= tol for p in opposites))
            if all(fits(w) for w in witnesses):
                centers.append(center)
        if len(centers) != 1:
            continue
        # Do not change the file's point numbering when adding construction points.
        if not sk.point_order:
            sk.point_order = list(sk.points)
        shift = centers[0] - dot(normal, first[2][0])
        ids = []
        for p in first[2]:
            xy = (p[0] + shift*normal[0], p[1] + shift*normal[1])
            pid = next((k for k, v in sk.points.items() if math.dist(v, xy) <= 1e-12), None)
            if pid is None:
                pid = max(sk.points, default=0) + 1
                sk.points[pid] = xy
            ids.append(pid)
        sk.lines.append(tuple(ids))
        sk.construction.add(len(sk.lines) - 1)
        sk.curve_of[('line', hid)] = f'l{len(sk.lines)}'


def _recover_dimension_circles(sk: Sketch) -> None:
    """Recover a diameter dimension whose missing construction circle is fixed by two intersections."""
    P = dict(sk.points)
    P.setdefault(0, (0.0, 0.0))
    order = sk.point_order or list(sk.points)

    def point_options(handle: int, mode: str) -> list[int]:
        if mode == "offset":
            pid = handle + 1
        elif mode == "direct":
            pid = handle
        elif mode == "position":
            pid = order[handle] if handle < len(order) else None
        else:
            pid = order[handle - 1] if 0 < handle <= len(order) else None
        return [pid] if pid in P else []

    def arc_centre(kind: str, hid: int):
        cid = sk.curve_of.get((kind, hid))
        if not cid:
            return None
        if cid.startswith("c"):
            return sk.circles[int(cid[1:]) - 1][0]
        if cid.startswith("a"):
            return sk.arcs[int(cid[1:]) - 1][2]
        return None

    def arc_radius(kind: str, hid: int):
        cid = sk.curve_of.get((kind, hid))
        if not cid:
            return None
        if cid.startswith("c"):
            return sk.circles[int(cid[1:]) - 1][1]
        if cid.startswith("a"):
            a, _b, centre = sk.arcs[int(cid[1:]) - 1]
            return math.dist(P[a], P[centre])
        return None

    for name, cls, value, handles in sk.dims:
        if cls != "sgCircleDim" or name not in sk.diameter_names or len(handles) != 1 or handles[0][0] != "sgArcHandle":
            continue
        hid = handles[0][1]
        if ("arc", hid) in sk.curve_of:
            continue
        points = []
        for kind, groups in sk.relations:
            if kind != 13:
                continue
            for group in groups:
                if ("arc", hid) not in group:
                    continue
                others = [h for h in group if h[0] == "arc" and h[1] != hid and ("arc", h[1]) in sk.curve_of]
                point_handles = [h for kind2, h in group if kind2 == "point"]
                if len(others) != 1:
                    continue
                radius = arc_radius("arc", others[0][1])
                centre = arc_centre("arc", others[0][1])
                if radius is None or centre is None:
                    continue
                for point_handle in point_handles:
                    for mode in ("offset", "direct", "position", "position1"):
                        options = point_options(point_handle, mode)
                        if len(options) != 1:
                            continue
                        pid = options[0]
                        if abs(math.dist(P[pid], P[centre]) - radius) < 1e-9:
                            points.append(pid)
                            break
        points = list(dict.fromkeys(points))
        if len(points) != 2:
            continue
        p, q = points
        centre = ((P[p][0] + P[q][0]) / 2, (P[p][1] + P[q][1]) / 2)
        radius = math.dist(P[p], P[q]) / 2
        centre_pid = next((pid for pid, point in P.items() if math.dist(point, centre) < 1e-12), None)
        if centre_pid is None or abs(2 * radius - abs(value)) >= 1e-9:
            continue
        if any(abs(math.dist(P[pid], centre) - radius) >= 1e-9 for pid in points):
            continue
        sk.circles.append((centre_pid, radius))
        sk.construction_circles.add(len(sk.circles) - 1)
        sk.curve_of[("arc", hid)] = f"c{len(sk.circles)}"


def with_centres(sk: Sketch, flips) -> Sketch:
    """The sketch with the arcs in `flips` turned about their alternative centre."""
    if not flips:
        return sk
    import copy
    s2 = copy.copy(sk)
    s2.points = dict(sk.points)
    s2.arcs = list(sk.arcs)
    for n in flips:
        if n in sk.alt_centres:
            pid = 10_000_000 + n          # a point of its own (no record holds the true centre)
            s2.points[pid] = sk.alt_centres[n]
            a, c, _ctr = s2.arcs[n]
            s2.arcs[n] = (a, c, pid)
    return s2


def with_sweeps(sk: Sketch, flips) -> Sketch:
    """Select complementary sweeps for the indicated arcs during rebuild search."""
    if not flips:
        return sk
    s2 = copy.copy(sk)
    s2._sweep_flips = {n for n in flips if 0 <= n < len(sk.arcs)}
    return s2


def unsettled_arcs(sk: Sketch) -> list[int]:
    """Arcs whose sweep is not settled by a tangent line at an endpoint."""
    P = sk.points
    key = lambda pid: (round(P[pid][0], 9), round(P[pid][1], 9))  # noqa: E731
    out = []
    for n, (a, c, ctr) in enumerate(sk.arcs):
        if n in sk.construction_arcs or n in sk.arc_construction or key(a) == key(c) or n in sk.arc_starts:
            continue
        cx, cy = P[ctr]
        tangent = False
        for e in (a, c):
            for l1, l2 in sk.lines:
                if key(e) not in (key(l1), key(l2)):
                    continue
                o = l2 if key(e) == key(l1) else l1
                dx, dy = P[e][0] - P[o][0], P[e][1] - P[o][1]
                rx, ry = P[e][0] - cx, P[e][1] - cy
                length = math.hypot(dx, dy) * math.hypot(rx, ry)
                if length and abs(dx * rx + dy * ry) <= 1e-6 * length:
                    tangent = True
        if not tangent:
            out.append(n)
    return out


def _record_lines(ents: list, raw_ids: list, points: dict) -> list:
    """The line at each position of the sketch's list of curve records, by which newer files name
    lines in dimensions: (first end, last end, whether it lies on a model edge, whether it is
    construction), None for a curve that is no line read."""
    out = []
    for tag, _cid, a, c, flag, tail in (x for x in ents if x[0] in "SE"):
        pa, pc = (raw_ids[k] if k < len(raw_ids) else None for k in (a, c))
        read = tail[1] != 0xFFFE and None not in (pa, pc) and pa != pc and pa in points and pc in points
        out.append((pa, pc, tag == "E", flag == 0) if read else None)
    return out


def _record_circles(ents: list, raw_ids: list, points: dict) -> list:
    """The circles and arcs of the same list, which dimensions number by themselves: (centre, first
    end, whether it lies on a model edge), None where one is not read or its ends are not as far
    from its centre."""
    out = []
    for tag, _cid, a, c, _flag, tail in (x for x in ents if x[0] in "SE" and x[5][1] == 0xFFFE):
        ids = [raw_ids[k] if k < len(raw_ids) else None for k in (tail[0], a, c)]
        read = all(q in points for q in ids)
        if read:
            r, r2 = (math.dist(points[ids[0]], points[q]) for q in ids[1:])
            read = r > 1e-9 and abs(r - r2) < 1e-9
        out.append((ids[0], ids[1], tag == "E") if read else None)
    return out


def _construction_rounds(sk: Sketch, ents: list, raw_ids: list) -> None:
    """Add the construction circles and arcs only a curve record holds: the points' own list of
    curves leaves some out. They bound no profile, but dimensions and relations name them. Each
    gets the number that list would give it, where the other curves' numbers say how it counts."""
    P = sk.points
    near = lambda p, q: math.dist(P[p], P[q]) < 1e-9  # noqa: E731
    same = lambda one, two: all(any(near(p, q) for q in two) for p in one) and all(any(near(p, q) for p in one) for q in two)  # noqa: E731

    def drawn(ends, pk):
        if pk is None:
            return next((f"l{n + 1}" for n, ln in enumerate(sk.lines) if set(ln) == set(ends)), None)
        if ends[0] == ends[1]:
            r = math.dist(P[pk], P[ends[0]])
            return next((f"c{n + 1}" for n, (c, radius) in enumerate(sk.circles) if near(c, pk) and abs(radius - r) < 1e-9), None)
        return next((f"a{n + 1}" for n, (a, c, ctr) in enumerate(sk.arcs) if near(ctr, pk) and same((a, c), ends)), None)
    number = {}
    for (kind, h), cid in sk.curve_of.items():
        number.setdefault((kind, cid), h)
    steps, new = Counter(), []
    for tag, rid, a, c, flag, tail in (x for x in ents if x[0] == "S"):
        rounded = tail[1] == 0xFFFE
        ids = [raw_ids[k] if k < len(raw_ids) else None for k in ((a, c, tail[0]) if rounded else (a, c))]
        if any(q not in P for q in ids) or not rounded and ids[0] == ids[1]:
            continue
        ends, pk = tuple(ids[:2]), ids[2] if rounded else None
        if rounded:
            r, r2 = (math.dist(P[pk], P[q]) for q in ends)
            if r < TOL or abs(r - r2) >= 1e-9:
                continue
        cid, kind = drawn(ends, pk), "arc" if rounded else "line"
        if cid:
            if (kind, cid) in number:
                steps[number[kind, cid] - rid] += 1
        elif rounded and flag == 0:
            if ends[0] == ends[1]:
                sk.circles.append((pk, r))
                sk.construction_circles.add(len(sk.circles) - 1)
                cid = f"c{len(sk.circles)}"
            else:
                sk.arcs.append((*ends, pk))
                sk.construction_arcs.add(len(sk.arcs) - 1)
                cid = f"a{len(sk.arcs)}"
            new.append((rid, cid))
    if steps:
        step = max(steps, key=lambda d: (steps[d], -abs(d), d))
        for rid, cid in new:
            if 0 <= rid + step <= 0xFFFF:
                sk.curve_of.setdefault(("arc", rid + step), cid)


def _segment(b: bytes, h: int, k: int) -> tuple:
    """(segment number, whether it runs anticlockwise) of the curve record with its head at h."""
    return struct.unpack_from("<I", b, h - 8)[0] if h >= 8 else 0, struct.unpack_from("<i", b, k + 16)[0] != -1


def _point_mark(b: bytes, k: int) -> bool:
    """Whether a point's x and y follow the u16 at `k`. It is mostly `1E 00`; in others some of the
    three bits above the lowest two are clear (`0E`, `12`, `1A`, `16`). A curve record has its
    first end there."""
    if k + 18 > len(b) or b[k] & 0xE3 != 2 or b[k + 1] or _curve_starts_at_30(b, k):
        return False
    return b[k] == 0x1E or all(v == 0 or 1e-30 < abs(v) < 1000 for v in struct.unpack_from("<dd", b, k + 2))


def _unattached_points(b: bytes, s: int, e: int) -> set:
    """Ids whose first record, one of those `_entities` reads, refers to no other object: it has `00 00`
    where the record of a model vertex or of the origin has the object's class."""
    first = {}
    for m in re.finditer(rb"(.{4})\xff\xff[\x00-\x40]\x00[\x01-\x08]\xff{8}\x00\x00\x80\xbf.{16}\x80\xbf(..)", b[max(s - 4, 0):e], re.S):
        first.setdefault(int.from_bytes(m[1], "little"), m[2] == b"\x00\x00")
    return {pid for pid, plain in first.items() if plain}


def _entities(b: bytes, s: int, e: int, edges: bool = False, numbers: list | None = None) -> list:
    """A sketch's point and curve records in order. Ported from cadkit-kernel
    crates/ck-sldprt/src/sketch.rs `entities` (MIT OR Apache-2.0). Each record is a u32 id, then
    `FF FF <schema u8 <= 40> 00 <version 1..8> FF*8`, `00 00 80 BF` and, 20 bytes on, `80 BF`; then
    after the first `F0 3F` (and 8 zero bytes in newer streams) either a point (`_point_mark`, x, y) or
    a curve (u16 first end, u16 last end, u16 flag, 0 = construction; then i32 sense at +16 and six
    u16 at +20, the first an arc's or circle's centre where the second is `FFFE`). A point whose
    record refers to another object (a class tag or declaration where plain records have
    `00 00`) has its coordinates further on. The ends and the centre are positions in the
    sketch's list of point records, not point ids.
    A curve on a model edge refers to that edge in the same way, with its ends further on: past an
    `F0 3F` (and 8 zero bytes in newer streams), a zero flag and a -1.0 eight bytes on, as in a
    plain construction curve. Such a record counts as a point not located, unless `edges` asks for it as "E".
    Returns ("P", id, x, y, located) and ("S" or "E", id, a, c, flag, tail) tuples. `numbers` is given
    each such curve's segment number, the u32 before its id, which the region records name it by, and
    whether an arc or circle runs anticlockwise (the i32 sense is 1, else -1); a record drawn in a line
    style of its own (`FF*4 <u16> FF FF` for the FF*8) is read with either."""
    heads = []
    i = max(s, 4)
    while True:
        i = b.find(b"\xff\xff", i, e)
        if i < 0 or i + 13 > e:
            break
        if b[i + 2] <= 0x40 and b[i + 3] == 0 and 1 <= b[i + 4] <= 8 and b[i + 5:i + 9] == b[i + 11:i + 13] * 2 == b"\xff" * 4 \
                and (b[i + 9:i + 11] == b"\xff\xff" or (edges or numbers is not None) and b[i + 10] == 0):
            heads.append(i)
            i += 13
        else:
            i += 1
    w = wo = 0
    for h in heads:
        r = b.find(b"\xf0?", h + 13, min(h + 4096, len(b)))
        if r < 0:
            continue
        if b[r + 2:r + 4] == b"\x1e\x00":
            wo += 1
        elif b[r + 2:r + 10] == bytes(8) and b[r + 10:r + 12] == b"\x1e\x00":
            w += 1
    zeros = w >= wo if w + wo else True
    out = []
    for n, h in enumerate(heads):
        end = min(heads[n + 1] if n + 1 < len(heads) else len(b), h + 4096)
        if b[h + 13:h + 17] != b"\x00\x00\x80\xbf" or b[h + 33:h + 35] != b"\x80\xbf":
            continue
        pid = struct.unpack_from("<I", b, h - 4)[0]
        if b[h + 35:h + 37] != b"\x00\x00":
            o, found = h + 35, None
            while found is None:
                o = b.find(b"\xf0?", o, end)
                if o < 0:
                    break
                k = o + 2 + (8 if zeros else 0)
                if (not zeros or b[o + 2:o + 10] == bytes(8)) and b[k:k + 2] == b"\x1e\x00" and k + 18 <= len(b):
                    x, y = struct.unpack_from("<dd", b, k + 2)
                    if math.isfinite(x) and math.isfinite(y):
                        found = (x, y)
                o += 1
            r = h + 35 if edges and found is None else -1
            while r >= 0 and (r := b.find(b"\xf0?" + bytes(8 if zeros else 0), r, end)) >= 0:
                k = r + (10 if zeros else 2)
                if k + 32 <= len(b) and b[k + 4:k + 6] == bytes(2) and b[k + 8:k + 16] == struct.pack("<d", -1.0):
                    out.append(("E", pid, *struct.unpack_from("<HHH", b, k), struct.unpack_from("<6H", b, k + 20)))
                    if numbers is not None:
                        numbers.append(_segment(b, h, k))
                    break
                r += 2
            if r < 0:
                out.append(("P", pid, *(found or (0.0, 0.0)), found is not None))
            continue
        r = b.find(b"\xf0?", h + 13, end)
        if r < 0:
            continue
        k = r + 2
        if zeros:
            if b[k:k + 8] != bytes(8):
                continue
            k += 8
        if _point_mark(b, k):
            x, y = struct.unpack_from("<dd", b, k + 2)
            if math.isfinite(x) and math.isfinite(y):
                out.append(("P", pid, x, y, True))
        elif k + 32 <= len(b):
            a, c, flag = struct.unpack_from("<HHH", b, k)
            out.append(("S", pid, a, c, flag, struct.unpack_from("<6H", b, k + 20)))
            if numbers is not None:
                numbers.append(_segment(b, h, k))
    return out


def _holds_the_reading(sk: Sketch, lines: list, arcs: list, circles: list, one_ended: int) -> bool:
    """Whether curves from the records join every two points that a line or arc read from the
    points' handles joins, and are at least one more for each line that has one end there. The kind
    may differ: a handle's class can be taken for its neighbour's, and an arc with one end named
    looks like a circle, where a record with a centre as far from both ends is an arc."""
    pairs = {frozenset(c[:2]) for c in (*lines, *arcs)}
    return (all(frozenset(c[:2]) in pairs for c in (*sk.lines, *sk.arcs))
            and len(arcs) + len(circles) >= len(sk.circles)
            and len(lines) + len(arcs) + len(circles) >= len(sk.lines) + len(sk.arcs) + len(sk.circles) + one_ended)


def _add_missing(sk: Sketch, points: dict, lines: list, arcs: list, circles: list, cons: set, partial: dict) -> bool:
    """Add the curves of the records that the points' handles did not give. False, with nothing
    added, where a curve is of another kind there."""
    pairs = lambda curves: {frozenset(c[:2]) for c in curves}  # noqa: E731
    near = lambda c, r, d, q: math.dist(sk.points[c], points[d]) < TOL and abs(r - q) < TOL  # noqa: E731
    other = [n for n, (c, r) in enumerate(sk.circles) if not any(near(c, r, d, q) for d, q in circles)]
    new = [x for x in circles if not any(near(c, r, *x) for c, r in sk.circles)]
    if not pairs(sk.lines) <= pairs(lines) or not pairs(sk.arcs) <= pairs(arcs):
        return False
    if other:   # one circle round another point: the record names its centre, the handle only a point on it
        if len(other) != 1 or len(new) != 1 or not pairs(arcs) <= pairs(sk.arcs):
            return False
        sk.circles[other[0]] = new.pop()
    have, had_arcs = pairs(sk.lines), pairs(sk.arcs)
    ends = {cid: ps[0] for cid, ps in partial.items() if len(ps) == 1 and ("line", cid) not in sk.curve_of}
    for n, ln in enumerate(lines):
        if frozenset(ln) in have:
            continue
        have.add(frozenset(ln))
        if n in cons:
            sk.construction.add(len(sk.lines))
        sk.lines.append(ln)
        own = [cid for cid, p in ends.items() if p in ln]
        if len(own) == 1:   # (the line this end belongs to: its number stays the handle's)
            sk.curve_of[("line", own[0])] = f"l{len(sk.lines)}"
            del ends[own[0]]
    sk.arcs.extend(a for a in arcs if frozenset(a[:2]) not in had_arcs)
    sk.circles.extend(new)
    for p, xy in points.items():
        sk.points.setdefault(p, xy)
    return True


def _curves_from_records(b: bytes, sk: Sketch, s: int, e: int, partial: dict | None = None) -> None:
    """Where reading the curves from the points' handles leaves some unread (none read, an arc
    with no centre, a curve with too many points), the sketch's curve records are read instead
    (after cadkit-kernel crates/ck-sldprt/src/sketch.rs `build_sketch`, MIT OR Apache-2.0): each
    names its ends, and an arc or circle its centre, as positions in the point list. Kept only
    where every record reads: its points located, an arc's ends as far from its centre.
    Where the only thing wrong is lines with one end, the records also have to hold every curve
    read, and one that starts at each such end; the ends are looked for among the free points
    otherwise (`_complete_one_ended`). What was read then stays, with its numbers, and only the
    curves it lacks are added, unless a record has another kind for one. `partial`: the points of
    each line that has not two ends."""
    bad = [pr for pr in sk.problems if re.fullmatch(r"arc \d+: no centre found .*|(line|arc) \d+ has \d+ (end )?points", pr)]
    one_ended = lambda pr: bool(re.fullmatch(r"line \d+ has 1 end points", pr))  # noqa: E731
    settled = bool(sk.lines or sk.arcs or sk.circles) and all(one_ended(pr) for pr in bad)
    if settled and not bad or sk.ellipses or sk.conics:
        return
    ents = _entities(b, s, e)
    pts = [x for x in ents if x[0] == "P"]
    segs = [x for x in ents if x[0] == "S" and x[1] != 0xFFFFFFFF]
    if not segs:
        return
    n = len(pts)
    lines, arcs, circles, cons, curve_of, points = [], [], [], set(), {}, dict(sk.points)
    dropped = []

    first = {}
    for k, x in enumerate(pts):
        first.setdefault(x[1], k)   # (an id can be written twice; the first record is the sketch's point)

    def pid(k):
        if k >= n or not pts[k][4] or pts[k][1] == 0xFFFFFFFF or first[pts[k][1]] != k:
            return None
        points[pts[k][1]] = (pts[k][2], pts[k][3])
        return pts[k][1]
    for _t, cid, a, c, flag, tail in segs:
        if flag > 1 or a >= n or c >= n or cid > 0xFFFF:
            return          # a record of this shape that isn't one of the sketch's curves: don't trust the set
        pa, pc = pid(a), pid(c)
        if pa is None or pc is None:
            return
        P = points
        if tail[1] == 0xFFFE:   # an arc or a circle: its centre first
            pk = pid(tail[0])
            if pk is None or pk in (pa, pc):
                return
            r = math.hypot(P[pk][0] - P[pa][0], P[pk][1] - P[pa][1])
            if r < TOL or abs(math.hypot(P[pk][0] - P[pc][0], P[pk][1] - P[pc][1]) - r) > 1e-6 * max(r, 1e-3):
                return
            if flag == 0:
                dropped.append(f"construction arc {cid}")
                continue
            if pa == pc:
                circles.append((pk, r))
                curve_of[("arc", cid)] = f"c{len(circles)}"
            else:
                arcs.append((pa, pc, pk))
                curve_of[("arc", cid)] = f"a{len(arcs)}"
        elif splines.is_record(tail):
            continue        # (a spline: read by itself, `splines.read`)
        elif a == c:
            return          # an ellipse (its axis points listed): not read here
        else:
            if math.hypot(P[pa][0] - P[pc][0], P[pa][1] - P[pc][1]) < TOL:
                return
            lines.append((pa, pc))
            if flag == 0:
                cons.add(len(lines) - 1)
            curve_of[("line", cid)] = f"l{len(lines)}"
    if not (lines or arcs or circles):
        return
    if settled:
        if not _holds_the_reading(sk, lines, arcs, circles, len(bad)):
            return
        if _add_missing(sk, points, lines, arcs, circles, cons, partial or {}):
            sk.problems = [pr for pr in sk.problems if pr not in bad]
            return
    sk.points, sk.lines, sk.arcs, sk.circles = points, lines, arcs, circles
    sk.construction, sk.curve_of = cons, curve_of
    sk.problems = [pr for pr in sk.problems if pr not in bad]
    sk.dropped.extend(dropped)


def _recover_closed_record_profile(b: bytes, sk: Sketch, s: int, e: int) -> None:
    """Recover a closed normal contour when point handles produced only a partial sketch.

    Older streams can contain a separate, stale/auxiliary curve population alongside the
    active profile. Use only located, non-construction curve records, and only when that entire
    population is non-degenerate and forms closed components. Existing handle geometry must
    either match this population or already be marked as construction. The curve-record ids stay
    in `srec_of`; they are a separate namespace from point-handle ids in `curve_of`.
    """
    if any(re.fullmatch(r"line \d+ has 1 end points", pr) for pr in sk.problems) or sk.ellipses or sk.conics:
        return
    degree_now: dict[int, int] = {}
    for i, (a, c) in enumerate(sk.lines):
        if i in sk.construction:
            continue
        degree_now[a] = degree_now.get(a, 0) + 1
        degree_now[c] = degree_now.get(c, 0) + 1
    for i, (a, c, _ctr) in enumerate(sk.arcs):
        if i in sk.construction_arcs:
            continue
        degree_now[a] = degree_now.get(a, 0) + 1
        degree_now[c] = degree_now.get(c, 0) + 1
    has_circle = any(i not in sk.construction_circles for i in range(len(sk.circles)))
    if (degree_now and all(n == 2 for n in degree_now.values())) or (not degree_now and has_circle):
        return

    ents = _entities(b, s, e)
    pts = [x for x in ents if x[0] == "P"]
    first: dict[int, int] = {}
    for i, x in enumerate(pts):
        first.setdefault(x[1], i)

    def point(pos: int):
        if pos >= len(pts):
            return None
        x = pts[pos]
        if not x[4] or x[1] == 0xFFFFFFFF or first.get(x[1]) != pos:
            return None
        return x[1]

    lines, arcs, circles = [], [], []
    record_ids: set[tuple[str, int]] = set()
    record_data: dict[tuple[str, int], tuple[int, int, tuple]] = {}
    degree: dict[int, int] = {}
    for ent in ents:
        if ent[0] != "S" or ent[4] != 1:
            continue
        _tag, cid, a, c, flag, tail = ent
        if cid == 0xFFFFFFFF or cid > 0xFFFF:
            return
        pa, pc = point(a), point(c)
        if pa is None or pc is None:
            return
        if tail[1] == 0xFFFE:
            pk = point(tail[0])
            if pk is None or pk in (pa, pc):
                return
            r = math.dist(sk.points[pk], sk.points[pa])
            if r < TOL or abs(math.dist(sk.points[pk], sk.points[pc]) - r) > 1e-6 * max(r, 1e-3):
                return
            if pa == pc:
                key = ("arc", cid)
                if key in record_ids:
                    return
                record_ids.add(key)
                record_data[key] = (a, c, tail)
                circles.append((pk, r))
            else:
                key = ("arc", cid)
                if key in record_ids:
                    return
                record_ids.add(key)
                record_data[key] = (a, c, tail)
                arcs.append((pa, pc, pk))
                degree[pa] = degree.get(pa, 0) + 1
                degree[pc] = degree.get(pc, 0) + 1
        else:
            if a == c or math.dist(sk.points[pa], sk.points[pc]) < TOL:
                return
            key = ("line", cid)
            if key in record_ids:
                return
            record_ids.add(key)
            record_data[key] = (a, c, tail)
            lines.append((pa, pc))
            degree[pa] = degree.get(pa, 0) + 1
            degree[pc] = degree.get(pc, 0) + 1
    if not record_ids or (degree and any(n != 2 for n in degree.values())):
        return
    if not degree and not circles:
        return

    # Segment flags are read later. A handle can already have supplied a
    # construction line that is absent from the closed normal record set.
    # Preserve it only when a straight record explicitly marks the same
    # endpoints as construction and no normal record contradicts that flag.
    construction_pairs, normal_pairs = set(), set()
    for ent in ents:
        if ent[0] != "S" or ent[5][1] == 0xFFFE or ent[4] not in (0, 1):
            continue
        a, c = point(ent[2]), point(ent[3])
        if a is not None and c is not None and a != c:
            (normal_pairs if ent[4] == 1 else construction_pairs).add(frozenset((a, c)))
    construction_pairs -= normal_pairs

    def token_index(token: str, prefix: str, count: int):
        if not token.startswith(prefix) or not token[len(prefix):].isdigit():
            return None
        i = int(token[len(prefix):]) - 1
        return i if 0 <= i < count else None

    # Refuse a replacement if it would discard any real handle geometry. Carry construction
    # curves across unchanged, remapping their solidcraft indexes after the recovered contours.
    aliases: dict[tuple[str, int], str] = {}
    keep_lines, keep_arcs, keep_circles = [], [], []
    keep_construction, keep_construction_arcs, keep_construction_circles = set(), set(), set()
    for key, token in sk.curve_of.items():
        kind, _hid = key
        if token.startswith("l"):
            i = token_index(token, "l", len(sk.lines))
            if i is None:
                return
            edge = sk.lines[i]
            hit = next((n for n, (a, c) in enumerate(lines) if set(edge) == {a, c}), None)
            if hit is not None:
                aliases[key] = f"l{hit + 1}"
            elif i in sk.construction or frozenset(edge) in construction_pairs:
                keep_lines.append(edge)
                keep_construction.add(len(lines) + len(keep_lines) - 1)
                aliases[key] = f"l{len(lines) + len(keep_lines)}"
            else:
                return
        elif token.startswith("a"):
            i = token_index(token, "a", len(sk.arcs))
            if i is None:
                return
            edge = sk.arcs[i]
            hit = next((n for n, (a, c, ctr) in enumerate(arcs)
                        if {edge[0], edge[1]} == {a, c} and (edge[2] == ctr or
                            math.dist(sk.points[edge[2]], sk.points[ctr]) <= TOL)), None)
            if hit is not None:
                aliases[key] = f"a{hit + 1}"
            elif i in sk.construction_arcs:
                keep_arcs.append(edge)
                keep_construction_arcs.add(len(arcs) + len(keep_arcs) - 1)
                aliases[key] = f"a{len(arcs) + len(keep_arcs)}"
            else:
                return
        elif token.startswith("c"):
            i = token_index(token, "c", len(sk.circles))
            if i is None:
                return
            circle = sk.circles[i]
            hit = next((n for n, (ctr, radius) in enumerate(circles)
                        if circle[0] == ctr and abs(circle[1] - radius) <= 1e-6 * max(radius, 1e-3)), None)
            if hit is not None:
                aliases[key] = f"c{hit + 1}"
            elif i in sk.construction_circles:
                keep_circles.append(circle)
                keep_construction_circles.add(len(circles) + len(keep_circles) - 1)
                aliases[key] = f"c{len(circles) + len(keep_circles)}"
            else:
                return
        else:
            return

    sk.lines = lines + keep_lines
    sk.arcs = arcs + keep_arcs
    sk.circles = circles + keep_circles
    sk.construction = keep_construction
    sk.construction_arcs = keep_construction_arcs
    sk.construction_circles = keep_construction_circles
    sk.curve_of = aliases
    for kind, cid in record_ids:
        a_pos, c_pos, tail = record_data[(kind, cid)]
        a, c = point(a_pos), point(c_pos)
        if kind == "line":
            # Curve-record ids are kept in their own namespace for dimensions/relations.
            sk.srec_of[(kind, cid)] = f"l{next(n for n, edge in enumerate(lines) if set(edge) == {a, c}) + 1}"
        else:
            ctr = point(tail[0])
            if a == c:
                sk.srec_of[(kind, cid)] = f"c{next(n for n, (p, _r) in enumerate(circles) if p == ctr) + 1}"
            else:
                sk.srec_of[(kind, cid)] = f"a{next(n for n, edge in enumerate(arcs) if set(edge[:2]) == {a, c} and edge[2] == ctr) + 1}"


_SEGMENT = re.compile(rb"\xff\xff\x1f\x00", re.S)


def _read_segments(b: bytes, sk: Sketch, s: int, e: int, partial: dict, old: bool = False) -> None:
    """Construction lines, from the sketch's segment records: the same header as a point's but
    no coordinates; u32 curve id before `FF FF 1F 00`, then after `F0 3F` (2015+: and 8 zero
    bytes) the start and end point reference and a flag, 0 for construction geometry.
    A construction line whose ends are points on no curve (a centre rectangle's diagonals) has
    no handles in its points, so it is only found here; one already read is marked.
    The two references number points differently by file age (F-039). In 2015+ files they are
    `point id - 1`; in pre-2015 files (`old`) they are positions in the sketch's point-record
    list, the same numbering the curve records use (see `_entities`). Checked on several pre-2015
    sketches: every normal record then names a line already read from the point handles, and the
    construction records name real centrelines. Either way a sketch's records are used only when
    at least half of its normal records, and at least two, give the ends of a line or arc already
    read, so a misread numbering reads nothing rather than inventing geometry."""
    pos2id = None
    if old:
        # pre-2015: the references are positions in the point-record list; an id written twice
        # (its first record is the sketch's point) maps only from its first position.
        pts = [x for x in _entities(b, s, e) if x[0] == "P"]
        first: dict = {}
        for n, x in enumerate(pts):
            first.setdefault(x[1], n)
        pos2id = [pts[n][1] if pts[n][1] != 0xFFFFFFFF and first[pts[n][1]] == n else None
                  for n in range(len(pts))]
    segs = []
    for m in _SEGMENT.finditer(b, s, e):
        i = m.start()
        if i < s + 4:
            continue
        cid = struct.unpack_from("<I", b, i - 4)[0]
        if cid > 0xFFFF:   # (curve ids and point ids are numbered apart: a curve can share a point's id)
            continue
        j = b.find(b"\xf0\x3f", i, i + 80)
        if j < 0:
            continue
        k = j + 2 + (8 if b[j + 2:j + 10] == bytes(8) else 0)   # (older files: start, end, flag can't all be 0)
        if b"\x1e\x00" in (b[j + 2:j + 4], b[j + 10:j + 12]) and not _curve_starts_at_30(b, k):
            continue      # a point record: its coordinates follow `1E 00`
        if k + 6 > len(b):
            continue
        a, c, flag = struct.unpack_from("<HHH", b, k)
        if pos2id is not None:
            if a >= len(pos2id) or c >= len(pos2id) or pos2id[a] is None or pos2id[c] is None:
                continue
            segs.append((cid, pos2id[a], pos2id[c], flag))
        else:
            segs.append((cid, a + 1, c + 1, flag))
    pairs = {frozenset(ln) for ln in sk.lines} | {frozenset(ar[:2]) for ar in sk.arcs}
    normal = [frozenset((a, c)) for _cid, a, c, f in segs if f == 1]
    good = sum(1 for pr in normal if pr in pairs)
    if good < 2 or 2 * good < len(normal):
        return segs, 0
    construction_pairs = {frozenset((a, c)) for _cid, a, c, f in segs
                          if f == 0 and a != c} - set(normal)
    sk.construction.update(n for n, edge in enumerate(sk.lines) if frozenset(edge) in construction_pairs)
    sk.arc_construction.update(n for n, arc in enumerate(sk.arcs) if frozenset(arc[:2]) in construction_pairs)
    if pos2id is not None:
        # pre-2015: a segment record's curve id and a point handle's curve id are numbered apart,
        # so a record is matched to an already-read line by its end points, not its id.
        by_pair = {frozenset(ln): n for n, ln in enumerate(sk.lines)}
        for cid, a, c, flag in segs:
            if a == c or a not in sk.points or c not in sk.points or math.dist(sk.points[a], sk.points[c]) < TOL:
                continue
            pr = frozenset((a, c))
            if pr in by_pair:
                if flag == 0:
                    sk.construction.add(by_pair[pr])
                continue
            hit = next((h for h, ps in partial.items() if set(ps) <= {a, c}), None)
            if hit is None and flag != 0:
                continue   # a normal line the point handles did not read; the handles are the source
            sk.lines.append((a, c))
            by_pair[pr] = len(sk.lines) - 1
            if ("line", cid) not in sk.curve_of:   # (don't overwrite a point handle's curve id)
                sk.curve_of[("line", cid)] = f"l{len(sk.lines)}"
            if hit is not None:
                sk.problems = [p for p in sk.problems if p != f"line {hit} has {len(partial[hit])} end points"]
                del partial[hit]
            if flag == 0:
                sk.construction.add(len(sk.lines) - 1)
        return segs, 0
    # Segment ids can be one ahead of the point handles' curve ids. Decide using
    # normal segments with matching endpoints before interpreting construction flags.
    def line_at(cid):
        curve = sk.curve_of.get(("line", cid), "")
        if not curve.startswith("l"):
            return None
        n = int(curve[1:]) - 1
        return n if 0 <= n < len(sk.lines) else None

    def hits(shift):
        return sum(1 for cid, a, c, flag in segs if flag == 1 and cid >= shift
                   and line_at(cid - shift) is not None
                   and frozenset(sk.lines[line_at(cid - shift)]) == frozenset((a, c)))

    if hits(1) > hits(0):
        for cid, _a, _c, flag in segs:
            if flag != 0 or cid < 1 or any(other == cid and f != 0 for other, _, _, f in segs):
                continue
            n = line_at(cid - 1)
            if n is not None and frozenset(sk.lines[n]) not in normal:
                sk.construction.add(n)
        return segs, 1
    for cid, a, c, flag in segs:
        if a == c or a not in sk.points or c not in sk.points or math.dist(sk.points[a], sk.points[c]) < TOL:
            continue
        key = ("line", cid)
        if key in sk.curve_of:
            n = int(sk.curve_of[key][1:]) - 1
            if flag == 0 and sk.curve_of[key][0] == "l" and set(sk.lines[n]) == {a, c}:
                sk.construction.add(n)
            continue
        if cid in partial and set(partial[cid]) <= {a, c}:
            # a line read with one end only (its other end a point on no curve, e.g. the origin)
            sk.lines.append((a, c))
            sk.curve_of[key] = f"l{len(sk.lines)}"
            sk.problems = [pr for pr in sk.problems if pr != f"line {cid} has {len(partial[cid])} end points"]
            if flag == 0:
                sk.construction.add(len(sk.lines) - 1)
            continue
        if flag != 0 or any(set(ln) == {a, c} for ln in sk.lines):
            continue
        sk.lines.append((a, c))
        sk.construction.add(len(sk.lines) - 1)
        sk.curve_of[key] = f"l{len(sk.lines)}"
    return segs, 0


def _complete_one_ended(sk: Sketch, partial: dict, segs: list, shift: int) -> None:
    """Complete an unambiguous one-ended line from free points and its relations."""
    eps = 1e-7
    pending = [(cid, ps[0]) for cid, ps in partial.items()
               if len(ps) == 1 and f"line {cid} has 1 end points" in sk.dropped
               and ("line", cid) not in sk.curve_of
               and (not shift or not any(c == cid + shift and f == 0 for c, _a, _b, f in segs))]

    def busy():
        ids = {p for line in sk.lines for p in line}
        ids.update(p for arc in sk.arcs for p in arc)
        ids.update(c for c, _r in sk.circles)
        ids.update(p for ellipse in sk.ellipses for p in ellipse[:2])
        ids.update(p for conic in sk.conics for p in conic[:3])
        return ids

    def direction(cid):
        return next((kind for kind, groups in sk.relations if kind in (4, 5)
                     and any(("line", cid) in group for group in groups)), None)

    def open_end(pid):
        xy = sk.points[pid]
        ends = [p for line in sk.lines for p in line] + [p for arc in sk.arcs for p in arc[:2]]
        return sum(p in sk.points and math.dist(sk.points[p], xy) < eps for p in ends) == 1

    for along in (True, False):
        while pending:
            done = None
            for n, (cid, end) in enumerate(pending):
                if end not in sk.points:
                    continue
                way = direction(cid)
                if along != (way is not None):
                    continue
                pe = sk.points[end]
                used = busy()
                candidates = [p for p, xy in sk.points.items() if p not in used and math.dist(xy, pe) > eps]
                if way is not None:
                    axis = 1 if way == 4 else 0
                    candidates = [p for p in candidates if abs(sk.points[p][axis] - pe[axis]) < eps]
                    if len(candidates) > 1:
                        candidates = [p for p in candidates if sk.point_flags.get(p, 0)]
                else:
                    candidates = [p for p in candidates if sk.point_flags.get(p, 0)]
                if len(candidates) > 1:
                    at_open = [p for p in candidates if open_end(p)]
                    if len(at_open) == 1:
                        candidates = at_open
                if len(candidates) == 1:
                    done = n, cid, end, candidates[0]
                    break
            if done is None:
                break
            n, cid, end, other = done
            constr_end = (any(f == 0 and other in (a, b) for _c, a, b, f in segs)
                         and not any(f != 0 and other in (a, b) for _c, a, b, f in segs))
            if constr_end:
                sk.construction.add(len(sk.lines))
            sk.lines.append((end, other))
            sk.curve_of[("line", cid)] = f"l{len(sk.lines)}"
            note = f"line {cid} has 1 end points"
            sk.dropped = [p for p in sk.dropped if p != note]
            del pending[n]


_DIM_CLASSES = ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist", "sgCircleDim", "sgPntLineDist",
                "sgLLDist", "sgAnglDim", "sgSkOffsetDim")


def _parameter_records(b: bytes, s: int, e: int) -> list:
    """Named D… parameter records in a sketch, including repetitions after a dimension's first."""
    out = []
    for m in re.finditer(rb"\xff\xfe\xff([\x01-\x20])", b[s:e]):
        j = s + m.start()
        nm = b[j + 4:j + 4 + 2 * b[j + 3]].decode("utf-16le", "replace")
        if re.fullmatch(r"D\d+", nm):
            out.append((j, nm))
    return out


def _recover_axis_operands(b: bytes, sk: Sketch, s: int, e: int) -> None:
    """A symmetric relation whose axis line names no line read can reference the sketch's own
    X or Y axis — a built-in entity, not stored with the sketch's curves. The axis is taken only
    when the relation's own points mirror in it exactly (and in only one of the two axes); it is
    emitted as a construction line through the origin, its extent spanning the sketch (the
    constraint targets the infinite axis; the segment's length changes nothing)."""
    order = sk.point_order or list(sk.points)
    P = sk.points

    def rp(h, mode):
        if mode == "offset":
            pid = h + 1
        elif mode == "direct":
            pid = h
        elif mode == "position":
            pid = order[h] if h < len(order) else None
        elif mode == "rawpos":
            pid = sk.raw_point_ids[h] if h < len(sk.raw_point_ids) else None
        else:
            pid = order[h - 1] if 0 < h <= len(order) else None
        return pid if pid is not None and pid in P else None
    for t, groups in sk.relations:
        if t != 11:
            continue
        for g in groups:
            lns = [h for k, h in g if k == "line"]
            pts = [h for k, h in g if k == "point"]
            if len(lns) != 1 or len(pts) != 2:
                continue
            hid = lns[0]
            if any(("line", hid + d) in sk.curve_of for d in (0, 1, -1)):
                continue
            axes = set()
            for mode in ("offset", "direct", "position", "position1", "rawpos"):
                a, c = rp(pts[0], mode), rp(pts[1], mode)
                if a is None or c is None or a == c:
                    continue
                pa, pb = P[a], P[c]
                if abs(pa[1] + pb[1]) < 1e-9 and abs(pa[0] - pb[0]) < 1e-9 and (abs(pa[0]) > 1e-9 or abs(pa[1]) > 1e-9):
                    axes.add("x")
                if abs(pa[0] + pb[0]) < 1e-9 and abs(pa[1] - pb[1]) < 1e-9 and (abs(pa[0]) > 1e-9 or abs(pa[1]) > 1e-9):
                    axes.add("y")
            if len(axes) != 1:
                continue
            axis = axes.pop()
            span = max((max(abs(v[0]), abs(v[1])) for v in P.values()), default=0.0) * 2 + 0.001
            ends = ((-span, 0.0), (span, 0.0)) if axis == "x" else ((0.0, -span), (0.0, span))
            ids = []
            for xy in ends:
                existing = next((q for q, v in P.items() if math.dist(v, xy) < 1e-12), None)
                if existing is None:
                    existing = max(P) + 1 if P else 1
                    sk.points[existing] = xy
                    P = sk.points
                ids.append(existing)
            sk.lines.append((ids[0], ids[1]))
            sk.construction.add(len(sk.lines) - 1)
            sk.curve_of[("line", hid)] = f"l{len(sk.lines)}"


def _recover_relation_lines(b: bytes, sk: Sketch, s: int, e: int) -> None:
    """A horizontal/vertical relation whose line handle names no line read can reference a line
    only the sketch's curve records carry. The record's line is taken only when it is exactly
    horizontal / vertical as the relation says — the relation is the file's own, so its geometry
    corroborates the handle reading — and it is added as a construction line from the file's own
    endpoints (an existing identical line is reused)."""
    want = {}
    for t, groups in sk.relations:
        if t not in (4, 5):
            continue
        for g in groups:
            for kind, hid in g:
                if kind == "line" and not any(("line", hid + d) in sk.curve_of for d in (0, 1, -1)):
                    want.setdefault(hid, set()).add(t)
    if not want:
        return
    ents = _entities(b, s, e)
    pts = [x for x in ents if x[0] == "P"]
    first: dict = {}
    for k, x in enumerate(pts):
        first.setdefault(x[1], k)

    def pid(k):
        if k >= len(pts) or not pts[k][4] or pts[k][1] == 0xFFFFFFFF or first[pts[k][1]] != k:
            return None
        return pts[k][1]
    for x in ents:
        if x[0] != "S" or x[1] not in want or x[5][1] == 0xFFFE:
            continue
        pa, pc = pid(x[2]), pid(x[3])
        if pa is None or pc is None or pa == pc or pa not in sk.points or pc not in sk.points:
            continue
        (x1, y1), (x2, y2) = sk.points[pa], sk.points[pc]
        horizontal = abs(y1 - y2) < 1e-9
        vertical = abs(x1 - x2) < 1e-9
        if not ((4 in want[x[1]] and horizontal) or (5 in want[x[1]] and vertical)):
            continue
        existing = next((m for m, (a2, c2) in enumerate(sk.lines) if {a2, c2} == {pa, pc}), None)
        if existing is None:
            sk.lines.append((pa, pc))
            sk.construction.add(len(sk.lines) - 1)
            existing = len(sk.lines) - 1
        sk.curve_of[("line", x[1])] = f"l{existing + 1}"
        want.pop(x[1], None)
        if not want:
            return


def _recover_relation_record_lines(sk: Sketch, flags: dict) -> None:
    """Recover a stored construction line only when independent relations identify it.

    Curve handles and segment records have separate numbering. Infer their offset from
    already read lines with identical endpoint IDs. Require a unique offset shared by at
    least three distinct lines, then corroborate a missing record by both a direction
    relation and a point-on-line relation to an already read line. Ambiguity leaves the
    original sketch unchanged.
    """
    known = {}
    offsets = None
    distinct = set()
    records = {h: tuple(ends[:2]) for (kind, h), ends in sk.srec_geom.items()
               if kind == "line" and len(ends) == 2}
    by_ends = {}
    for r, pair in records.items():
        by_ends.setdefault(frozenset(pair), []).append(r)
    for (kind, h), token in sk.curve_of.items():
        if kind != "line" or not token.startswith("l"):
            continue
        try:
            n = int(token[1:]) - 1
            if not 0 <= n < len(sk.lines):
                continue
            ends = frozenset(sk.lines[n])
        except ValueError:
            continue
        if any(p not in sk.points for p in sk.lines[n]):
            continue
        known[h] = sk.lines[n]
        matches = {r - h for r in by_ends.get(ends, ())}
        if matches:
            offsets = matches if offsets is None else offsets & matches
            distinct.add(ends)
    if len(distinct) < 3 or offsets is None or len(offsets) != 1:
        return
    delta = next(iter(offsets))
    order = sk.point_order or list(sk.points)

    def points_for(h):
        ids = {h, h + 1 + sk.handle_shift}
        if h < len(order):
            ids.add(order[h])
        if 0 < h <= len(order):
            ids.add(order[h - 1])
        if h < len(sk.raw_point_ids):
            ids.add(sk.raw_point_ids[h])
        return [sk.points[p] for p in ids if p in sk.points]

    def direction(ends):
        a, c = (sk.points[p] for p in ends)
        return (c[0] - a[0], c[1] - a[1])

    def on_line(p, ends):
        a = sk.points[ends[0]]
        u = direction(ends)
        length = math.hypot(*u)
        return length >= 1e-12 and abs((p[0] - a[0]) * u[1] - (p[1] - a[1]) * u[0]) <= TOL * length

    groups = [(t, g) for t, gs in sk.relations for g in gs]
    targets = sorted({h for t, g in groups if t in (7, 8) for kind, h in g
                      if kind == "line" and h not in known})
    for h in targets:
        if not 0 <= h <= 0xFFFF or ("line", h) in sk.curve_of:
            continue
        r = h + delta
        ends = records.get(r)
        if flags.get(r) != 0 or not ends or any(p not in sk.points for p in ends):
            continue
        u = direction(ends)
        lu = math.hypot(*u)
        if lu < 1e-12 or any(("sgLineHandle", h) in handles for _n, _c, _v, handles in sk.dims):
            continue
        involved = [(t, g) for t, g in groups if ("line", h) in g]
        valid = True
        incidence = False
        parallel = False
        for t, g in involved:
            others = [(kind, hid) for kind, hid in g if (kind, hid) != ("line", h)]
            if len(g) != 2 or len(others) != 1:
                valid = False
                break
            kind, hid = others[0]
            if t in (7, 8) and kind == "line" and hid in known:
                v = direction(known[hid])
                scale = lu * math.hypot(*v)
                residual = u[0] * v[1] - u[1] * v[0] if t == 7 else u[0] * v[0] + u[1] * v[1]
                if scale < 1e-24 or abs(residual) > TOL * scale:
                    valid = False
                    break
                parallel = True
            elif t == 9 and kind == "point":
                anchors = [known[ln] for k, grp in groups if k == 9 and len(grp) == 2
                           and ("point", hid) in grp for cls, ln in grp if cls == "line" and ln in known]
                candidates = [p for p in points_for(hid) if all(on_line(p, anchor) for anchor in anchors)]
                # Several point numberings can name the same intersection. Do not choose a
                # point here. Every reading consistent with the existing lines must also
                # lie on the stored line, or the new line is ambiguous.
                if not anchors or not candidates or not all(on_line(p, ends) for p in candidates):
                    valid = False
                    break
                incidence = True
            else:
                valid = False
                break
        if not (valid and incidence and parallel):
            continue
        n = next((i for i, pair in enumerate(sk.lines)
                  if i in sk.construction and frozenset(pair) == frozenset(ends)), None)
        if n is None:
            sk.lines.append(ends)
            n = len(sk.lines) - 1
            sk.construction.add(n)
        sk.curve_of[("line", h)] = f"l{n + 1}"


def _link_attachment_line(sk, handle, line):
    ids = []
    for xy in line:
        existing = next((q for q, p in sk.points.items() if math.dist(p, xy) < 1e-12), None)
        if existing is None:
            existing = max(sk.points, default=0) + 1
            sk.points[existing] = xy
        ids.append(existing)
    # Preserve an edge's existing index and construction status.
    existing = next((i for i, edge in enumerate(sk.lines) if set(edge) == set(ids)), None)
    if existing is None:
        sk.lines.append(tuple(ids))
        existing = len(sk.lines) - 1
        sk.construction.add(existing)
    sk.curve_of[("line", handle)] = f"l{existing + 1}"


def _recover_point_line_attachments(b, sk, s, e):
    """Recover a projected line from a unique attachment and its raw point record.

    Reject a second fitting line or a different plausible point numbering.
    """
    order = sk.point_order or list(sk.points)
    for _name, cls, value, handles in sk.dims:
        if cls != "sgPntLineDist" or len(handles) != 2 or not math.isfinite(value) or value <= 1e-9:
            continue
        points = [h for kind, h in handles if kind == "sgPointHandle"]
        lines = [h for kind, h in handles if kind == "sgLineHandle"]
        if len(points) != 1 or len(lines) != 1:
            continue
        h, lh = points[0], lines[0]
        if not 0 <= h < len(sk.raw_point_ids) or not 0 <= lh <= 65535:
            continue
        if ("line", lh) in sk.curve_of or ("line", lh) in sk.srec_geom:
            continue
        anchor = sk.points.get(sk.raw_point_ids[h])
        if anchor is None or not all(math.isfinite(x) for x in anchor):
            continue
        ids = {h, h + 1 + sk.handle_shift}
        if h < len(order):
            ids.add(order[h])
        if 0 < h <= len(order):
            ids.add(order[h - 1])
        alternatives = [sk.points.get(q, (0., 0.) if q == 0 else None) for q in ids]
        if h == 0:
            alternatives.append((0., 0.))
        candidates, ambiguous = [], False
        for line in _attachment_lines(b, s, e, value):
            a, c = line
            dx, dy = c[0] - a[0], c[1] - a[1]
            length = math.hypot(dx, dy)
            def distance(p):
                return abs((p[0] - a[0]) * dy - (p[1] - a[1]) * dx) / length
            if any(p is not None and math.dist(p, anchor) >= 1e-12 and
                   abs(distance(p) - value) < 1e-9 for p in alternatives):
                ambiguous = True
            if abs(distance(anchor) - value) < 1e-9 and not any(
                    (math.dist(p, a) < 1e-12 and math.dist(q, c) < 1e-12) or
                    (math.dist(p, c) < 1e-12 and math.dist(q, a) < 1e-12) for p, q in candidates):
                candidates.append(line)
        if not ambiguous and len(candidates) == 1:
            _link_attachment_line(sk, lh, candidates[0])


def _recover_attachment_lines(b: bytes, sk: Sketch, s: int, e: int) -> None:
    """An sgLLDist whose one line handle names no line read can reference projected model
    geometry: the sketch stores the dimension's attachment — the projected edge's endpoints and
    the measured value (F-038). The stored line is taken only when it is exactly parallel to the
    resolved line at exactly the saved distance, and only one stored line fits. It is added as a
    construction line from the file's own coordinates."""
    for _nm, cls, v, handles in sk.dims:
        if cls != "sgLLDist":
            continue
        lhs = [h for c, h in handles if c == "sgLineHandle"]
        if len(lhs) != 2:
            continue
        resolved = [sk.curve_of.get(("line", h)) for h in lhs]
        missing = [h for h, c in zip(lhs, resolved) if c is None]
        got = [c for c in resolved if c is not None]
        if len(missing) != 1 or len(got) != 1 or not got[0].startswith("l"):
            continue
        a, bb = sk.lines[int(got[0][1:]) - 1]
        pa, pb = sk.points[a], sk.points[bb]
        u = (pb[0] - pa[0], pb[1] - pa[1])
        lu = math.hypot(*u)
        if lu < 1e-12:
            continue
        cands = []
        for (x1, y1), (x2, y2) in _attachment_lines(b, s, e, v):
            w = (x2 - x1, y2 - y1)
            lw = math.hypot(*w)
            if lw < 1e-12 or abs(u[0] * w[1] - u[1] * w[0]) > 1e-9 * lu * lw:
                continue
            dists = [abs((p[0] - x1) * w[1] - (p[1] - y1) * w[0]) / lw for p in (pa, pb)]
            if all(abs(d - abs(v)) < 1e-9 for d in dists):
                cands.append(((x1, y1), (x2, y2)))
        cands = list(dict.fromkeys(cands))
        if len(cands) != 1:
            continue
        _link_attachment_line(sk, missing[0], cands[0])
    _recover_point_line_attachments(b, sk, s, e)


def _attachment_lines(b: bytes, s: int, e: int, v: float) -> list:
    """Projected model edges SolidWorks stored with a dimension's attachment (F-038): two
    coordinate pairs exactly 24 bytes apart, in a region that holds the dimension's value at
    least twice. Only geometry — whether a line is the dimension's target is decided by the
    caller, on an exact distance match."""
    if not v:
        return []
    needle = struct.pack("<d", v)
    hits = []
    i = s
    while True:
        i = b.find(needle, i, e)
        if i < 0:
            break
        hits.append(i)
        i += 8
    if len(hits) < 2:
        return []
    lo, hi = max(s, hits[0] - 1200), min(e, hits[-1] + 200)
    out = []
    for o in range(lo, hi - 40):
        x1 = struct.unpack_from("<d", b, o)[0]
        y1 = struct.unpack_from("<d", b, o + 8)[0]
        x2 = struct.unpack_from("<d", b, o + 24)[0]
        y2 = struct.unpack_from("<d", b, o + 32)[0]
        if (all(math.isfinite(c) and abs(c) < 10 for c in (x1, y1, x2, y2))
                and math.hypot(x2 - x1, y2 - y1) > 1e-9
                and (abs(x1) > 1e-12 or abs(y1) > 1e-12)):
            out.append(((x1, y1), (x2, y2)))
    return out


_LEGACY_DIM_POINTS = re.compile(
    rb'((?:[\x00-\xff][\x80-\xfe][\x00-\xff]{2}\xff\xff\xff\xff){2})'
    rb'\x01\x00\x01\x00\x01\x00\x00\x00\x00\x00')


def _legacy_dimension_points(b, tags, j, end, raw_points, order, points, cls, value):
    """Older dimensions can write two 8-byte point references followed by a flag trailer.

    Accept their record positions only when both point records and the saved measure
    agree with the sketch. The ordinary 12-byte handle reader remains independent.
    """
    m = _LEGACY_DIM_POINTS.search(b, j, min(end, j + 110))
    if not m:
        return []
    ids = []
    for k in range(m.start(1), m.end(1), 8):
        if tags.get(struct.unpack_from('<H', b, k)[0]) not in ('sgSketch', 'sgPointHandle'):
            return []
        h = struct.unpack_from('<H', b, k + 2)[0]
        if h >= len(raw_points) or not raw_points[h][4]:
            return []
        _kind, pid, x, y, _located = raw_points[h]
        candidates = [i for i, q in enumerate(order) if q == pid and q in points
                      and math.dist(points[q], (x, y)) < 1e-12]
        if len(candidates) != 1:
            return []
        ids.append(candidates[0])
    pa, pb = (points[order[i]] for i in ids)
    dx, dy = pb[0] - pa[0], pb[1] - pa[1]
    measure = (math.hypot(dx, dy) if cls == 'sgPntPntDist' else abs(dx)
               if cls == 'sgPntPntHorDist' else abs(dy))
    return [('sgPointHandle', i) for i in ids] if abs(measure - value) < 1e-9 else []


def _legacy_dimension_lines(b, tags, j, end, raw_points, order, sk, cls, value, records=False):
    """Resolve older line references only when one recorded pair fits the measure."""
    m = _LEGACY_DIM_POINTS.search(b, j, min(end, j + 110))
    if not m:
        return []
    refs = [(tags.get(struct.unpack_from('<H', b, k)[0]), struct.unpack_from('<H', b, k + 2)[0])
            for k in range(m.start(1), m.end(1), 8)]

    def lines(h):
        for hid in (h, h + 1):
            cid = sk.curve_of.get(('line', hid), '')
            if cid.startswith('l') and cid[1:].isdigit() and 0 < int(cid[1:]) <= len(sk.lines):
                a, c = sk.lines[int(cid[1:]) - 1]
                if a in sk.points and c in sk.points:
                    yield hid, tuple(sorted((a, c))) if records else cid, sk.points[a], sk.points[c]
        # The saved curve records have a separate numbering from the point handles.
        # Keep their original id so the writer can materialise the recorded line in
        # its dimension-only pass. The measured distance below must corroborate it.
        geom = getattr(sk, 'srec_geom', {}).get(('line', h)) if records else None
        if geom and len(geom) == 2:
            a, c = geom
            if a != c and a in sk.points and c in sk.points:
                yield h, tuple(sorted((a, c))), sk.points[a], sk.points[c]

    matches = {}
    if cls == 'sgLLDist' and all(kind == 'sgLineHandle' for kind, _h in refs):
        for h1, c1, a, b1 in lines(refs[0][1]):
            for h2, c2, c, d in lines(refs[1][1]):
                u, v = (b1[0] - a[0], b1[1] - a[1]), (d[0] - c[0], d[1] - c[1])
                lu, lv = math.hypot(*u), math.hypot(*v)
                if c1 == c2 or not lu or not lv or abs(u[0]*v[1] - u[1]*v[0]) > 1e-9*lu*lv:
                    continue
                distance = abs((a[0] - c[0])*v[1] - (a[1] - c[1])*v[0]) / lv
                if abs(distance - abs(value)) < 1e-9:
                    matches.setdefault((c1, c2), [('sgLineHandle', h1), ('sgLineHandle', h2)])
    elif cls == 'sgPntLineDist' and refs[0][0] in ('sgSketch', 'sgPointHandle') and refs[1][0] == 'sgLineHandle':
        h = refs[0][1]
        if h >= len(raw_points) or not raw_points[h][4]:
            return []
        _kind, pid, x, y, _located = raw_points[h]
        positions = [i for i, q in enumerate(order) if q == pid and q in sk.points
                     and math.dist(sk.points[q], (x, y)) < 1e-12]
        if len(positions) != 1:
            return []
        pos = positions[0]
        p = sk.points[order[pos]]
        for hid, cid, a, c in lines(refs[1][1]):
            dx, dy = c[0] - a[0], c[1] - a[1]
            length = math.hypot(dx, dy)
            distance = abs((p[0] - a[0])*dy - (p[1] - a[1])*dx) / length if length else -1
            if abs(distance - value) < 1e-9:
                matches.setdefault(cid, [('sgPointHandle', pos), ('sgLineHandle', hid)])
    if not matches and not records:
        # Preserve the established point-handle reading whenever it validates.
        # Only then try the independent saved-curve numbering.
        return _legacy_dimension_lines(b, tags, j, end, raw_points, order, sk, cls, value, records=True)
    return next(iter(matches.values())) if len(matches) == 1 else []


def _dimension_handles(b: bytes, tags: dict, j: int, end: int, parameters: list, short: bool = False) -> list:
    size = 8 if short else 12
    later = [at for at, _nm in parameters if at > j]
    if later:
        end = min(end, min(later))
    rel = _REL_HEAD.search(b, j, end)   # the relation list after the last dimension isn't its
    if rel:
        end = rel.start()
    handles = []
    k = j
    while k <= end - size:
        if b[k + 1] & 0x80 and b[k + 4:k + size] == b"\xff\xff\xff\xff" + bytes(size - 8) and (not short or b[k + 1] != 0xFF):
            cname = tags.get(struct.unpack_from("<H", b, k)[0], "")
            if cname == "moOriginProfileFeature_c":
                cname = "sgPointHandle"
            handles.append((cname, struct.unpack_from("<H", b, k + 2)[0]))
            k += size
        else:
            if handles:
                break
            k += 1
    return handles


def _read_dimensions(b: bytes, tags: dict, sk: Sketch, s: int, e: int, declared: dict | None = None) -> None:
    """Read each dimension class's parameter and handles. Where its D… parameter is repeated,
    the last one within that dimension is current; later parameters of other entities are not
    handles of this dimension."""
    declared = dict(declared or tags)
    tags = dict(tags)
    tag_of = {v: k for k, v in declared.items()}
    point_tag = tag_of.get("sgPointHandle")
    if point_tag is not None:
        for curve_cls in ("sgLineHandle", "sgArcHandle"):
            curve_tag = tag_of.get(curve_cls)
            observed = [tag for tag, cls in tags.items() if cls == curve_cls]
            if curve_tag is None or not observed:
                continue
            want = min(observed) - (curve_tag - point_tag)
            unknown = set()
            for rel in _REL_HEAD.finditer(b, s, e):
                for h in _handle_re(sk).finditer(b, rel.end(), min(e, rel.end() + 200)):
                    tag = struct.unpack("<H", h.group(1))[0]
                    if tags.get(tag) not in ("sgPointHandle", "sgLineHandle", "sgArcHandle"):
                        unknown.add(tag)
            candidates = [tag for tag in unknown if abs(tag - want) <= 6]
            if candidates:
                tags[min(candidates, key=lambda tag: abs(tag - want))] = "sgPointHandle"
            break
    starts = []
    boundaries = []
    for m in re.finditer(rb"\xff\xff\x01\x00(.)\x00", b[s:e], re.S):
        i = s + m.start()
        n = b[i + 4]
        name = b[i + 6:i + 6 + n].decode("latin1", "replace")
        if re.fullmatch(r"[A-Za-z][A-Za-z0-9_]+", name):
            boundaries.append((i, name if name in _DIM_CLASSES else None))
        if name in _DIM_CLASSES:
            starts.append((i, name, i + 6 + n))
    tag_of = {v: k for k, v in tags.items()}
    for cls in _DIM_CLASSES:
        t = tag_of.get(cls)
        if t is None or t > 0xFFFF:
            continue
        for m in re.finditer(re.escape(struct.pack("<H", t)) + rb"\x00\x00\x00\x00", b[s:e]):
            i = s + m.start()
            starts.append((i, cls, i + 2))
            boundaries.append((i, cls))
    boundaries.sort()
    parameters = _parameter_records(b, s, e)
    for j, _nm in parameters:
        if j < s + 10 or b[j - 8:j - 4] != bytes(4) or not struct.unpack_from("<H", b, j - 10)[0] & 0x8000:
            continue
        previous = [cls for at, cls in boundaries if at <= j - 10]
        if not previous or previous[-1] is None:
            continue
        cls = previous[-1]
        handles = _dimension_handles(b, tags, j, e, parameters, sk.short_handles)
        kinds = [kind for kind, _hid in handles]
        compatible = (kinds.count("sgPointHandle") >= 2 if cls in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist") else
                      kinds.count("sgLineHandle") >= 2 if cls in ("sgLLDist", "sgAnglDim") else
                      "sgArcHandle" in kinds if cls == "sgCircleDim" else
                      "sgPointHandle" in kinds and "sgLineHandle" in kinds if cls == "sgPntLineDist" else False)
        if compatible:
            starts.append((j - 10, cls, j - 2))
    starts.sort()
    found = {}
    for n, (i, cls, data) in enumerate(starts):
        end = starts[n + 1][0] if n + 1 < len(starts) else min(e, i + 600)
        first = b.find(b"\xff\xfe\xff", data, data + 40)
        if first < 0:
            continue
        nm = b[first + 4:first + 4 + 2 * b[first + 3]].decode("utf-16le", "replace")
        same = [j for j, name in parameters if data <= j < end and name == nm]
        if not same:
            continue
        j = same[-1]
        v = _param_value(b, max(0, j - 2))
        if v is None or not nm:
            continue
        found[nm] = (cls, v, _dimension_handles(b, tags, j, end, parameters, sk.short_handles))
    order = sk.point_order or list(sk.points)
    raw_points = [x for x in _entities(b, s, e) if x[0] == "P"]
    has_raw_points = bool(raw_points)
    if not raw_points:
        raw_points = [("P", pid, *sk.points[pid], True) for pid in order]
    for j, nm in parameters:
        if nm in found:
            continue
        handles = _dimension_handles(b, tags, j, e, parameters, sk.short_handles)
        kinds = [kind for kind, _hid in handles]
        v = _param_value(b, max(0, j - 2))
        if v is None:
            continue
        if kinds == ["sgPointHandle", "sgPointHandle"]:
            # the handles' numbering differs by file: the record position (with the record's own
            # coordinates checked against the point), the point id directly, or the position one
            # back. Each reading is taken only when its measure equals the saved value exactly;
            # the first reading that fits is used (the same discipline as the writer's modes).
            readings = []
            positions = []
            for _c, h in handles:
                candidates = []
                if h < len(raw_points) and raw_points[h][4] and raw_points[h][1] != 0xFFFFFFFF:
                    _t, pid, x, y, _located = raw_points[h]
                    candidates = [i for i, q in enumerate(order) if q == pid and q in sk.points and math.dist(sk.points[q], (x, y)) < 1e-12]
                positions.append(candidates)
            if all(len(candidates) == 1 for candidates in positions):
                readings.append((tuple(raw_points[h][2:4] for _c, h in handles),
                                 [("sgPointHandle", candidates[0]) for candidates in positions]))
            if all(h in sk.points for _c, h in handles):
                readings.append((tuple(sk.points[h] for _c, h in handles),
                                 [("sgPointHandle", h) for _c, h in handles]))
            # handle 0 can name the origin (the writer reads it so): (0, 0) with the measure checked
            if any(h == 0 for _c, h in handles) and all(h == 0 or h in sk.points for _c, h in handles):
                readings.append((tuple((0.0, 0.0) if h == 0 else sk.points[h] for _c, h in handles),
                                 [("sgPointHandle", h) for _c, h in handles]))
            if all(0 < h <= len(order) and order[h - 1] in sk.points for _c, h in handles):
                readings.append((tuple(sk.points[order[h - 1]] for _c, h in handles),
                                 [("sgPointHandle", order[h - 1]) for _c, h in handles]))
            for (pa, pb), normalized in readings:
                dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                cls = next((cls for cls, measure in (("sgPntPntDist", math.hypot(dx, dy)),
                                                     ("sgPntPntHorDist", abs(dx)), ("sgPntPntVertDist", abs(dy)))
                            if abs(measure - v) < 1e-9), None)
                if cls:
                    found[nm] = (cls, v, normalized)
                    break
        elif kinds == ["sgLineHandle", "sgLineHandle"] and all(("line", h) in sk.curve_of for _c, h in handles):
            cids = [sk.curve_of[("line", h)] for _c, h in handles]
            if cids[0] != cids[1] and all(cid.startswith("l") and 0 < int(cid[1:]) <= len(sk.lines) for cid in cids):
                la, lb = sk.lines[int(cids[0][1:]) - 1]
                lc, ld = sk.lines[int(cids[1][1:]) - 1]
                pa, pb, pc, pd = (sk.points[p] for p in (la, lb, lc, ld))
                u, w = (pb[0] - pa[0], pb[1] - pa[1]), (pd[0] - pc[0], pd[1] - pc[1])
                lu, lw = math.hypot(*u), math.hypot(*w)
                if lu > 0 and lw > 0 and abs(u[0] * w[1] - u[1] * w[0]) < 1e-9 * lu * lw:
                    distance = abs((pc[0] - pa[0]) * w[1] - (pc[1] - pa[1]) * w[0]) / lw
                    if abs(distance - abs(v)) < 1e-9:
                        found[nm] = ("sgLLDist", v, handles)
        elif kinds == ["sgPointHandle", "sgLineHandle"] and ("line", handles[1][1]) in sk.curve_of:
            h = handles[0][1]
            candidates = []
            if h < len(raw_points) and raw_points[h][4] and raw_points[h][1] != 0xFFFFFFFF:
                _t, pid, x, y, _located = raw_points[h]
                candidates = [i for i, q in enumerate(order) if q == pid and q in sk.points and math.dist(sk.points[q], (x, y)) < 1e-12]
            cid = sk.curve_of[("line", handles[1][1])]
            if len(candidates) == 1 and cid.startswith("l") and 0 < int(cid[1:]) <= len(sk.lines):
                la, lb = sk.lines[int(cid[1:]) - 1]
                p, pa, pb = raw_points[h][2:4], sk.points[la], sk.points[lb]
                dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                length = math.hypot(dx, dy)
                distance = abs((p[0] - pa[0]) * dy - (p[1] - pa[1]) * dx) / length if length else -1
                if abs(distance - v) < 1e-9:
                    normalized = [("sgPointHandle", candidates[0]), handles[1]]
                    found[nm] = ("sgPntLineDist", v, normalized)
        elif kinds == ["sgPointHandle", "sgLineHandle"] and ("line", handles[1][1]) not in sk.curve_of:
            # the line can be projected model geometry: SolidWorks stores the dimension's
            # attachment — the projected edge's endpoints and the measured value — in the
            # sketch's records (F-038). The anchor is the point handle (the usual readings);
            # a stored line is the target only when its distance from the anchor is the saved
            # value exactly, and only one (line, anchor) combination fits.
            anchors = []
            h = handles[0][1]
            if h < len(raw_points) and raw_points[h][4] and raw_points[h][1] != 0xFFFFFFFF:
                _t, pid, x, y, _located = raw_points[h]
                candidates = [q for q in order if q == pid and q in sk.points and math.dist(sk.points[q], (x, y)) < 1e-12]
                if len(candidates) == 1:
                    anchors.append(candidates[0])
            if h in sk.points:
                anchors.append(h)
            if 0 < h <= len(order) and order[h - 1] in sk.points:
                anchors.append(order[h - 1])
            if h == 0:
                anchors.append(0)
            P = dict(sk.points)
            P.setdefault(0, (0.0, 0.0))
            combos = []
            for line in _attachment_lines(b, s, e, v):
                (x1, y1), (x2, y2) = line
                dx, dy = x2 - x1, y2 - y1
                length = math.hypot(dx, dy)
                for pid in dict.fromkeys(anchors):
                    pa = P[pid]
                    distance = abs((pa[0] - x1) * dy - (pa[1] - y1) * dx) / length if length else -1
                    if abs(distance - v) < 1e-9:
                        combos.append((line, pid))
            combos = list(dict.fromkeys(combos))
            if len(combos) == 1:
                (x1, y1), (x2, y2) = combos[0][0]
                pid = combos[0][1]
                new_ids = []
                for xy in ((x1, y1), (x2, y2)):
                    existing = [q for q, p2 in sk.points.items() if math.dist(p2, xy) < 1e-12]
                    if existing:
                        new_ids.append(existing[0])
                    else:
                        nid2 = max(sk.points) + 1 if sk.points else 1
                        sk.points[nid2] = xy
                        new_ids.append(nid2)
                sk.lines.append((new_ids[0], new_ids[1]))
                sk.construction.add(len(sk.lines) - 1)
                sk.curve_of[("line", handles[1][1])] = f"l{len(sk.lines)}"
                found[nm] = ("sgPntLineDist", v, [("sgPointHandle", pid), handles[1]])
        elif kinds == ["sgArcHandle"] and ("arc", handles[0][1]) in sk.curve_of:
            cid = sk.curve_of[("arc", handles[0][1])]
            r = None
            if cid.startswith("c") and 0 < int(cid[1:]) <= len(sk.circles):
                r = sk.circles[int(cid[1:]) - 1][1]
            elif cid.startswith("a") and 0 < int(cid[1:]) <= len(sk.arcs):
                a, _b, ctr = sk.arcs[int(cid[1:]) - 1]
                r = math.dist(sk.points[a], sk.points[ctr])
            if r is not None and min(abs(r - v), abs(2 * r - v)) < 1e-9:
                found[nm] = ("sgCircleDim", v, handles)
    for nm, (cls, v, handles) in list(found.items()):
        if cls not in ("sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist") or not handles or any(kind != "sgSketch" for kind, _h in handles):
            continue
        positions = []
        for _kind, h in handles:
            candidates = []
            if h < len(raw_points) and raw_points[h][4] and raw_points[h][1] != 0xFFFFFFFF:
                _t, pid, x, y, _located = raw_points[h]
                candidates = [i for i, q in enumerate(order) if q == pid and q in sk.points and math.dist(sk.points[q], (x, y)) < 1e-12]
            positions.append(candidates)
        if len(positions) != 2 or not all(len(candidates) == 1 for candidates in positions):
            continue
        pa, pb = (raw_points[h][2:4] for _kind, h in handles)
        dx, dy = pb[0] - pa[0], pb[1] - pa[1]
        measure = math.hypot(dx, dy) if cls == "sgPntPntDist" else abs(dx) if cls == "sgPntPntHorDist" else abs(dy)
        if abs(measure - v) < 1e-9:
            found[nm] = (cls, v, [("sgPointHandle", candidates[0]) for candidates in positions])
    if has_raw_points:
        for n, (j, nm) in enumerate(parameters):
            if nm not in found:
                continue
            cls, value, handles = found[nm]
            if handles or cls not in ('sgPntPntDist', 'sgPntPntHorDist', 'sgPntPntVertDist', 'sgLLDist', 'sgPntLineDist'):
                continue
            v = _param_value(b, max(0, j - 2))
            if v is None or abs(v - value) > 1e-12:
                continue
            end = parameters[n + 1][0] if n + 1 < len(parameters) else e
            h = (_legacy_dimension_lines(b, tags, j, end, raw_points, order, sk, cls, value)
                 if cls in ('sgLLDist', 'sgPntLineDist') else
                 _legacy_dimension_points(b, tags, j, end, raw_points, order, sk.points, cls, value))
            if h:
                found[nm] = (cls, value, h)
    sk.dims = [(nm, cls, v, h) for nm, (cls, v, h) in found.items()]


def _two_handles(b: bytes, j: int, end: int, short: bool = False) -> list:
    """The first run of handles from j, (class tag, number), where it is a run of two."""
    out, k, size = [], j, 8 if short else 12
    while k <= end - size:
        if b[k + 1] & 0x80 and b[k + 4:k + size] == b"\xff\xff\xff\xff" + bytes(size - 8) and (not short or b[k + 1] != 0xFF):
            out.append(struct.unpack_from("<HH", b, k))
            k += size
        elif out:
            break
        else:
            k += 1
    return out if len(out) == 2 else []


def _measured_as(sk: Sketch, kinds: list, numbers: list, v: float) -> str | None:
    """The class of distance or angle that is exactly v between the points and lines at these
    places in the sketch's own lists of records."""
    ends = []
    for kind, h in zip(kinds, numbers):
        if kind == "sgLineHandle":
            line = sk.record_lines[h] if h < len(sk.record_lines) else None
            if line is None or math.dist(sk.points[line[0]], sk.points[line[1]]) < 1e-9:
                return None
            ends.append((sk.points[line[0]], sk.points[line[1]], line[3]))
        else:
            pid = sk.raw_point_ids[h] if h < len(sk.raw_point_ids) else None
            if pid not in sk.points:
                return None
            ends.append((sk.points[pid],))
    v = abs(v)

    def off(point, line):
        (ax, ay), (bx, by), axis = line
        d = abs((point[0] - ax) * (by - ay) - (point[1] - ay) * (bx - ax)) / math.hypot(bx - ax, by - ay)
        return abs(d - v) < 1e-9 or axis and abs(2 * d - v) < 1e-9
    if kinds == ["sgPointHandle"] * 2:
        dx, dy = (abs(p - q) for p, q in zip(ends[0][0], ends[1][0]))
        return next((cls for cls, d in (("sgPntPntDist", math.hypot(dx, dy)), ("sgPntPntHorDist", dx),
                                        ("sgPntPntVertDist", dy)) if abs(d - v) < 1e-9), None)
    if kinds == ["sgPointHandle", "sgLineHandle"]:
        return "sgPntLineDist" if off(ends[0][0], ends[1]) else None
    one, two = ends
    if all(off(p, two) for p in one[:2]) or all(off(p, one) for p in two[:2]):
        return "sgLLDist"
    turn = math.atan2(one[1][1] - one[0][1], one[1][0] - one[0][0]) - math.atan2(two[1][1] - two[0][1], two[1][0] - two[0][0])
    return "sgAnglDim" if any(abs(math.remainder(s * turn - v, math.pi)) < 1e-9 for s in (1, -1)) else None


def _circles_apart(sk: Sketch, operands: list, v: float) -> list | None:
    """A dimension's operands with each circle or arc, named by its place among their records,
    taken by its centre; two with one centre stay, where v is the gap between them. None where it
    names a circle not read, or two with one centre measure something else."""
    rings = [sk.record_circles[h] if h < len(sk.record_circles) else None for c, h in operands if c == "sgArcHandle"]
    if None in rings:
        return None
    if len(rings) == 2 and math.dist(*(sk.points[ring[0]] for ring in rings)) < 1e-9:
        radii = [math.dist(sk.points[c], sk.points[q]) for c, q, _edge in rings]
        return operands if abs(abs(radii[0] - radii[1]) - abs(v)) < 1e-9 else None
    centres = iter(sk.raw_point_ids.index(ring[0]) for ring in rings)
    return [("sgPointHandle", next(centres)) if c == "sgArcHandle" else (c, h) for c, h in operands]


def _current_dimensions(b: bytes, tags: dict, sk: Sketch, s: int, e: int) -> None:
    """Newer files keep a dimension's earlier states: a run of parameter records under one name,
    each with the two handles it had, the last one current. The class number before a record is not
    always known, so what the last one measures tells its class. Only for a sketch where more of
    them measure exactly than not; there one that does not is kept, unread, over an earlier state.
    A number of copies has the same record: read as a size it is next to nothing, and could seem to
    measure two points in line."""
    parameters = _parameter_records(b, s, e)
    last = {nm: n for n, (_j, nm) in enumerate(parameters) if nm not in sk.counts}
    read, right, measured = {}, 0, {}
    for nm, n in last.items():
        j = parameters[n][0]
        end = min(parameters[n + 1][0] if n + 1 < len(parameters) else e, j + 400)
        v = _param_value(b, max(0, j - 2))
        handles = _two_handles(b, j, end, sk.short_handles)
        if j < s + 10 or b[j - 8:j - 4] != bytes(4) or not handles or not v or not math.isfinite(v):
            continue
        kinds = [k if (k := tags.get(tag, "")) in ("sgLineHandle", "sgArcHandle") else "sgPointHandle" for tag, _h in handles]
        operands = sorted(zip(kinds, (h for _tag, h in handles)), key=lambda x: x[0] == "sgLineHandle")
        kinds = [k for k, _h in operands]
        apart = _circles_apart(sk, operands, v)
        cls = (None if apart is None else "sgPntPntDist" if apart[0][0] == "sgArcHandle" else
               _measured_as(sk, [k for k, _h in apart], [h for _k, h in apart], v))
        right += bool(cls)
        if cls:
            measured[nm] = (cls, apart)
        guess = ("sgPntPntDist", "sgPntLineDist", "sgLLDist")[kinds.count("sgLineHandle")]
        read[nm] = (nm, cls or guess, v, operands)
    if right <= len(read) - right:
        return
    sk.measured = measured
    known = {d[0]: n for n, d in enumerate(sk.dims)}
    for nm, dim in read.items():
        if nm not in known:
            sk.dims.append(dim)
        elif abs(abs(sk.dims[known[nm]][2]) - abs(dim[2])) > 1e-9:
            sk.dims[known[nm]] = dim


def _shown_as(text: str, value: float, unit: float) -> bool:
    """Whether a value (metres or radians) is the one SolidWorks shows, as far as that is rounded: a
    text with a degree sign is an angle, any other a length in the unit (as mm)."""
    value = abs(math.degrees(value) if "°" in text else value * 1000 / unit)
    for number in re.findall(r"[0-9]*[.,]?[0-9]+", re.sub(r"<[^>]*>|[0-9]+ ?[xX] ", " ", text)):
        whole, _dot, part = number.replace(",", ".").partition(".")
        shown = float(f"{whole or 0}.{part or 0}")
        if shown and abs(value - shown) <= 0.5001 * 10 ** -len(part) + 1e-9:
            return True
    return False


def _shown_unit(b: bytes, sketches: list) -> float | None:
    """The unit SolidWorks shows the file's lengths in, as mm: the one in which most of the shown
    lengths fit a parameter record of their name. sketches: (start, end, [(name, text), ...])."""
    fit = dict.fromkeys(_UNITS, 0)
    for s, e, shown in sketches:
        values: dict = {}
        for j, nm in _parameter_records(b, s, e) if shown else []:
            v = _param_value(b, max(0, j - 2))
            if v is not None and math.isfinite(v):
                values.setdefault(nm, []).append(v)
        for nm, text in shown:
            for unit in _UNITS if "°" not in text else ():
                fit[unit] += any(_shown_as(text, v, unit) for v in values.get(nm, []))
    best = max(fit.values())
    units = [unit for unit in _UNITS if fit[unit] == best]
    return units[0] if best and len(units) == 1 else None


def _shown_dimensions(b: bytes, tags: dict, sk: Sketch, s: int, e: int) -> None:
    """A sketch keeps a dimension's earlier states and those of others that had its name. The one
    in force has the value SolidWorks shows for it, and is an angle where that has a degree sign.
    So a dimension read otherwise, or not at all, is taken from the last record that fits."""
    if not sk.shown_unit:
        return
    parameters = _parameter_records(b, s, e)
    known = {d[0]: n for n, d in enumerate(sk.dims)}
    for nm, text in sk.shown.items():
        if nm in sk.counts:
            continue
        angle, now = "°" in text, sk.dims[known[nm]] if nm in known else None
        if now and _shown_as(text, now[2], sk.shown_unit):
            if (now[1] == "sgAnglDim") == angle:
                continue
            v, handles = now[2], now[3]
        else:
            fits = [(j, v) for j, name in parameters if name == nm
                    and (v := _param_value(b, max(0, j - 2))) is not None and math.isfinite(v) and _shown_as(text, v, sk.shown_unit)]
            if not fits:
                continue
            j, v = fits[-1]
            handles = _dimension_handles(b, tags, j, min(e, j + 400), parameters, sk.short_handles)
        round_one = len(handles) == 1 and bool(re.match(r"\s*(?:R|Ø|DIA|<MOD-DIAM>)", text, re.I))
        known_kinds = ("sgPointHandle", "sgLineHandle", "sgArcHandle")
        handles = [(k if k in known_kinds else "sgArcHandle" if round_one else "sgPointHandle", h) for k, h in handles]
        kinds, exact = [k for k, _h in handles], False
        if angle:
            cls = "sgAnglDim" if kinds == ["sgLineHandle"] * 2 else None
            exact = cls and _measured_as(sk, kinds, [h for _k, h in handles], v) == cls
        elif round_one:
            cls = "sgCircleDim" if kinds == ["sgArcHandle"] else None
        elif len(handles) == 2:
            handles.sort(key=lambda x: x[0] == "sgLineHandle")
            apart = _circles_apart(sk, handles, v)
            cls = apart and ("sgPntPntDist" if apart[0][0] == "sgArcHandle" else
                             _measured_as(sk, [k for k, _h in apart], [h for _k, h in apart], v))
            exact = cls not in (None, "sgAnglDim")
            if not exact:
                cls = ("sgPntPntDist", "sgPntLineDist", "sgLLDist")[kinds.count("sgLineHandle")]
            else:
                handles = apart
        else:
            cls = None
        if not cls:
            continue
        sk.measured.pop(nm, None)
        if exact:
            sk.measured[nm] = (cls, handles)
        if nm in known:
            sk.dims[known[nm]] = (nm, cls, v, handles)
        else:
            sk.dims.append((nm, cls, v, handles))


def _settle_axes(b: bytes, sketches: list) -> None:
    """A distance along an axis between two points as far apart both ways fits either axis. Its
    record's class tells which: the class name where it is declared, else the class number, which
    is the same all through the file, where the other distances with it all run along one axis."""
    axes = ("sgPntPntHorDist", "sgPntPntVertDist")
    told: dict = {}
    open_ones = []
    for sk in sketches:
        last = {nm: j for j, nm in _parameter_records(b, sk.offset, sk.end)}
        for nm, (cls, operands) in sk.measured.items():
            j = last.get(nm, 0)
            if cls not in axes or j < 24:
                continue
            (ax, ay), (bx, by) = (sk.points[sk.raw_point_ids[h]] for _k, h in operands)
            named = next((c for c in axes if b[j - 8 - len(c):j - 8] == c.encode()), None)
            if abs(abs(ax - bx) - abs(ay - by)) < 1e-9:
                open_ones.append((sk, nm, named, b[j - 10:j - 8]))
            elif not named:
                told.setdefault(b[j - 10:j - 8], set()).add(cls)
    for sk, nm, named, number in open_ones:
        found = {named} if named else told.get(number, ())
        if len(found) != 1:
            continue
        (cls,) = found
        was, operands = sk.measured[nm]
        sk.measured[nm] = (cls, operands)
        sk.dims = [(nm, cls, *d[2:]) if d[0] == nm and d[1] == was else d for d in sk.dims]


_REL_HEAD = re.compile(rb"([\x00-\xff])\x00\x00\x00\x02\x00[\x00\x01]\x00(?:\x00\x00){1,2}\xfe\xff\x00\x00", re.S)
_HANDLE = re.compile(rb"([\x00-\xff][\x80-\xff])([\x00-\xff]{2})\xff\xff\xff\xff\x00\x00\x00\x00", re.S)
_SHORT_HANDLE = re.compile(rb"([\x00-\xff][\x80-\xfe]|\xff\xff)([\x00-\xff]{2})\xff\xff\xff\xff", re.S)
_TWO_HANDLES = re.compile(rb"(?:[\x00-\xff][\x80-\xfe][\x00-\xff]{2}\xff{4}\x00{4}){2}", re.S)
_TWO_SHORT_HANDLES = re.compile(rb"(?:[\x00-\xff][\x80-\xfe][\x00-\xff]{2}\xff{4}){2}", re.S)


def _short_handles(b: bytes, s: int, e: int) -> bool:
    """Whether references in these records are 8 bytes, `<class tag> <u16 id> FF FF FF FF`, as files
    saved by SolidWorks 2012 have them. Later ones add 4 zero bytes. Told by where two follow each
    other, as the two operands of a dimension or the curves through a point do; a sketch without
    such a pair (circles alone) goes by the rest of the file, as no file mixes the two."""
    if _TWO_HANDLES.search(b, s, e):
        return False
    return bool(_TWO_SHORT_HANDLES.search(b, s, e)) or not _TWO_HANDLES.search(b) and bool(_TWO_SHORT_HANDLES.search(b))


def _handle_re(sk: Sketch) -> re.Pattern:
    return _SHORT_HANDLE if sk.short_handles else _HANDLE


def _read_relations(b: bytes, tags: dict, sk: Sketch, s: int, e: int) -> None:
    """The sketch's relations: u32 type, u16 2, u16 0 or 1, 2 or 4 zero bytes, `FE FF 00 00`, then handles to
    the entities related (`<class tag> <u16 id> FF FF FF FF 00 00 00 00`), in groups that end
    with an `FFFF FFFF` pair. Stored raw: (type, [[(kind, id), ...], ...]) with kind point /
    line / arc and the handle's own id. A 1 marks a relation no longer in force: it only ends the
    one before it."""
    heads = list(_REL_HEAD.finditer(b, s, e))
    first = len(sk.relations)
    for n, m in enumerate(heads):
        if b[m.start() + 6]:
            continue
        end = heads[n + 1].start() if n + 1 < len(heads) else min(e, m.end() + 200)
        groups, cur = [], []
        for h in _handle_re(sk).finditer(b, m.end(), min(end, m.end() + 200)):
            tag, hid = struct.unpack("<H", h.group(1))[0], struct.unpack("<H", h.group(2))[0]
            if tag == 0xFFFF:
                if cur:
                    groups.append(cur)
                cur = []
                continue
            cls = tags.get(tag, "")
            kind = {"sgPointHandle": "point", "sgLineHandle": "line", "sgArcHandle": "arc"}.get(cls, cls or "?")
            cur.append((kind, hid))
        if cur:
            groups.append(cur)
        sk.relations.append((m.group(1)[0], groups))
    _name_point_handles(sk.relations[first:])


def _name_point_handles(relations: list) -> None:
    """A file can number its point handles by a tag its class numbering gives no handle class
    (none at all, or another class's). Where a relation of the sketch settles that such a tag
    names a point (horizontal or vertical points are two, a midpoint is one and a curve, a
    symmetry is two and the line between), and no relation uses it as a curve, its handles are
    read as points. The relation's own geometry is still checked before it is written."""
    known = ("point", "line", "arc")
    as_point, as_curve = set(), set()
    for kind, groups in relations:
        for g in groups:
            other = [k for k, _h in g if k not in known]
            if not other:
                continue
            rest = [k for k, _h in g if k in known]
            if (kind in (25, 26) and len(g) == 2 and len(other) == 2
                    or kind == 12 and len(g) == 2 and rest in (["line"], ["arc"])
                    or kind == 11 and len(g) == 3 and len(other) == 2 and rest == ["line"]):
                as_point.update(other)
            elif kind in (4, 5, 7, 8, 27) or kind == 6 and len(g) == 2 and len(other) == 2:
                as_curve.update(other)
    as_point -= as_curve
    for _kind, groups in relations:
        for g in groups:
            g[:] = [("point" if k in as_point else k, h) for k, h in g]


# KeyWords' feature types (SolidWorks localizes them) for classes a feature can be recovered as
_KW_TYPES = {"Fillet": FILLET, "Скругление": FILLET, "Congé": FILLET, "Verrundung": FILLET,
             "Filete": FILLET, "Redondeo": FILLET, "Raccordo": FILLET,
             "Chanfro": "Chamfer_c", "Chaflán": "Chamfer_c", "Smusso": "Chamfer_c",
             "Chamfer": "Chamfer_c", "Фаска": "Chamfer_c", "Chanfrein": "Chamfer_c", "Fase": "Chamfer_c",
             "LPattern": "moLPattern_c", "CirPattern": "moCirPattern_c"}


_BOSS_TYPES = {"Boss-Extrude", "Бобышка-Вытянуть", "Boss.-Extru.", "Ressalto-extrusão", "Saliente-Extruir",
               "Aufsatz-Extrusion", "Estrusione base"}
_CUT_TYPES = {"Cut-Extrude", "Enlèv. mat.-Extru.", "Вырез-Вытянуть", "Corte-extrusão", "Cortar-Extruir",
              "Schnitt-Extrusion", "Taglio estruso"}


def _kw_features(kw: str) -> list:
    """KeyWords' features: (element, name, type or None), in its order. Features are listed as
    `<Feature>`, extrudes as `<Extrusion>`, Hole Wizard holes as `<HoleWizard>`, some cuts as
    `<Cut>`."""
    out = []
    for e, rest in re.findall(r'<(Feature|Extrusion|HoleWizard|Cut|Sketch) ([^>]*)>', kw):
        n = re.search(r'Name="([^"]+)"', rest)
        t = re.search(r'Type="([^"]+)"', rest)
        if not n:
            continue
        name = html.unescape(n.group(1))
        # a sketch: the user's (Dissectable), not the origin KeyWords lists among them. One typed
        # `Sketch` that isn't dissectable only where it is a 3D one, `3D...`: a Hole Wizard's
        # placement; others, found by name, are another record named alike
        typed_3d = 'Type="Sketch"' in rest and name.startswith("3D")
        if e == "Sketch" and (('Dissectable="true"' not in rest and not typed_3d) or name in _ORIGIN_NAMES):
            continue
        out.append((e, name, html.unescape(t.group(1)) if t else None))
    return out


def _kw_plain_sketches(kw: str) -> list:
    """KeyWords' 2D sketches with no dimensions of their own (`Type="Sketch"`, not dissectable),
    which _kw_features leaves out."""
    out = []
    for rest in re.findall(r'<Sketch ([^>]*)>', kw):
        n = re.search(r'Name="([^"]+)"', rest)
        name = html.unescape(n.group(1)) if n else ""
        if name and 'Type="Sketch"' in rest and 'Dissectable="true"' not in rest \
                and not name.startswith("3D") and name not in _ORIGIN_NAMES:
            out.append(name)
    return out


_ORIGIN_NAMES = {"Origin", "Origine", "Ursprung", "Origen", "Исходная точка"}


def _recover_class_owners(named: list, by_name: dict) -> list:
    """Correct a drifted tag only when two distinct class introductions establish ownership.

    A saved feature type can have multiple legitimate classes. Require one introduced
    class for the type and one type for that class, and an independently introduced
    owner for the conflicting class. Preserve introductions and ambiguous cases.
    """
    by_type, by_class = {}, {}
    for k, r, name in named:
        element, kind = by_name.get(name, (None, None))
        if k is not None and r.new_class and element == "Feature" and kind:
            by_type.setdefault(kind, set()).add(r.cls)
            by_class.setdefault(r.cls, set()).add(kind)
    out = []
    for k, r, name in named:
        element, kind = by_name.get(name, (None, None))
        choices = by_type.get(kind, set())
        if k is not None and not r.new_class and element == "Feature" and len(choices) == 1:
            want = next(iter(choices))
            if (by_class.get(want) == {kind} and by_class.get(r.cls)
                    and kind not in by_class[r.cls]):
                r = archive.Record(r.offset, r.number, want, r.new_class)
        out.append((k, r, name))
    return out


def _recover(b: bytes, named: list, kw: str) -> list:
    """Features KeyWords lists that the record numbering missed (where it drifts, a feature's
    class tag isn't recognised), found by their name: `<class tag> <node tag> FF FE FF` length,
    UTF-16 name. Their class: an extrude's by its KeyWords type (boss or cut), a Hole Wizard
    hole's by its element; others by their KeyWords type as the features found in this file
    have it, or a table of the types seen; failing those, the class of a feature found with
    the same class tag. An extrude KeyWords types as a boss or a cut is that, whatever its tag
    said. Returned with the rest, in stream order."""
    listed = _kw_features(kw)
    by_name = {n: (e, t) for e, n, t in listed}
    named = _recover_class_owners(named, by_name)
    # correct boss / cut where KeyWords says which
    fixed = []
    for k, r, nm in named:
        e_t = by_name.get(nm)
        if e_t and e_t[0] in ("Extrusion", "Cut") and r.cls not in ("moCut_c",):
            want = BOSS if e_t[1] in _BOSS_TYPES else CUT if e_t[1] in _CUT_TYPES else r.cls
            if want not in (BOSS, CUT):   # a drifted tag read it as something else (a fillet …)
                want = CUT if e_t[0] == "Cut" or re.search(r"cut|вырез|enl|corte|cortar|schnitt|taglio|řez", nm, re.I) else \
                    BOSS if re.search(r"boss|бобышка|ressalto|saliente|aufsatz|estrusione|bossage|výstupek", nm, re.I) else want
            if want != r.cls:
                r = archive.Record(r.offset, r.number, want, r.new_class)
        fixed.append((k, r, nm))
    named = fixed
    found = {nm for _k, _r, nm in named}
    learned = {by_name[nm][1]: r.cls for _k, r, nm in named if nm in by_name and by_name[nm][1]}
    tag_cls = {}
    for _k, r, _nm in named:
        if not r.new_class and r.offset + 2 <= len(b):
            tag_cls.setdefault(struct.unpack_from("<H", b, r.offset)[0], r.cls)
    taken = {r.offset for _k, r, _nm in named}
    extra = []
    # the one thin extrude class the file declares: a later thin extrude is a reference to it
    thin_classes = {r.cls for _k, r, _nm in named if r.cls in ("moBossThin_c", "moCutThin_c", "moExtruThin_c")}
    thin_class = next(iter(thin_classes)) if len(thin_classes) == 1 else None
    walls = walled_extrudes(kw)
    for e, nm, t in listed:
        if nm in found or len(nm) > 255:
            continue
        if e == "HoleWizard":
            cls = HOLE
        elif e == "Sketch":
            cls = SKETCH
        elif e == "Extrusion" and t in _BOSS_TYPES:
            cls = BOSS
        elif e == "Extrusion" and t in _CUT_TYPES:
            cls = CUT
        else:
            cls = (learned.get(t) or _KW_TYPES.get(t)) if t else None
        needle = b"\xff\xfe\xff" + bytes([len(nm)]) + nm.encode("utf-16le")
        i = b.find(needle)
        while i >= 4:
            # (the node tag's high bit is set; the class tag's is too, except where the numbering
            # has run past it: a tag can wrap around. A plane found
            # that way is a standard one, not a feature)
            if b[i - 1] & 0x80 and b[i - 3] & 0x80 and i - 4 not in taken:
                c = cls or tag_cls.get(struct.unpack_from("<H", b, i - 4)[0])
                if not b[i - 3] & 0x80 and (c == "moRefPlane_c" or t == "Plane"):
                    break
                if c is None and e == "Extrusion" and "Thin" in nm and nm in walls:
                    c = thin_class
                if e in ("Extrusion", "Cut") and c not in (BOSS, CUT, "moCut_c") and not (thin_class and c == thin_class):
                    # an extrude is a boss or a cut, whatever a drifted tag says
                    c = CUT if e == "Cut" or re.search(r"cut|вырез|enl|corte|cortar|schnitt|taglio|řez", nm, re.I) else BOSS if re.search(r"boss|бобышка|ressalto|saliente|aufsatz|estrusione|bossage|výstupek", nm, re.I) else None
                if c and is_feature_class(c):
                    extra.append((None, archive.Record(i - 4, -1, c, False), nm))
                elif c is None and e == "Extrusion" and t is None and _untyped_extrusion_id(b, i) is not None:
                    # Keep the named boundary and ID without assigning a boss or cut class.
                    extra.append((None, archive.Record(i - 4, -1, "", False), nm))
                break
            i = b.find(needle, i + 1)
    out = sorted(named + extra, key=lambda x: x[1].offset)
    # A hole's placement sketch with no dimensions is listed as a plain sketch. Its name alone
    # can be another record's, so it is taken only where it comes right after a hole.
    for nm in _kw_plain_sketches(kw):
        if len(nm) > 255 or any(x[2] == nm for x in out):
            continue
        needle = b"\xff\xfe\xff" + bytes([len(nm)]) + nm.encode("utf-16le")
        i = b.find(needle)
        while i >= 0:
            if i >= 4 and b[i - 1] & 0x80 and b[i - 3] & 0x80:
                place = bisect.bisect_left([x[1].offset for x in out], i - 4)
                if place and out[place - 1][1].cls == HOLE and (
                        place == len(out) or out[place][1].offset != i - 4):
                    out.insert(place, (None, archive.Record(i - 4, -1, SKETCH, False), nm))
                    break
            i = b.find(needle, i + 1)
    # what an extrude's own record says goes before its tag, its type and its name
    walled = walled_extrudes(kw)
    for n, (k, r, nm) in enumerate(out):
        kind = extrude_kind(b, r, nm in walled) if r.cls in (BOSS, CUT, "") else None
        if kind:
            out[n] = (k, archive.Record(r.offset, r.number, BOSS if kind == "boss" else CUT, r.new_class), nm)
    return out


def walled_extrudes(kw: str) -> set:
    """The names of the thin extrudes in KeyWords: those with a D5, their wall's thickness."""
    return {html.unescape(m.group(1)) for m in
            re.finditer(r'<Extrusion [^>]*Name="([^"]*)"[^>/]*>(.*?)</Extrusion>', kw, re.S) if '<Dimension Name="D5">' in m.group(2)}


def extrude_kind(b: bytes, r: archive.Record, walled: bool) -> str | None:
    """Whether an extrude adds or removes material, from its record: 4 zero bytes after its name, a
    u16 is 0x0140 for a boss and 0x01CA or 0x02CA for a cut, whatever the language and the name.
    A thin extrude (`walled`) has 0x0140 for a cut as well, so that says nothing there.
    None where it is something else (a feature made another way)."""
    s = _data_start(b, r)
    if b[s + 2:s + 5] != b"\xff\xfe\xff" or s + 6 > len(b):
        return None
    i = s + 6 + 2 * b[s + 5]
    if b[i:i + 4] != bytes(4):
        return None
    kind = {b"\x40\x01": "boss", b"\xca\x01": "cut", b"\xca\x02": "cut"}.get(b[i + 4:i + 6])
    return None if walled and kind == "boss" else kind


def _untyped_extrusion_id(b: bytes, name_at: int) -> int | None:
    """The ID of a complete named object record, if its fixed prefix is present."""
    if name_at + 4 > len(b):
        return None
    tail = name_at + 4 + 2 * b[name_at + 3]
    if tail + 12 > len(b) or b[tail:tail + 4] != bytes(4):
        return None
    fid = struct.unpack_from("<I", b, tail + 8)[0]
    return fid if 0 < fid <= 0xffff else None


def _fid(b: bytes, r: archive.Record) -> int:
    """A feature's id: the u16 8 bytes after its name (7 zero bytes and a flag byte between)."""
    i = b.find(b"\xff\xfe\xff", r.offset, r.offset + 40)
    if i < 0:
        return 0
    j = i + 4 + 2 * b[i + 3]
    return struct.unpack_from("<H", b, j + 8)[0]


_FACE_REF = re.compile(rb"([\x00-\xff][\x80-\xff])\x00\x00([\x00-\xff][\x80-\xff])[\x00-\xff]{2}"
                       rb"([\x00-\xff]{4})[\x00-\xff]{4}([\x00-\xff]{4})([\x00-\xff]{4})", re.S)
_RESULT = ("moCompEdge_c", "edgeRadiusObject_c", "moCompFace_c")


def _end_face_tags(refs, tags):
    """Include an unresolved end-face class when its records match a named end class.

    Some streams use both a locally declared end-face class and an earlier class
    number. The latter is accepted only when every occurrence has a value and
    trailing word also observed for the declared end class.
    """
    named = {t for t, *_ in refs if tags.get(t) == "moEndFaceSurfIdRep_c"}
    signatures = {(v, nxt) for t, _fd, v, nxt, *_ in refs if t in named and v in (0, 1) and nxt == 0}
    unknown = {t for t, *_ in refs if t not in tags}
    inconsistent = {t for t, _fd, v, nxt, *_ in refs if (v, nxt) not in signatures}
    named.update(unknown - inconsistent)
    return named


def region_end_tags(refs, tags=None):
    """The class tags whose references name the end of one region of an extrude: numbered 0 or 1, with
    the region's number, from 100000, after it. A side has no such number. Where the file names the
    class, an end face between three others is one too."""
    return {r[0] for r in refs if r[2] in (0, 1) and (100000 <= r[3] < 101000 or (tags or {}).get(r[0]) == "moEndFace3IntSurfIdRep_c")}


def resolve_end_faces(selections, blends, extrudes=frozenset(), unread=frozenset()):
    """The end-face class tags of each selection whose stream doesn't name the class, from every
    such selection of the file together.

    A class tag stands for one kind of face throughout a file. An end face is numbered 0 or 1, so
    a tag with a higher number in any fillet or chamfer names sketch entities in all of them, and
    one that names a face of a fillet or chamfer (`blends`, their ids) is no extrude's end either.
    A sketch entity is never numbered 0, so a tag that names face 0 of an extrude (`extrudes`, the
    ids of the bosses and cuts) names ends, whatever its trailing words; only a feature that isn't
    read (`unread`) may number other faces of that class higher.
    Two classes that name one face number of one extrude are different kinds of face, so where one
    has numbered an extrude's sides above 1 the other names ends, even if it also names a fillet's.
    `selections`: per selection its references (tag, feature id, number, trailing word)."""
    refs_all = [r for refs in selections for r in refs]
    known = {t for t, fd, v, _n in refs_all if fd in blends or v > 1 and fd not in unread}
    zero = {t for t, fd, v, _n in refs_all if v == 0 and fd in extrudes} - known
    sides = (known | {t for t, _fd, v, _n in refs_all if v > 1}) - zero
    # (an entity's trailing word is a number of its own, an end face's next to nothing)
    wordy = {t for refs in selections for t, _fd, _v, nxt in refs if nxt >= 16}
    numbered = {t for t, fd, v, _n in refs_all if fd in extrudes and v > 1}
    shared = {fd for t, fd, v, _n in refs_all if t in numbered and fd in extrudes and v == 1}
    twins = {t for t, fd, v, _n in refs_all if fd in shared and v == 1} - numbered
    out = []
    for refs in selections:
        small = {t for t, *_r in refs} - sides
        out.append((small if len(small) == 1 else small - (wordy - zero)) | twins)
    return out


def _trailing_edges(refs):
    """Recover complete trailing groups when a preceding own-face list was included."""
    small = {r[0] for r in refs} - {r[0] for r in refs if r[2] > 1}
    if len(small) != 1:
        return None
    end_tag = next(iter(small))
    i = len(refs)
    while i >= 4:
        a, b, c, d = refs[i - 4:i]
        if not (a[0] != end_tag and b[0] != end_tag and c[0] == d[0] == end_tag
                and c[1] == d[1] and c[2] != d[2]):
            break
        i -= 4
    return refs[i:] if i < len(refs) and all(r[2] < 4096 for r in refs[i:]) else None


def _five_ref_edges(recs, k, end, raw, tags):
    """Read four edge faces from each independently marked five-reference group."""
    marks, stop = [], end
    for r in recs[k + 1:]:
        if r.offset >= end:
            break
        if r.cls in _RESULT:
            stop = r.offset
            break
        if r.cls == "moFaceRef_c":
            marks.append(r.offset)
    if not marks:
        return None
    is_end = lambda r: tags.get(r[0]) == "moEndFaceSurfIdRep_c"  # noqa: E731
    out = []
    for lo, hi in zip(marks, marks[1:] + [stop]):
        g = [r for r in raw if lo < r[4] < hi]
        if not (len(g) == 5 and is_end(g[1]) and is_end(g[3]) and not is_end(g[0])
                and not is_end(g[2]) and g[1][1] == g[3][1] and g[1][2] != g[3][2]):
            return None
        out.extend((g[0], g[2], g[1], g[3]))
    return out


def _edge_refs(b: bytes, recs: list, k: int | None, end: int, fids: set, own: int, s0: int | None = None,
               grouped: bool = True, explicit: bool = False, tagged: list | None = None,
               own_faces_first: bool = True, full_round: bool = False) -> list:
    """The edges a fillet rounds. Each edge is named by four face references: the two faces
    that meet there, then the two at its ends. A face reference: class tag, 2 zero bytes, a
    feature reference (tag, 2 bytes, u32 feature id, u32 save stamp), then for a face made from
    a sketch entity the entity's number, for an end face 0 (start) or 1 (end) and one more u32.

    How many: the fillet first lists its own faces, numbered 1…N, one per edge it rounds, so
    the selection is the first 4N references to other features. (Where that list isn't found,
    the selection is the run of face-reference records after the feature.) `s0`: where the
    feature starts, for a feature found by name rather than by its record (`k` None). `tagged`
    gets the references as read, for `resolve_end_faces` to tell the end faces apart by what the
    whole file says of each class tag. `own_faces_first`: look past a list of the fillet's own
    faces (`_selected_edges`); a chamfer has not been seen to list its faces that way. `full_round`:
    read a full round's two edges (`_full_round_refs`) and nothing else."""
    s0 = recs[k].offset if s0 is None else s0
    raw, every, own_faces, i = [], [], [], s0
    while True:
        m = _FACE_REF.search(b, i, end)
        if not m:
            break
        fd = struct.unpack("<I", m.group(3))[0]
        if fd not in fids:
            i = m.start() + 1
            continue
        v, nxt = struct.unpack("<I", m.group(4))[0], struct.unpack("<I", m.group(5))[0]
        ref = (struct.unpack("<H", m.group(1))[0], fd, v, nxt, m.start())
        every.append(ref)
        if fd == own:
            if not raw:
                own_faces.append(v)
        else:
            raw.append(ref)
        i = m.start() + 20
    # its own faces: `<tag> <2 bytes> <tag> <2 bytes> <u32 own id> <u32 stamp> <u32 1, 2, 3 …>`
    # (read at every occurrence of its id, not by matching the whole reference: the list's header
    # overlaps its first entry)
    first = raw[0][4] if raw else end
    key, own_faces, j = struct.pack("<I", own), [], s0
    while True:
        j = b.find(key, j, first)
        if j < 0 or j + 12 > len(b):
            break
        if j >= 4 and b[j - 3] & 0x80:      # a feature reference: its tag sits 4 bytes before
            own_faces.append(struct.unpack_from("<I", b, j + 8)[0])
        j += 1
    n_faces = 0
    if 1 in own_faces:                      # (the list's own header comes first)
        own_faces = own_faces[own_faces.index(1):]
    for n, v in enumerate(own_faces, 1):   # the running numbers 1, 2, 3 … of its own faces
        if v != n:
            break
        n_faces = n
    refs = []
    if n_faces and len(raw) >= 4 * n_faces:
        refs = raw[:4 * n_faces]
    elif k is not None:
        # the run of face-reference records after the feature; the first other record ends it
        stop, started = end, False
        for x in recs[k + 1:]:
            if x.offset >= end:
                break
            ref_rec = x.cls.endswith("IdRep_c") or x.cls in ("moFR_c", "moEdgeRef_c")
            if x.cls in _RESULT or (started and not ref_rec):
                stop = x.offset
                break
            started = started or ref_rec
        refs = [r for r in raw if r[4] < stop]
    tags = _class_tags(recs)
    if k is not None and (not refs or len(refs) % 4):
        refs = _five_ref_edges(recs, k, end, raw, tags) or refs
    if len(refs) % 4:
        upto = next((r.offset for r in recs[k + 1:] if r.offset < end and r.cls in _RESULT), end) if k is not None else end
        refs = _trailing_edges([r for r in raw if r[4] < upto]) or refs
    if grouped and (not refs or len(refs) % 4):
        # else the groups each edge is written in
        refs = _edge_groups(b, raw, s0, end)
    borders = refs
    if grouped and explicit:
        groups = _edge_groups(b, raw, s0, end)
        if groups:
            refs = groups
    if grouped:
        # (never fewer edges than the reading it replaces: a list that breaks off early isn't the
        # whole selection)
        selected = _selected_edges(b, every, borders) if own_faces_first else []
        if selected and (len(borders) % 4 or len(selected) >= len(borders)):
            refs = selected
    if full_round:
        refs = _full_round_refs(b, every)
    if not refs or len(refs) % 4:
        return []
    # which class tag is the end face: by name where this stream defines the class, else the tag
    # whose references are all 0 or 1 (a sketch entity's number runs higher)
    named = _end_face_tags(refs, tags)
    if not named:
        small = {t for t, *_r in refs} - {t for t, _fd, v, _n, _o in refs if v > 1}
        named = small if len(small) == 1 else {t for t, _fd, v, nxt, _o in refs if v in (0, 1) and nxt < 16}
        if tagged is not None:
            tagged.extend(r[:4] for r in refs)
    regional = region_end_tags(refs, tags)
    faces = [("end" if t in named or t in regional and v < 2 else "side", fd, v) for t, fd, v, _n, _o in refs]
    return [(faces[n], faces[n + 1], faces[n + 2], faces[n + 3]) for n in range(0, len(faces), 4)]


_GROUP_HEAD = bytes([4, 0, 0, 0, 0, 2, 0, 0])


# a list of faces: how many words of it follow (4 for an edge, more for a face with its borders),
# then, at a fixed distance, its first reference
_LIST_HEAD = re.compile(rb"([\x04-\xff])\x00\x00\x00\x00[\x02\x03]\x00\x00", re.S)
_LIST_HEAD_AT = 30


def _selected_edges(b: bytes, every: list, refs: list) -> list:
    """The selected edges, where the references read as the selection (`refs`) are in truth the
    borders of the fillet's own faces. A fillet can first list its faces, each with the faces
    around it: one side, an end, the other side, the other end, in turn. Read as an edge, that
    names the end and one side, an edge lying across the one selected. The edges follow, each
    a list of exactly four: up to the first one repeated, or the next list of a face. Empty where
    `refs` are no such borders or the edges aren't read whole. `every`: all references, the
    fillet's own among them."""
    lists = []                              # (is an edge, its references)
    for r in every:
        if not lists or r[4] - lists[-1][1][-1][4] > 40:
            at = r[4] - _LIST_HEAD_AT
            m = _LIST_HEAD.match(b, at) if at >= 0 else None
            lists.append((None if m is None else m.group(1) == b"\x04", []))
        lists[-1][1].append(r)
    around = {r[4] for edge, g in lists if edge is False for r in g}
    if not any(r[4] in around for r in refs):
        return []
    out, seen = [], set()
    for edge, g in lists:
        if edge is None or (edge is False and not out):
            continue
        key = tuple(r[:3] for r in g)
        if edge is False or key in seen:
            break
        # (a number no sketch entity has: a face named another way, not read)
        if len(g) != 4 or any(r[2] >= 0x8000 for r in g):
            return []
        seen.add(key)
        out.extend(g)
    return out


def _full_round_refs(b: bytes, every: list) -> list:
    """The two edges a full round takes away, each as four references like any fillet's edge. Such a
    fillet has no size: it lists three faces, one side, the other side and the face between them
    that it replaces. Each list is headed by how many words of it follow (`06 00 00 00 00 03 00 00`)
    and names the face, then the faces around it in order. Empty where there are not exactly three
    such lists, or the third does not border both others."""
    lists = []
    for n, r in enumerate(every):
        m = _LIST_HEAD.match(b, r[4] - _LIST_HEAD_AT) if r[4] >= _LIST_HEAD_AT else None
        if m is None or b[r[4] - _LIST_HEAD_AT + 5] != 3:
            continue
        g = every[n:n + m.group(1)[0] - 1]
        if len(g) < 5 or len(g) != m.group(1)[0] - 1 or any(q[4] - p[4] > 72 for p, q in zip(g, g[1:])):
            return []
        lists.append(g)
    if len(lists) != 3:
        return []
    face = lambda r: r[:3]  # noqa: E731
    middle, around = lists[2][0], lists[2][1:]
    out = []
    for side, *_borders in lists[:2]:
        at = [n for n, r in enumerate(around) if face(r) == face(side)]
        if len(at) != 1:
            return []
        out += [middle, side, around[at[0] - 1], around[(at[0] + 1) % len(around)]]
    return out if face(out[1]) != face(out[5]) else []


def _edge_groups(b: bytes, raw: list, s0: int, end: int) -> list:
    """A chamfer's or fillet's edges where its own faces aren't numbered 1…N in order: each edge is a group headed `04 00 00 00 00 02 00 00`
    (four references), a u32, 16 bytes, then its four face references (two sides, two ends).
    The first reference starts within 40 bytes after the 8-byte header; the rest follow at varying
    intervals (variable lengths). A header-shaped run inside a reference is skipped.
    The references read (`raw`), four per header; a group repeated later is the same edge."""
    out, j = [], b.find(_GROUP_HEAD, s0, end)
    while j >= 0:
        inside = [r for r in raw if r[4] > j][:4]
        if not inside or not 8 < inside[0][4] - j <= 48:
            j = b.find(_GROUP_HEAD, j + 1, end)
            continue
        if len(inside) < 4 or any(inside[n + 1][4] - inside[n][4] > 72 for n in range(3)):
            return []
        key = [r[:4] for r in inside]
        if all([r[:4] for r in out[n:n + 4]] != key for n in range(0, len(out), 4)):
            out.extend(inside)
        j = b.find(_GROUP_HEAD, inside[-1][4] + 20, end)
    return out


def _param_value(b: bytes, s: int) -> float | None:
    """The value of a dimension's parameter record starting at s: its name (`FF FE FF`, u8
    length, UTF-16, e.g. "D1"), 8 flag bytes, `FF FF FF FF` and 4 zero bytes, then (2015+) an
    empty text field, then 2 zero bytes and the value as a double, in metres or radians. Saved by
    SolidWorks 2012: `FF FF FF FF`, 2 zero bytes and the double (the older parameter layout). Three
    zero bytes and the parameter's own number (u32) follow the value in both. A round value starts
    with zero bytes, and then only the place of that number tells the layouts apart. A number of
    copies in the newer layout has its u32 where the older one has the double's exponent."""
    i = b.find(b"\xff\xfe\xff", s, s + 16)
    if i < 0 or i + 3 >= len(b):
        return None
    i += 4 + 2 * b[i + 3] + 8
    if b[i:i + 4] != b"\xff\xff\xff\xff":
        return None
    j = i + 8
    if (b[i + 4:i + 10] == bytes(6) and b[i + 14:i + 17] == bytes(3) and b[i + 17:i + 21] != bytes(4)
            and b[i + 21:i + 25] == bytes(4) and (b[i + 13] or b[i + 10:i + 14] == bytes(4))):
        return struct.unpack_from("<d", b, i + 6)[0]
    if b[j:j + 3] == b"\xff\xfe\xff":
        if j + 3 >= len(b):
            return None
        j += 4 + 2 * b[j + 3]
    if b[j:j + 2] == b"\x00\x00" and j + 10 <= len(b):
        return struct.unpack_from("<d", b, j + 2)[0]
    if b[i + 4:i + 6] == b"\x00\x00" and i + 14 <= len(b):
        return struct.unpack_from("<d", b, i + 6)[0]
    return None


def _whole_numbers(b: bytes, s: int, e: int) -> dict:
    """The sketch's parameters that hold a number of copies, by name: the record of `_param_value`
    with a u32 where a size has its double, and 3 more zero bytes. The last record is current."""
    out = {}
    for i, nm in _parameter_records(b, s, e):
        i += 4 + 2 * b[i + 3] + 8
        out.pop(nm, None)
        if b[i:i + 8] != b"\xff" * 4 + bytes(4):
            continue
        i += 8
        if b[i:i + 3] == b"\xff\xfe\xff":
            i += 4 + 2 * b[i + 3]
        if b[i:i + 2] == bytes(2) and b[i + 6:i + 9] == bytes(3) and i + 9 <= e:
            n = struct.unpack_from("<I", b, i + 2)[0]
            if 2 <= n <= 500:
                out[nm] = n
    return out


# the length units KeyWords can show a document's sizes in, as mm: mm, inch, cm, m, foot
_UNITS = (1.0, 25.4, 10.0, 1000.0, 304.8)


def _kw_angle(text: str, b: bytes, lo: int, hi: int) -> float | None:
    """A KeyWords angle in degrees ("12.5°"), exact where the record (`b[lo:hi]`) keeps a double in
    radians that rounds to it."""
    t = html.unescape(text or "")
    m = re.search(r"-?\d+(?:\.(\d+))?", t)
    if not m:
        return None
    v, dec = float(m.group()), len(m.group(1) or "")
    half = 0.5 * 10 ** -dec + 1e-9
    for i in range(lo, max(lo, hi - 8)):
        d = struct.unpack_from("<d", b, i)[0]
        if d == d and 1e-6 < d < math.pi and abs(math.degrees(d) - v) <= half:
            return math.degrees(d)
    return v


def _kw_length(text: str, b: bytes, lo: int, hi: int, unit: list) -> float | None:
    """A KeyWords length in mm. KeyWords shows it in the document's units, rounded as it displays
    it; the feature's record (`b[lo:hi]`) keeps it exact in metres. For each unit (the one found
    earlier in this file first), the record's doubles that round to the shown value are found;
    the commonest is the value, and its unit is kept in `unit[0]`. Where none matches, the value
    as shown, in the unit found earlier (mm if none)."""
    m = re.search(r"-?\d+(?:\.(\d+))?", html.unescape(text or ""))
    if not m:
        return None
    v, dec = float(m.group()), len(m.group(1) or "")
    if v == 0:
        # A displayed zero cannot identify a positive double in the record.
        return 0.0
    # once the unit is known only it; before, the two common ones (a wider unit's window would
    # take unrelated doubles)
    order = [unit[0]] if unit[0] else list(_UNITS[:2])
    for u in order:
        want, half = v * u, 0.5 * 10 ** -dec * u + 1e-9
        found: dict = {}
        for i in range(lo, max(lo, hi - 8)):
            d = struct.unpack_from("<d", b, i)[0] * 1000
            if d == d and abs(d - want) <= half and d > 0:
                found[d] = found.get(d, 0) + 1
        if found:
            unit[0] = u
            return max(found, key=lambda d: (found[d], -abs(d - want)))
    return v * (unit[0] or 1.0)


def _sketch_unit(kw: str, sk: "Sketch") -> float | None:
    """The unit KeyWords shows lengths in (as mm), from a sketch's dimensions: KeyWords' value of
    a length dimension against the sketch's own (exact, in metres)."""
    m = re.search(r'<Sketch [^>]*Name="%s"[^>/]*>(.*?)</Sketch>' % re.escape(html.escape(sk.name)), kw, re.S)
    if not m:
        return None
    shown = dict(re.findall(r'<Dimension Name="(D\d+)">([^<]*)</Dimension>', m.group(1)))
    for name, _cls, val, _h in sk.dims:
        t = html.unescape(shown.get(name, ""))
        x = re.search(r"-?\d+(?:\.(\d+))?", t)
        if not x or "°" in t or not val or float(x.group()) == 0:
            continue
        v, dec = float(x.group()), len(x.group(1) or "")
        for u in _UNITS:
            if abs(abs(val) * 1000 - abs(v) * u) <= 0.5 * 10 ** -dec * u + 1e-9 and abs(v) * u > 10 ** -dec * u:
                return u
    return None


def _depth(b: bytes, recs: list, k: int, end: int) -> float | None:
    """An extrude's depth: the value of its first length parameter, or else of its first distance
    dimension (`ParallelPlaneDistanceDim_c`)."""
    inside = [r for r in recs[k + 1:] if r.offset < end]
    for cls in ("moLengthParameter_c", "ParallelPlaneDistanceDim_c"):
        for r in inside:
            if r.cls == cls:
                v = _param_value(b, _data_start(b, r))
                if v is not None and 1e-7 < abs(v) < 100:
                    return v
                break
    return None


def _raw_end_specs(b, start, end):
    """Find the repeated-enum end-spec layout at a serialized class tag."""
    prefix = b'\x00\x00\x01\x00' + bytes(12)
    pos = start
    out = []
    while True:
        p = b.find(prefix, pos, end)
        if p < 0 or p + 32 > end:
            break
        pos = p + 1
        if p < start + 2:
            continue
        tag = struct.unpack_from('<H', b, p - 2)[0]
        value, echo, zero = struct.unpack_from('<III', b, p + 16)
        if tag & 0x8000 and tag != 0xffff and value in (1, 2) and echo == value - 1 and zero == 0 and b[p+28:p+32] == b'\x01\x00\x00\x01':
            out.append((tag, value))
    return out


def _end_type(b: bytes, recs: list, k: int, end: int) -> int | None:
    """An extrude's `moEndSpec_c` type: the u32 sixteen bytes into the object. The fixed object
    prefix and small enum reject drifted records that only carry the estimated class tag."""
    for r in recs[k + 1:]:
        if r.offset >= end:
            break
        if r.cls != "moEndSpec_c":
            continue
        s = _data_start(b, r)
        if s + 20 > end or b[s:s + 2] != bytes(2) or b[s + 2:s + 4] not in (b"\x00\x00", b"\x01\x00"):
            continue
        value = struct.unpack_from("<I", b, s + 16)[0]
        if value < 16:
            return value
    # A shifted archive class number can hide a reused end-spec object. Accept
    # the fixed layout only when another independently named extrusion uses the
    # same tag and layout. Each candidate is confined to its feature record.
    from .features import BOSS, CUT, SKETCH, _name, is_feature_class
    extrudes = (BOSS, CUT, 'moCut_c', 'moBoss_c')
    if recs[k].cls not in extrudes:
        return None
    mine = _raw_end_specs(b, recs[k].offset, end)
    if len(mine) != 1:
        return None
    tag, value = mine[0]
    for j, r in enumerate(recs):
        if j == k or r.cls not in extrudes or not _name(b, r):
            continue
        stop = next((q.offset for q in recs[j+1:] if is_feature_class(q.cls) and _name(b, q)), len(b))
        other = _raw_end_specs(b, r.offset, stop)
        if len(other) == 1 and other[0][0] == tag:
            return value
    return None


def _handle_tags_file(b: bytes, tags: dict, recs: list) -> dict:
    """Curve-handle tags for a file whose numbering has drifted before its first sketch, so that
    no sketch brings the handle classes in inline to learn them from . Only where no handle tag
    in any point's list is one the numbering gives a curve class: those tags then take the curve
    classes in the order the stream brings them in (a class's tag is the object count when it came
    in, so the earlier class has the smaller tag), where the counts agree."""
    curve_cls = ("sgLineHandle", "sgArcHandle")
    size = 8 if _short_handles(b, 0, len(b)) else 12
    seen: set = set()
    for m in re.finditer(rb"\xff\xff\x1f\x00", b):
        i = m.start()
        j = b.find(b"\x1e\x00", i + 30, i + 80)
        if j < 0 or j + 22 > len(b) or not (b[j - 2:j] == b"\xf0\x3f" or b[j - 10:j] == b"\xf0\x3f" + bytes(8)):
            continue
        k = j + 22
        for _ in range(16):
            if k + size > len(b):
                break
            t = struct.unpack_from("<H", b, k)[0]
            if not t & 0x8000 or t == 0xFFFF or b[k + 4:k + 8] != b"\xff\xff\xff\xff":
                break
            seen.add(t)
            k += size
    if not seen or any(tags.get(t) in curve_cls for t in seen):
        return {}
    order = list(dict.fromkeys(r.cls for r in recs if r.new_class and r.cls in curve_cls))
    return dict(zip(sorted(seen), order)) if len(seen) == len(order) else {}


def _kw_sketch_dimensions(kw: str) -> dict:
    """Current sketch dimension names and shown values; MOD-DIAM entries need circle validation."""
    out = {}
    for m in re.finditer(r'<Sketch id="\d+" Name="([^"]*)"[^>/]*>(.*?)</Sketch>', kw, re.S):
        out[html.unescape(m.group(1))] = [(nm, html.unescape(text)) for nm, text in
                                          re.findall(r'<Dimension Name="(D\d+)">([^<]*)</Dimension>', m.group(2))]
    return out


def _recover_radius_dimensions(b: bytes, tags: dict, sk: Sketch, kw: str, shown: list) -> None:
    """Recover a missing or misclassified R/Ø dimension only where its shown value, one raw
    parameter and one existing curve all agree. Other entity parameters are not dimension evidence."""
    unit = _sketch_unit(kw, sk)
    if unit is None:
        return
    parameters = _parameter_records(b, sk.offset, sk.end)
    def radius(curve):
        cid = sk.curve_of.get(curve, "")
        if cid.startswith("c"):
            return sk.circles[int(cid[1:]) - 1][1]
        if cid.startswith("a"):
            a, _b, centre = sk.arcs[int(cid[1:]) - 1]
            return math.dist(sk.points[a], sk.points[centre])
        return None

    for nm, text in shown:
        kind = "radius" if text.lstrip().upper().startswith("R") else "diameter" if text.lstrip().startswith("Ø") else None
        x = re.search(r"\d+(?:\.(\d+))?", text)
        if kind is None and (text.lstrip().upper().startswith("DIA") or "MOD-DIAM" in text.upper()):
            kind = "diameter"
        if kind is None or not x:
            continue
        target = float(x.group()) * unit / 1000
        tolerance = (0.5 * 10 ** -len(x.group(1) or "")) * unit / 1000 + 1e-12
        valid_existing = False
        for existing in sk.dims:
            if existing[0] != nm or existing[1] != "sgCircleDim":
                continue
            for curve in dict.fromkeys(("arc", h) for c, h in existing[3] if c == "sgArcHandle"):
                r = radius(curve)
                if r is not None and abs((r if kind == "radius" else 2 * r) - target) <= tolerance:
                    valid_existing = True
        if valid_existing:
            continue
        accepted = []
        for j, name in parameters:
            value = _param_value(b, max(0, j - 2)) if name == nm else None
            if value is None or abs(abs(value) - target) > tolerance:
                continue
            handles = list(dict.fromkeys(_dimension_handles(b, tags, j, sk.end, parameters, sk.short_handles)))
            curves = list(dict.fromkeys(("arc", h) for c, h in handles if c == "sgArcHandle" and ("arc", h) in sk.curve_of))
            for curve in curves:
                r = radius(curve)
                if r is not None and abs((r if kind == "radius" else 2 * r) - target) <= tolerance:
                    accepted.append((curve, value, handles))
        distinct = {(curve, round(value, 15)) for curve, value, _handles in accepted}
        if len(distinct) == 1:
            recovered = (nm, "sgCircleDim", accepted[0][1], accepted[0][2])
            index = next((i for i, d in enumerate(sk.dims) if d[0] == nm), None)
            if index is None:
                sk.dims.append(recovered)
            else:
                sk.dims[index] = recovered


# --- sketch geometry (shared with the design writer) -----------------------------------------
def _arc_ends(sk: Sketch, a: int, c: int, ctr: int, index: int | None = None) -> tuple[int, int]:
    ends = _preferred_arc_ends(sk, a, c, ctr)
    if index is None:
        matches = [n for n, (x, y, q) in enumerate(sk.arcs) if q == ctr and
                   ((x == a and y == c) or (x == c and y == a))]
        index = matches[0] if len(matches) == 1 else None
    if index in sk.arc_starts:      # its record says which way it is drawn
        return (a, c) if sk.arc_starts[index] == a else (c, a)
    return ends[::-1] if index is not None and index in getattr(sk, "_sweep_flips", ()) else ends


def _preferred_arc_ends(sk: Sketch, a: int, c: int, ctr: int) -> tuple[int, int]:
    """(start, end) so that the arc runs anticlockwise from start to end as drawn."""
    P = sk.points
    key = lambda pid: (round(P[pid][0], 9), round(P[pid][1], 9))
    cx, cy = P[ctr]
    for e, other_end in ((a, c), (c, a)):
        for l1, l2 in sk.lines:
            if key(e) not in (key(l1), key(l2)):
                continue
            o = l2 if key(e) == key(l1) else l1
            dx, dy = P[e][0] - P[o][0], P[e][1] - P[o][1]          # the line arriving at e
            rx, ry = P[e][0] - cx, P[e][1] - cy
            L = math.hypot(dx, dy) * math.hypot(rx, ry)
            if L == 0 or abs(dx * rx + dy * ry) > 1e-6 * L:
                continue                                         # not a smooth joint
            ccw_leaves = -ry * dx + rx * dy > 0                  # anticlockwise from e carries on
            return (e, other_end) if ccw_leaves else (other_end, e)
    (ax, ay), (bx, by) = P[a], P[c]
    sweep = (math.atan2(by - cy, bx - cx) - math.atan2(ay - cy, ax - cx)) % (2 * math.pi)
    short = (c, a) if sweep > math.pi + 1e-12 else (a, c)
    # Prefer the far-side sweep when two recorded parallel sides extend away
    # from the centre. Both sweeps can close the profile, so the rebuild
    # search also tries the complementary sweep.
    if not any(kind == "arc" and len(g) == 3 and g[2] == ctr and {g[0], g[1]} == {a, c}
               for (kind, _), g in sk.srec_geom.items()):
        return short
    sides = []
    for e in (a, c):
        incident = []
        for n, (l1, l2) in enumerate(sk.lines):
            if n in sk.construction:
                continue
            if key(e) == key(l1):
                incident.append(l2)
            elif key(e) == key(l2):
                incident.append(l1)
        if len(incident) != 1:
            return short
        dx, dy = P[incident[0]][0] - P[e][0], P[incident[0]][1] - P[e][1]
        length = math.hypot(dx, dy)
        rx, ry = P[e][0] - cx, P[e][1] - cy
        radius = math.hypot(rx, ry)
        if length < TOL or radius < TOL or dx * rx + dy * ry <= 1e-6 * length * radius:
            return short
        sides.append((dx / length, dy / length))
    if math.hypot(sides[0][0] - sides[1][0], sides[0][1] - sides[1][1]) <= 1e-6:
        return short[1], short[0]
    return short


def _loops(sk: Sketch) -> list[tuple[list[str], list[tuple[float, float]]]]:
    """Closed loops of the sketch's curves: (curve ids as sketch_feature names them, a polygon
    through the loop for nesting tests)."""
    P = sk.points
    edges = []  # (curve id, a, b, sample points)
    for n, (a, c) in enumerate(sk.lines):
        if n not in sk.construction:      # construction lines bound no profile
            edges.append((f"l{n + 1}", a, c, [P[a], P[c]]))
    for n, (a, c, ctr) in enumerate(sk.arcs):
        if n in sk.construction_arcs or n in sk.arc_construction:
            continue
        cx, cy = P[ctr]
        r = math.hypot(P[a][0] - cx, P[a][1] - cy)
        a2, c2 = _arc_ends(sk, a, c, ctr, n)   # anticlockwise from start to end, as the design writes it
        t0 = math.atan2(P[a2][1] - cy, P[a2][0] - cx); t1 = math.atan2(P[c2][1] - cy, P[c2][0] - cx)
        if t1 <= t0:
            t1 += 2 * math.pi
        # the whole arc, not its chord: whether a loop lies inside another is decided by these
        # points, and an arc bulging outward can put a hole outside its outline's chord
        # A bulging arc can change the nesting of a hole.
        k = max(2, int(math.ceil((t1 - t0) / (math.pi / 8))))
        poly = [(cx + r * math.cos(t0 + (t1 - t0) * i / k), cy + r * math.sin(t0 + (t1 - t0) * i / k))
                for i in range(k + 1)]
        edges.append((f"a{n + 1}", a, c, poly))
    for n, (a, c, apex, rho) in enumerate(sk.conics):
        weight = rho / (1 - rho)
        pa, pc, px = P[a], P[c], P[apex]
        poly = []
        for k in range(9):
            t = k / 8
            k0, k1, k2 = (1 - t) ** 2, 2 * t * (1 - t) * weight, t * t
            total = k0 + k1 + k2
            poly.append(((k0 * pa[0] + k1 * px[0] + k2 * pc[0]) / total,
                         (k0 * pa[1] + k1 * px[1] + k2 * pc[1]) / total))
        edges.append((f"n{n + 1}", a, c, poly))
    loops = []
    for n, fit in enumerate(sk.splines):
        if n in sk.construction_splines:
            continue
        poly = splines.outline(sk, n)
        if poly and math.dist(P[fit[0]], P[fit[-1]]) < TOL:     # (closed)
            loops.append(([f"s{n + 1}"], poly[:-1]))
        elif poly:
            edges.append((f"s{n + 1}", fit[0], fit[-1], poly))
    for n, (ctr, r) in enumerate(sk.circles):
        if n in sk.construction_circles:  # construction circles bound no profile either
            continue
        cx, cy = P[ctr]
        loops.append(([f"c{n + 1}"], [(cx + r * math.cos(2 * math.pi * k / 16), cy + r * math.sin(2 * math.pi * k / 16)) for k in range(16)]))
    for n, (centre, major, radius) in enumerate(sk.ellipses):
        cp, mp = P[centre], P[major]
        a = math.dist(cp, mp)
        ex, ey = (mp[0] - cp[0]) / a, (mp[1] - cp[1]) / a
        poly = [(cp[0] + a * math.cos(t) * ex - radius * math.sin(t) * ey,
                 cp[1] + a * math.cos(t) * ey + radius * math.sin(t) * ex)
                for t in (2 * math.pi * k / 32 for k in range(32))]
        loops.append(([f"e{n + 1}"], poly))
    # join points at the same place (a junction can be two point records)
    key = lambda pid: (round(P[pid][0], 9), round(P[pid][1], 9))
    at = {}
    for e in edges:
        at.setdefault(key(e[1]), []).append(e); at.setdefault(key(e[2]), []).append(e)
    used = set()
    for e in edges:
        if e[0] in used:
            continue
        ids, poly, cur, here = [e[0]], list(e[3]), e, key(e[2])
        used.add(e[0])
        start = key(e[1])
        ok = False
        for _ in range(len(edges)):
            if here == start:
                ok = True
                break
            nxt = [x for x in at.get(here, []) if x[0] not in used]
            if len(nxt) != 1:
                break
            x = nxt[0]; used.add(x[0]); ids.append(x[0])
            fwd = key(x[1]) == here
            poly += x[3] if fwd else x[3][::-1]
            here = key(x[2]) if fwd else key(x[1])
        if ok:
            loops.append((ids, poly))
    return loops


def _inside(pt, poly) -> bool:
    x, y = pt
    c = False
    for (x1, y1), (x2, y2) in zip(poly, poly[1:] + poly[:1]):
        if (y1 > y) != (y2 > y) and x < (x2 - x1) * (y - y1) / ((y2 - y1) or 1e-30) + x1:
            c = not c
    return c


def revolve_axes(sk: Sketch) -> list[str]:
    """Lines a revolve can turn about, with origin-aligned lines considered first."""
    in_loops = {c for ids, _ in _loops(sk) for c in ids}
    free = [n for n in range(len(sk.lines)) if f"l{n + 1}" not in in_loops]
    def origin_axis(n):
        a, b = (sk.points.get(p) for p in sk.lines[n])
        if a is None or b is None:
            return False
        length = math.dist(a, b)
        return (length > 1e-12 and min(math.hypot(*a), math.hypot(*b)) <= 1e-9
                and min(abs(b[0] - a[0]), abs(b[1] - a[1])) <= length * 1e-4)
    # A recorded line can be the sketch axis even when it is not construction
    # geometry. Keep the original order among otherwise equal candidates.
    return [f"l{n + 1}" for n in sorted(free, key=lambda n: (not origin_axis(n), n not in sk.construction))]


def revolve_axis_options(sk: Sketch) -> list[dict]:
    """What a revolve may turn about, most likely first: a line on no loop (a centreline), the
    sketch's own x and y axes (an axis through the origin, often drawn as nothing), then a line
    of the profile itself (the profile sitting on its axis)."""
    free = revolve_axes(sk)
    in_loops = {c for ids, _ in _loops(sk) for c in ids if c.startswith("l")}
    return ([{"type": "sketch_line", "curve": c} for c in free] +
            [{"type": "sketch_axis", "axis": "x"}, {"type": "sketch_axis", "axis": "y"}] +
            [{"type": "sketch_line", "curve": c} for c in sorted(in_loops)])


def _outer_line_loops(sk: Sketch):
    """Outer boundaries of planar line networks with internal dividing lines.

    The ordinary loop reader stops at a junction. For a fully located,
    non-crossing network, walk both sides of every line and retain the
    exterior face of each component. The caller tries this as an alternative
    profile and checks the resulting solid.
    """
    if sk.arcs or sk.circles or getattr(sk, "splines", ()) or len(sk.lines) > 128:
        return None
    points, edges, adjacent = {}, {}, {}
    for i, (a, b) in enumerate(sk.lines):
        if i in sk.construction:
            continue
        if a not in sk.points or b not in sk.points:
            return None
        u, v = (tuple(round(c, 9) for c in sk.points[p]) for p in (a, b))
        if u == v or (u, v) in edges or (v, u) in edges:
            return None
        points[u], points[v] = sk.points[a], sk.points[b]
        edges[u, v] = edges[v, u] = f"l{i + 1}"
        adjacent.setdefault(u, []).append(v)
        adjacent.setdefault(v, []).append(u)
    if not any(len(v) > 2 for v in adjacent.values()) or any(len(v) < 2 for v in adjacent.values()):
        return None
    # Crossing or overlapping lines need intersection records before a planar
    # face walk can identify their boundaries.
    def cross(a, b, c):
        return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])

    segments = [(a, b) for a, ns in adjacent.items() for b in ns if a < b]
    for i, (a, b) in enumerate(segments):
        for c, d in segments[i + 1:]:
            shared = {a, b} & {c, d}
            if shared:
                p = next(iter(shared))
                q, r = next(iter({a, b} - shared)), next(iter({c, d} - shared))
                if abs(cross(p, q, r)) < 1e-18 and sum((q[k] - p[k]) * (r[k] - p[k]) for k in range(2)) > 0:
                    return None
            elif (max(a[0], b[0]) >= min(c[0], d[0]) and max(c[0], d[0]) >= min(a[0], b[0])
                  and max(a[1], b[1]) >= min(c[1], d[1]) and max(c[1], d[1]) >= min(a[1], b[1])
                  and cross(a, b, c) * cross(a, b, d) <= 0 and cross(c, d, a) * cross(c, d, b) <= 0):
                return None
    for p, ns in adjacent.items():
        ns.sort(key=lambda q: math.atan2(q[1] - p[1], q[0] - p[0]))
    visited, faces = set(), []
    for a, b in edges:
        if (a, b) in visited:
            continue
        ring, u, v = [], a, b
        while (u, v) not in visited:
            visited.add((u, v))
            ring.append((u, v))
            ns = adjacent[v]
            u, v = v, ns[(ns.index(u) - 1) % len(ns)]
        if (u, v) != (a, b):
            return None
        area = sum(x[0] * y[1] - y[0] * x[1] for x, y in ring) / 2
        faces.append((ring, area))
    # A connected component's exterior has the opposite orientation to its
    # bounded faces. Group faces by their connected vertices.
    components, seen = [], set()
    for p in adjacent:
        if p in seen:
            continue
        component, todo = set(), [p]
        while todo:
            q = todo.pop()
            if q in component:
                continue
            component.add(q)
            todo.extend(adjacent[q])
        seen.update(component)
        components.append(component)
    result = []
    for component in components:
        candidates = [(ring, area) for ring, area in faces if ring[0][0] in component]
        ring, area = max(candidates, key=lambda item: abs(item[1]))
        if abs(area) < 1e-18 or len({a for a, _ in ring}) != len(ring):
            return None
        result.append(([edges[a, b] for a, b in ring], [points[a] for a, _ in ring]))
    return result


def profile_loops(sk: Sketch, skip=frozenset(), outer=False) -> list[list[str]]:
    """The loops to extrude: those nested inside an even number of others (outlines and islands);
    the loops inside them are holes, as SolidWorks extrudes a sketch. Loops using a curve in
    `skip` are left out before the nesting is worked out."""
    boundaries = _outer_line_loops(sk) if outer else None
    loops = [lp for lp in (boundaries if boundaries is not None else _loops(sk)) if not skip.intersection(lp[0])]
    out = []
    for ids, poly in loops:
        # test a point just inside the loop next to one of its edges: a corner can lie on another
        # loop's edge, and the loop's middle can lie in a hole of its own
        probe = poly[0]
        for (x1, y1), (x2, y2) in zip(poly, poly[1:] + poly[:1]):
            L = math.hypot(x2 - x1, y2 - y1)
            if L < 1e-9:
                continue
            mx, my, nx, ny = (x1 + x2) / 2, (y1 + y2) / 2, -(y2 - y1) / L, (x2 - x1) / L
            for sgn in (1, -1):
                q = (mx + sgn * nx * 1e-6, my + sgn * ny * 1e-6)
                if _inside(q, poly):
                    probe = q
                    break
            else:
                continue
            break
        depth = sum(1 for ids2, poly2 in loops if ids2 is not ids and _inside(probe, poly2))
        if depth % 2 == 0:
            out.append(ids)
    return out
