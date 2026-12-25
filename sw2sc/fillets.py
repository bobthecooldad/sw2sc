"""A fillet's edges in the rebuilt SolidCraft design (F-032).

SolidWorks names a fillet's edges by the faces meeting there (sw2sc.features._edge_refs): a
face swept by a sketch entity of a feature, or a feature's end face (0 start, 1 end).
SolidCraft names an edge the same way (`F5:side:l3|F5:top`, `model.edges`). What the file's
names don't give directly is which of our sketch curves an entity number is (that numbering is
the sketch's own and isn't decoded in every file) and which end face is SolidCraft's start or
top. Both are solved for: an assignment is kept when every edge SolidWorks names is an edge of
the rebuilt body. All assignments that fit are returned; the rebuild check against the part's
own solid picks between them.
"""
from __future__ import annotations

import json
import math
import itertools
import os
import re
import subprocess

MAX_SOLUTIONS = 40    # assignments kept per fillet
BUDGET = 200_000      # matches tried per start before giving it up (no start: the part keeps its solid)
STEPS_PER_LOOK = 32   # steps of the edge search before it asks the clock again
# a face split in pieces carries `#[its neighbours]`; SolidWorks names every piece by its entity too
_FACE = re.compile(r"F(\d+):(?:side:([A-Za-z]+\d+)|(start|top|bottom|end)|blend\((.*)\))(?:#\[.*\])?$")
_NUMBERED_FACE = re.compile(r"F(\d+):face:(\d+)(?:#\[[^\]]*\])?(?:#\d+)?$")
_PAST_FACE = re.compile(r"F(\d+):(past\d+)(?::[^#|]*)?(?:#\[[^\]]*\])?(?:#\d+)?$")
_SHEET_FACE = re.compile(r"F(\d+):(top|bottom|end0|end1|far|near|bend\.[a-z0-9]+)(?::([A-Za-z]+\d+|F\d+:[^#|]+))?(?:#\[[^\]]*\])?(?:#\d+)?$")
_COPIED_FACE = re.compile(r"(F\d+:.+)@F(\d+)\.(\d+)(?:#\[.*\])?(?:#\d+)?")
_CUT_FACE = re.compile(r"#\[F(\d+):side:([A-Za-z]+\d+)\]")
_PIECE_NUMBER = re.compile(r"~\d+$")
_CIRCLE_FACE = re.compile(r":side:c\d+(?:[#|)~]|$)")
_TAB_FACE = re.compile(r"#\[F(\d+):past\d+:[^\],]*\]$")


def _split(name: str) -> list:
    """An edge name's two faces: split at the `|` outside parentheses."""
    parts, depth, cur = [], 0, ""
    for ch in name:
        if ch == "|" and depth == 0:
            parts.append(cur)
            cur = ""
            continue
        depth += (ch == "(") - (ch == ")")
        cur += ch
    return parts + [cur]


def _faces(name: str, design: dict | None = None):
    """(kind, feature id, which) for each face: a side from a sketch curve, an end face (start
    or top), or a fillet's blend, named by the edge it rounds."""
    features = {f["id"]: f for f in (design or {}).get("features", []) if "id" in f}
    # edges with the same two faces are told apart by a number after the name (`F9:side:l5|F9:top~2`)
    parts = _split(_PIECE_NUMBER.sub("", name or ""))
    out = []
    for part in parts:
        m = _NUMBERED_FACE.fullmatch(part)
        if m:
            out.append(("side", int(m[1]), "face:" + m[2]))
            continue
        m = _PAST_FACE.fullmatch(part)
        if m:
            out.append(("side", int(m[1]), m[2]))
            continue
        m = _SHEET_FACE.fullmatch(part)
        if m and design is not None:
            fid, what, curve = int(m[1]), m[2], m[3] or ""
            if what.startswith("end"):
                cut = _CUT_FACE.search(part)
                if cut and int(cut[1]) != fid:
                    out.append(("side", int(cut[1]), cut[2]))
                    continue
                tab = _TAB_FACE.search(part)
                if tab and int(tab[1]) != fid:
                    out.append(("side", int(tab[1]), what))
                    continue
            kind = features.get(fid, {}).get("type")
            nested = not curve or curve.startswith("F")
            if nested and kind == "sheet_flange" and what in ("top", "bottom"):
                face = ("end", fid, what)
            elif nested and kind == "sheet_flange" and what in ("end0", "end1", "far", "near"):
                face = ("side", fid, what)
            elif what in ("top", "bottom") and not curve and kind is not None and not kind.startswith("sheet_"):
                face = ("end", fid, what)
            elif what in ("top", "bottom", "far", "near") and nested:
                face = ("side", fid, what + ":" + curve)
            elif what in ("top", "bottom"):
                face = ("side", fid, curve)
            elif what in ("far", "near"):
                face = ("side", fid, what + ":" + curve)
            elif what in ("end0", "end1"):
                face = ("end", fid, what)
            else:
                face = ("bend", fid, what + ":" + curve)
            out.append(face)
            continue
        # a face a mirror or pattern copied (`F8:side:l4@F9.1`): SolidWorks names it as a side of the
        # mirror or pattern, whichever kind of face it copies
        m = _COPIED_FACE.fullmatch(part)
        if m and m[1].count("[") == m[1].count("]"):
            out.append(("side", int(m[2]), f"{m[1]}@{m[3]}"))
            continue
        m = _FACE.match(part)
        if not m:
            return None
        fid = int(m.group(1))
        out.append(("side", fid, m.group(2)) if m.group(2) else ("end", fid, m.group(3)) if m.group(3)
                   else ("blend", fid, m.group(4)))
    if len(out) != 2:
        return None
    # A chamfer's new face is named by the two faces of the edge it cut.
    # It is a blend of that edge, just like a fillet's explicitly named face.
    if design and any(p.endswith("]") for p in parts):
        chamfers = [(fid, f.get("edge_names", [])) for fid, f in features.items() if f.get("type") == "chamfer"]
        for i, part in enumerate(parts):
            for fid, names in chamfers:
                for edge in names:
                    ab = _split(_PIECE_NUMBER.sub("", edge))
                    if len(ab) == 2 and part in (f"{ab[0]}#[{ab[1]}]", f"{ab[1]}#[{ab[0]}]"):
                        out[i] = ("blend", fid, edge)
    return tuple(out)


def body_faces(design: dict, cli: str, tmp: str) -> list | None:
    """Every face of the design's bodies as `model.faces` gives it (name, plane_normal for a
    flat one, centroid, point)."""
    from .verify import past_deadline
    if past_deadline():
        return None
    src, out, script = (os.path.join(tmp, n) for n in ("pref.solidcraft", "pref.json", "faces.json"))
    with open(src, "w", encoding="utf-8") as fh:
        json.dump(design, fh)
    try:
        ev = json.loads(subprocess.run([cli, "eval", src], capture_output=True, timeout=300).stdout)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None
    names = [b["name"] for b in ev.get("bodies", []) if b.get("name")]
    if not names:
        return None
    with open(script, "w", encoding="utf-8") as fh:
        json.dump({"commands": [{"command": "model.faces", "params": {"body": n}} for n in names]}, fh)
    if os.path.exists(out):
        os.remove(out)
    try:
        subprocess.run([cli, "run", script, "--in", src, "--results", "--json-out", out], capture_output=True, timeout=300)
        with open(out, encoding="utf-8") as fh:
            res = json.load(fh)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None
    return [face for r in (res if isinstance(res, list) else []) for face in r.get("faces", [])]


def _with_pieces(edges: list, all_edges: list) -> list:
    """`edges` and the other pieces of each circle's rim among them, out of `all_edges` (every
    edge as (mid point, name)): SolidWorks names a rim once where SolidCraft may have it in
    pieces (`F2:side:c5|F2:start~2`), each of them to pick where the tangent chain is off."""
    picked = {_PIECE_NUMBER.sub("", n) for _m, n in edges}
    out, have = list(edges), {n for _m, n in edges}
    for mid, name in all_edges:
        pair = _PIECE_NUMBER.sub("", name or "")
        if pair != name and pair in picked and name not in have and _CIRCLE_FACE.search(pair):
            out.append((mid, name))
            have.add(name)
    return out


def whole_circles(design: dict, edges: list, cli: str, tmp: str) -> list:
    """`edges` with every piece of each circle's rim among them, in the design so far."""
    raw: list = []
    return _with_pieces(edges, raw) if body_edges(design, cli, tmp, raw=raw) is not None else list(edges)


def body_edges(design: dict, cli: str, tmp: str, raw: list | None = None, records: list | None = None) -> list | None:
    """Every edge of the design's bodies: (faces, mid point, name). `raw` gets every edge as
    (mid point, name), those whose faces aren't read too (a hole's bore, `F4:bore:side:2`)."""
    res = _edge_answers(design, cli, tmp)
    if res is None:
        return None
    edges = []
    for r in res if isinstance(res, list) else []:
        for e in r.get("edges", []):
            if records is not None:
                records.append(e)
            if raw is not None and e.get("mid") is not None:
                raw.append((e["mid"], e.get("name")))
            fc = _faces(e.get("name"), design)
            if fc:
                edges.append((fc, e["mid"], e["name"]))
    return edges


_LAST_EDGES: list = []   # the design `_edge_answers` had last, and its answer


def _edge_answers(design: dict, cli: str, tmp: str) -> list | None:
    """What SolidCraft lists of each body's edges (the last design's is kept)."""
    from .verify import past_deadline
    if past_deadline():
        return None
    text = json.dumps(design)
    if _LAST_EDGES and _LAST_EDGES[0] == (cli, text):
        return _LAST_EDGES[1]
    src, out, script = (os.path.join(tmp, n) for n in ("pre.solidcraft", "pre.json", "edges.json"))
    with open(src, "w", encoding="utf-8") as fh:
        fh.write(text)
    try:
        ev = json.loads(subprocess.run([cli, "eval", src], capture_output=True, timeout=300).stdout)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None
    names = [b["name"] for b in ev.get("bodies", []) if b.get("name")]
    if not names:
        return None
    with open(script, "w", encoding="utf-8") as fh:
        json.dump({"commands": [{"command": "model.edges", "params": {"body": n}} for n in names]}, fh)
    if os.path.exists(out):
        os.remove(out)
    try:
        subprocess.run([cli, "run", script, "--in", src, "--results", "--json-out", out], capture_output=True, timeout=300)
        with open(out, encoding="utf-8") as fh:
            res = json.load(fh)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None
    _LAST_EDGES[:] = [(cli, text), res]
    return res


def _inherited_edge_sets(fillet, design_id, sc, records, selected):
    """Offer edges inherited from an earlier feature at an extrude's end.

    A cut can meet the old body's boundary. The file may name both faces of
    that edge through the cut, while the rebuilt body retains the older side.
    The endpoint references and the prefix's actual vertices bound the search.
    """
    if len(fillet.edges) != len(fillet.edge_ends) or len(selected) != len(fillet.edges):
        return []
    special = []
    for i, ((a, b), (c, d)) in enumerate(zip(fillet.edges, fillet.edge_ends)):
        if (a[0] != b[0] and {a[0], b[0]} == {"end", "side"} and a[1] == b[1]
                and c[0] == d[0] == "side" and c[1] == d[1] != a[1]
                and a[1] in design_id and c[1] in design_id and design_id[c[1]] < design_id[a[1]]):
            special.append((i, design_id[a[1]], design_id[c[1]]))
    if not special or len({(a, b) for _, a, b in special}) != 1:
        return []
    target, older = special[0][1:]
    indices = {i for i, _, _ in special}
    regular = [v for i, v in enumerate(selected) if i not in indices]
    if not regular or len({n for _, n in regular}) != len(regular):
        return []
    if len({n for _, n in selected}) == len(selected):
        return []  # the ordinary solution already names distinct edges
    by_name = {n: fc for fc, _mid, n in sc}
    ends = {f for i in indices for f in by_name.get(selected[i][1], ()) if f[0] == "end" and f[1] == target}
    if len(ends) != 1:
        return []
    end = next(iter(ends))
    by_record = {e.get("name"): e for e in records}
    vertices = [tuple(by_record[n][k]) for _, n in regular if n in by_record
                for k in ("start", "end") if by_record[n].get(k)]
    if not vertices:
        return []
    candidates = []
    for fc, mid, name in sc:
        if end not in fc or not any(f[0] == "side" and f[1] == older for f in fc):
            continue
        e = by_record.get(name, {})
        hits = sum(any(math.dist(e[k], v) <= 1e-5 for v in vertices) for k in ("start", "end") if e.get(k))
        if hits:
            candidates.append((hits, e.get("length", float("inf")), name, mid))
    candidates.sort(key=lambda e: (e[0] != 1, e[1], e[2]))
    out = []
    for subset in itertools.islice(itertools.combinations(candidates[:24], len(special)), 8):
        replacement = iter((mid, name) for _hits, _length, name, mid in subset)
        edges = [next(replacement) if i in indices else v for i, v in enumerate(selected)]
        if len({n for _, n in edges}) == len(edges):
            out.append((edges, []))  # face assignments must be resolved again for later features
    return out


def solve(sw_edges: list, sc_edges: list, design_id: dict, sketch_curves: dict, known: list | None = None,
          blends: dict | None = None, ends: list | None = None, all_edges: list | None = None,
          max_skip: int = 0) -> list:
    """Assignments of SolidWorks faces to SolidCraft's that make every edge in `sw_edges` an
    edge of `sc_edges`; each solution is the list of SolidCraft edges (mid point, name), in the
    order SolidWorks lists them, with every assignment that reaches it (the same edges can be
    reached with two entities swapped, and a later fillet may tell them apart). `design_id`:
    SolidWorks feature id -> design feature id; `sketch_curves`: design feature id -> the curve
    ids its faces can come from; `blends`: design id of an earlier fillet -> its edges' names
    (its faces are the rounds of those edges); `known`: the assignments earlier fillets left
    open (an entity number means the same curve in every fillet).

    A constraint search: the edge with the fewest consistent matches goes next, and a branch
    stops as soon as some edge has none. `ends`: for each edge the two faces at its ends; each
    borders a face of the edge, so their SolidCraft faces must share an edge too (`all_edges`:
    every edge of the body, smooth ones included). It stops when the rebuild's time is up, with
    what it has: a search over many edges can take minutes, and nothing is built after that."""
    from .verify import past_deadline
    if past_deadline():
        return []
    steps, stopped = [0], [False]
    blends = blends or {}
    def kinds_fit(ref, face):
        d = design_id.get(ref[1])
        if d is None or face[1] != d:
            return False
        if ref[0] == "end":
            return face[0] == "end"
        return face[0] == ("blend" if d in blends else "side")

    # SolidWorks gives the faces a mirror or pattern copied one number for all of them or several, so
    # such a reference can be any of its copies and is bound to none. Beside one, a face can be a
    # copy of its own (`F8:side:l1@1` for a side of F8)
    copiers = {f[1] for e in sc_edges for f in e[0] if "@" in f[2]}
    copied = {r for e in sw_edges for r in e if r[0] == "side" and design_id.get(r[1]) in copiers}

    def copy_of(ref, face, beside):
        d = design_id.get(ref[1])
        return (ref[0] == "side" and "@" in face[2] and d is not None and
                (face[1] == d or beside in copied and face[2].startswith(f"F{d}:side:")))

    def pair_fits(a, f1, b, f2):
        return (kinds_fit(a, f1) or copy_of(a, f1, b)) and (kinds_fit(b, f2) or copy_of(b, f2, a))

    # each SolidWorks edge's possible SolidCraft edges, by kind and feature alone
    # (an edge SolidWorks gives as one face twice, a cylinder's rim: any edge of that face)
    pool = [[e for e in sc_edges if pair_fits(a, e[0][0], b, e[0][1]) or pair_fits(a, e[0][1], b, e[0][0]) or
             (a == b and a not in copied and (kinds_fit(a, e[0][0]) or kinds_fit(a, e[0][1])))] for a, b in sw_edges]
    # (more edges that no edge of the body can be than may be left out end it here:
    # `_partial_solutions` asks once for each edge and face, hundreds of times)
    if sum(not p for p in pool) > max_skip:
        return []
    solutions = []
    plain = lambda f: f if f[0] != "side" else ("side", f[1], f[2])  # noqa: E731
    touching = {frozenset(map(plain, fc)) for fc, _m, _n in (all_edges or sc_edges)}
    # (face ref, face ref) pairs that must touch: an edge's end faces border its faces
    borders: dict = {}
    for (a, b), e2 in zip(sw_edges, ends or []):
        for x in e2:
            for y in (a, b):
                if x != y and x[0] == y[0] == "side":
                    borders.setdefault(x, set()).add(y)
                    borders.setdefault(y, set()).add(x)
    # the outline a side is of, as the number of the feature's sides that meet one after another (1:
    # a closed curve's, a hole's or a disc's), and in SolidWorks whether its edges name all of it
    meets: dict = {}
    for pair in touching:
        if len(pair) == 2 and all(f[0] == "side" for f in pair) and len({f[1] for f in pair}) == 1:
            for f in pair:
                meets.setdefault(f, set()).update(pair - {f})
    own = {r: {b for b in bs if b[1] == r[1]} for r, bs in borders.items()}

    def reached(start, graph):
        everything, left = {start}, [start]
        while left:
            new = graph.get(left.pop(), set()) - everything
            everything |= new
            left += new
        return everything

    outline = {}
    for r in {r for e in sw_edges for r in e if r[0] == "side"} if ends else ():
        group = reached(r, own)
        outline[r] = len(group), (r not in borders if len(group) == 1 else all(len(own[x]) > 1 for x in group))
    outline_of = {plain(f): len(reached(plain(f), meets)) for es in pool for e in es for f in e[0]}
    # a curve whose face comes in pieces (SolidCraft's `#[...]` names) can be several SolidWorks
    # entities: SolidWorks drew collinear lines where the sketch as read has one
    pieces: dict = {}
    for _fc, _m, name in (all_edges or sc_edges):
        for m in re.finditer(r"F(\d+):side:([A-Za-z]+\d+)(#\[[^\]]*\])", name):
            pieces.setdefault((int(m.group(1)), m.group(2)), set()).add(m.group(3))
    split = {k: len(v) for k, v in pieces.items()}   # a curve in n pieces hosts up to n entities

    def fits(ref, face, amap, beside):
        """The bindings `ref -> face` adds to `amap`, or None if it can't."""
        if copy_of(ref, face, beside):
            return {}
        kind, fid, v = ref
        d = design_id.get(fid)
        if d is None or face[1] != d:
            return None
        if ref in amap:
            return {} if amap[ref] == face else None
        if kind == "side":
            want = "blend" if d in blends else "side"
            pool = blends[d] if d in blends else sketch_curves.get(d, [])
            if face[0] != want or face[2] not in pool:
                return None
            for nb in borders.get(ref, ()):
                if nb in amap and amap[nb] != face and frozenset((face, amap[nb])) not in touching:
                    return None   # SolidWorks says these faces meet; these SolidCraft faces don't
            sharers = [r2 for r2, val in amap.items() if r2 != ref and r2[0] == "side" and r2[1] == fid and val == face]
            # a curve in n pieces can be n entities; and SolidWorks may have drawn as two collinear
            # lines what the sketch as read has as one: an entity next to the one holding the
            # curve (their faces meet, SolidWorks says) may share it
            if len(sharers) >= split.get((face[1], face[2]), 1) and not all(x in borders.get(ref, ()) for x in sharers):
                return None   # other entities have that curve already
            return {ref: face}
        if face[0] != "end":
            return None
        other = amap.get(("end", fid, 1 - v))
        if other is not None and other[2] == face[2]:
            return None       # start and end are two faces
        return {ref: face}

    work = [0]
    place = {name: k for k, name in enumerate(dict.fromkeys(e[2] for e in sc_edges))}
    alike = [frozenset(e) if copied.intersection(e) else None for e in sw_edges]

    def matches(i, amap, used):
        a, b = sw_edges[i]
        out, twins = [], set()
        for fc, mid, name in pool[i]:
            work[0] += 1
            for f1, f2 in ((fc[0], fc[1]), (fc[1], fc[0])):
                b1 = fits(a, f1, amap, b)
                if b1 is None:
                    continue
                if a == b and a not in copied:
                    # SolidWorks gives one face for it (a cylinder's rim between its end and its
                    # side): an edge of that face, the other face left open
                    b2 = {}
                else:
                    b2 = fits(b, f2, {**amap, **b1}, a)
                    if b2 is None:
                        continue
                if any(name == n for _pair, n in used):
                    # an edge already taken: only by an entity sharing its curve with a neighbour
                    # (two collinear SolidWorks faces, one SolidCraft face, one edge along both)
                    shared = any(r[0] == "side" and any(r2 != r and amap.get(r2) == fb_ for r2 in amap)
                                 for r, fb_ in ((a, f1), (b, f2)))
                    if not shared:
                        # or by its twin, last: an edge SolidWorks has in pieces, each with the same
                        # two faces, can be whole here
                        if a in copied or b in copied or (frozenset((a, b)), name) not in used:
                            continue
                        twins.add(len(out))
                out.append(((mid, name), {**b1, **b2}))
        # faces no other entity has first: sharing a split curve is the exception. Then those of an
        # outline with as many sides: a hole's rim or a slot's on a plate's outline is found wrong
        # only once the outline runs out of edges, after thousands of steps
        def unlike(binds):
            count = 0
            for r, fc in binds.items():
                if r in outline:
                    n, whole = outline[r]
                    count += outline_of[plain(fc)] != n if whole else outline_of[plain(fc)] < n
            return count
        order = {id(o): (k in twins, sum(1 for r, fc in o[1].items() if fc in amap.values()), unlike(o[1])) for k, o in enumerate(out)}
        out.sort(key=lambda o: order[id(o)])
        return out

    def walk(left, amap, used, picked):
        steps[0] += 1
        if steps[0] % STEPS_PER_LOOK == 0:
            stopped[0] = stopped[0] or past_deadline()
        if stopped[0] or len(solutions) >= MAX_SOLUTIONS or work[0] > BUDGET:
            return
        if not left:
            solutions.append(([picked[i] for i in sorted(picked)], amap))
            return
        best = None
        for i in left:
            opts = matches(i, amap, used)
            if not opts:
                return            # this branch can't name that edge
            if best is None or len(opts) < len(best[1]):
                best = (i, opts)
        i, opts = best
        # edges SolidWorks names alike, on copied faces: in the body's order, not in every order
        last = max((place[e[1]] for j, e in picked.items() if alike[i] and alike[j] == alike[i]), default=-1)
        opts = [o for o in opts if place[o[0][1]] > last]
        rest = [j for j in left if j != i]
        for e, binds in opts:
            walk(rest, {**amap, **binds}, used | {(frozenset(sw_edges[i]), e[1])}, {**picked, i: e})

    # restarts: each way of placing the most constrained edge is searched on its own budget,
    # so a wrong start that runs long can't starve the right one
    every_edge = list(range(len(sw_edges)))
    # all the search asks of a start: the faces of these edges' references, of those beside them and
    # of their features' other ends, and what else is on a face an edge could take. Starts that
    # differ in other faces only (an earlier fillet's, elsewhere) are one search: where that found
    # nothing it isn't run again
    asked = {x for e in sw_edges for r in e for x in (r, ("end", r[1], 1 - r[2]), *borders.get(r, ()))}
    taken_faces = {f for es in pool for e in es for f in e[0]}
    nothing = set()
    for k in known or [{}]:
        stopped[0] = stopped[0] or past_deadline()
        if stopped[0]:
            break
        same = frozenset((r, f) for r, f in k.items() if r in asked or f in taken_faces)
        if same in nothing:
            continue
        had = len(solutions)
        firsts = [(i, matches(i, dict(k), frozenset())) for i in every_edge]
        dead = sum(not o for _i, o in firsts)
        if dead > max_skip or dead == len(firsts):
            continue
        live = [i for i, opts in firsts if opts]
        i0, opts = min((x for x in firsts if x[1]), key=lambda x: len(x[1]))
        for e, binds in opts:
            work[0] = 0
            walk([j for j in live if j != i0], {**k, **binds}, frozenset({(frozenset(sw_edges[i0]), e[1])}), {i0: e})
            if stopped[0] or len(solutions) >= MAX_SOLUTIONS:
                break
        if len(solutions) == had:
            nothing.add(same)
    # the same edges reached by different assignments are one answer, keeping the assignments
    groups: dict = {}
    for s, amap in solutions:
        key = frozenset(n for _m, n in s)
        if key not in groups:
            groups[key] = (s, [])
        if amap not in groups[key][1]:
            groups[key][1].append(amap)
    return sorted(groups.values(), key=lambda s: -len(s[0]))


def _partial_solutions(sw_edges, sc_edges, design_id, curves, known, blends, ends, all_edges):
    """Try selections where a later operation removed a named edge or face.

    A partial selection is only a rebuild candidate. The complete solid still
    has to pass the normal geometry checks.
    """
    if len(sw_edges) < 3:
        return []
    out, seen = [], set()

    def add(solutions):
        for edges, maps in solutions:
            key = frozenset(n for _mid, n in edges)
            if key not in seen and len(out) < MAX_SOLUTIONS:
                seen.add(key)
                out.append((edges, maps))

    for i in range(len(sw_edges)):
        keep = [j for j in range(len(sw_edges)) if j != i]
        local_ends = [ends[j] for j in keep] if len(ends) == len(sw_edges) else ends
        add(solve([sw_edges[j] for j in keep], sc_edges, design_id, curves, known, blends, local_ends, all_edges))
    if out or len(sw_edges) < 4:
        return out
    add(solve(sw_edges, sc_edges, design_id, curves, known, blends, ends, all_edges, len(sw_edges) // 2))
    sides = {r for edge in sw_edges for r in edge if r[0] == "side"}
    for side in sorted(sides):
        keep = [j for j, edge in enumerate(sw_edges) if side not in edge]
        if len(keep) < 2 or len(keep) + 1 >= len(sw_edges):
            continue
        local_ends = [ends[j] for j in keep] if len(ends) == len(sw_edges) else ends
        add(solve([sw_edges[j] for j in keep], sc_edges, design_id, curves, known, blends, local_ends, all_edges))
    return out


def _sweep_overlap(a, b, origin, line, normal, side_normal, lo, hi):
    """Does a straight edge overlap a nonzero length of a bounded planar side?

    A merged face can carry one name across several pads. Its edge's midpoint
    may fall outside the pad that owns the source face. Clip the segment in
    the pad's two local coordinates and reject a mere point of contact.
    """
    dot = lambda u, v: sum(x*y for x, y in zip(u, v))  # noqa: E731
    length2 = dot(line, line)
    if length2 <= 1e-18 or math.dist(a, b) <= 1e-9:
        return False
    da, db = ([p[k] - origin[k] for k in range(3)] for p in (a, b))
    if abs(dot(da, side_normal)) > 1e-5 or abs(dot(db, side_normal)) > 1e-5:
        return False
    t0, t1 = 0.0, 1.0
    for x, y, low, high in ((dot(da, line)/length2, dot(db, line)/length2, 0., 1.),
                            (dot(da, normal), dot(db, normal), lo, hi)):
        delta = y - x
        if abs(delta) <= 1e-12:
            if x < low - 1e-7 or x > high + 1e-7:
                return False
        else:
            u, v = sorted(((low-x)/delta, (high-x)/delta))
            t0, t1 = max(t0, u), min(t1, v)
    return (t1 - t0) * math.dist(a, b) > 1e-5


def _straight_edge(record):
    """Return endpoints only when the host reports a consistent straight edge."""
    if not record:
        return None
    a, b, m = (record.get(k) for k in ("start", "end", "mid"))
    length = record.get("length")
    try:
        if (not all(isinstance(p, (list, tuple)) and len(p) == 3 and all(math.isfinite(v) for v in p)
                    for p in (a, b, m)) or not isinstance(length, (int, float)) or not math.isfinite(length)):
            return None
        if abs(length - math.dist(a, b)) > 1e-5 or math.dist(m, [(x+y)/2 for x, y in zip(a, b)]) > 1e-5:
            return None
        return a, b
    except (TypeError, ValueError):
        return None


def _cap_overlap(a, b, polygon, normal, origin):
    """Clip a straight edge to a convex cap, requiring positive overlap."""
    def sub(p, q):
        return [x-y for x, y in zip(p, q)]

    def dot(p, q):
        return sum(x*y for x, y in zip(p, q))

    def cross(p, q):
        return [p[1]*q[2]-p[2]*q[1], p[2]*q[0]-p[0]*q[2], p[0]*q[1]-p[1]*q[0]]

    if abs(dot(sub(a, origin), normal)) > 1e-5 or abs(dot(sub(b, origin), normal)) > 1e-5:
        return False
    turn = dot(cross(sub(polygon[1], polygon[0]), sub(polygon[2], polygon[1])), normal)
    if abs(turn) <= 1e-8:
        return False
    sign = 1 if turn > 0 else -1
    t0, t1 = 0., 1.
    for i, p in enumerate(polygon):
        edge = sub(polygon[(i+1) % len(polygon)], p)
        x, y = (sign * dot(cross(edge, sub(q, p)), normal) for q in (a, b))
        delta = y - x
        if abs(delta) <= 1e-12:
            if x < -1e-7:
                return False
        elif delta > 0:
            t0 = max(t0, -x/delta)
        else:
            t1 = min(t1, -x/delta)
    return (t1 - t0) * math.dist(a, b) > 1e-5


def _rank_by_edge_ends(solutions, fillet, design_id, edges, records):
    """Prefer selections whose two endpoint faces meet the actual edge vertices.

    An intersection can be split by cuts into several edges with the same
    face pair. The source's endpoint references can distinguish those pieces.
    This only orders existing candidates, which still require shape verification.
    """
    if not solutions or len(fillet.edge_ends) != len(fillet.edges) or not fillet.edge_ends:
        return solutions
    tol = 1e-5

    def point(v):
        return tuple(v) if (isinstance(v, (list, tuple)) and len(v) == 3 and
                            all(isinstance(x, (int, float)) and math.isfinite(x) for x in v)) else None

    def unique(items):
        out = {}
        for name, value in items:
            out[name] = None if name in out else value
        return out

    faces = unique((name, fc) for fc, _mid, name in edges)
    rec = unique((r.get("name"), r) for r in records or [])
    buckets = {}
    for name, fc in faces.items():
        r = rec.get(name)
        if not fc or not r:
            continue
        for p in (point(r.get("start")), point(r.get("end"))):
            if p:
                key = tuple(math.floor(x/tol) for x in p)
                buckets.setdefault(key, []).append((p, fc))

    def incident(p):
        key = tuple(math.floor(x/tol) for x in p)
        return {f for off in itertools.product((-1, 0, 1), repeat=3)
                for q, pair in buckets.get(tuple(k+o for k, o in zip(key, off)), ())
                if math.dist(p, q) <= tol for f in pair}

    def supports(ref, main, own, at_vertex):
        kind, fid, _which = ref
        d = design_id.get(fid)
        if d is None or kind not in ("side", "end"):
            return False
        kinds = ("side", "blend") if kind == "side" else ("end",)
        return any(f[0] in kinds and f[1] == d and (ref in main or f not in own) for f in at_vertex)

    wanted = {name for picks, _maps in solutions if len(picks) == len(fillet.edges) for _mid, name in picks}
    scores = {}
    for name, r in rec.items():
        own = faces.get(name)
        if name not in wanted or not r or not own:
            continue
        a, b = point(r.get("start")), point(r.get("end"))
        if not a or not b or math.dist(a, b) <= tol:
            continue  # a closed or unread edge has no distinct vertices here
        scores[name] = (own, incident(a), incident(b))

    def score(solution):
        picks = solution[0]
        if len(picks) != len(fillet.edges):
            return 0
        count = 0
        for (main, ends, (_mid, name)) in zip(fillet.edges, fillet.edge_ends, picks):
            if all(r[1] in {f[1] for f in main} for r in ends):
                continue  # feature identity alone cannot distinguish these faces
            data = scores.get(name)
            if not data:
                continue
            own, a, b = data
            if any(supports(ends[0], main, own, x) and supports(ends[1], main, own, y)
                   for x, y in ((a, b), (b, a))):
                count += 1
        return count

    def rank(s):
        picks = s[0]
        # Several source edges can map to one rebuilt edge after collinear
        # faces merge. Prefer the complete distinct selection when available;
        # a collapsed selection remains a fallback for genuinely merged edges.
        distinct = len({name for _mid, name in picks}) if len(picks) == len(fillet.edges) else 0
        exact = []
        if len(picks) == len(fillet.edges):
            for mapping in s[1]:
                total = 0
                for main, ends, (_mid, name) in zip(fillet.edges, fillet.edge_ends, picks):
                    if name not in scores:
                        continue
                    own, a, b = scores[name]

                    def matches(ref, at):
                        face = mapping.get(ref)
                        return ref not in main and face is not None and face not in own and face in at

                    total += max(int(matches(ends[0], a)) + int(matches(ends[1], b)),
                                 int(matches(ends[0], b)) + int(matches(ends[1], a)))
                exact.append(total)
        return -distinct, -max(exact, default=0), -score(s)

    return sorted(solutions, key=rank)


def _merged_face_edges(prefix, feats, sc, faces, wanted, records=None):
    """Offer a later pad's coplanar face where the body kept an earlier name.

    Side aliases require a bounded straight sweep. Cap aliases additionally
    require a single convex polygon and a positive length of the edge on that cap.
    """
    def sub(a, b):
        return [a[i] - b[i] for i in range(3)]

    def dot(a, b):
        return sum(a[i] * b[i] for i in range(3))

    def cross(a, b):
        return [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]]

    def unit(v):
        length = math.sqrt(dot(v, v))
        return [x / length for x in v] if length > 1e-9 else None

    by_id = {f["id"]: f for f in prefix.get("features", []) if "id" in f}
    by_name = {f["name"]: f for f in by_id.values() if "name" in f}
    params = {p["name"]: p.get("expr") for p in prefix.get("params", []) if "name" in p}

    def number(v):
        try:
            return float(params.get(v, v))
        except (ValueError, TypeError):
            return None

    sweeps, caps = [], []
    for f in feats:
        g = by_name.get(f.name, {})
        if (f.fid not in wanted or f.kind != "boss" or g.get("type") != "extrude" or
                g.get("operation") != "join" or g.get("thin") or g.get("profiles", {}).get("type") != "curves"):
            continue
        ext = g.get("extent", {})
        if (ext.get("convention") != "total_distance" or ext.get("through_all") or
                "distance2" in ext or ext.get("direction") not in ("positive", "negative", "symmetric")):
            continue
        depth = number(ext.get("distance"))
        start = number(ext.get("start_offset", 0))
        if depth is None or start is None:
            continue
        direction = ext["direction"]
        sk = by_id.get(g.get("sketch"), {})
        plane = sk.get("plane", {})
        if sk.get("type") != "sketch" or plane.get("type") != "custom":
            continue
        p = plane.get("plane", {})
        if any(k not in p for k in ("origin", "x_dir", "y_dir")):
            continue
        origin, x, y = (p[k] for k in ("origin", "x_dir", "y_dir"))
        normal = unit(cross(x, y))
        if normal is None:
            continue
        # up to a point: as deep as the point lies from the sketch's plane
        if ext.get("to") is None:
            if depth <= 0:
                continue
            lo, hi = ((start, start + depth) if direction == "positive" else
                      (start - depth, start) if direction == "negative" else
                      (start - depth/2, start + depth/2))
            far = -depth if direction == "negative" else depth
        else:
            far = dot(sub(ext["to"], origin), normal)
            if depth != 0 or start != 0 or abs(far) <= 1e-6:
                continue
            lo, hi = min(far, 0.), max(far, 0.)
        points = sk.get("sketch", {}).get("points", [])
        selected = {c for loop in g["profiles"].get("loops", []) for c in loop}

        def at(i):
            u, v = points[i]["pos"]
            return [origin[k] + u*x[k] + v*y[k] for k in range(3)]

        for c in sk.get("sketch", {}).get("curves", []):
            if c.get("type") != "line" or c.get("construction") or c.get("id") not in selected:
                continue
            try:
                a, b = at(c["a"]), at(c["b"])
                line = sub(b, a)
                side_normal = unit(cross(line, normal))
                if side_normal:
                    sweeps.append((g["id"], c["id"], a, line, normal, side_normal, lo, hi))
            except (KeyError, IndexError, TypeError, ValueError):
                continue

        # A joined pad can inherit the earlier body's coplanar cap name as well
        # as a side name. Restrict this to strictly convex line loops, each beside the others.
        loops = g["profiles"].get("loops", [])
        curves = {c.get("id"): c for c in sk.get("sketch", {}).get("curves", [])}
        if not records or direction not in ("positive", "negative") or start != 0 or not 1 <= len(loops) <= 64:
            continue

        def convex(loop):
            if not 3 <= len(loop) <= 1024 or len(set(loop)) != len(loop):
                return None
            lines = [curves[c] for c in loop]
            if any(c.get("type") != "line" or c.get("construction") for c in lines):
                return None
            pairs = [(c["a"], c["b"]) for c in lines]
            for first in (pairs[0], pairs[0][::-1]):
                ids = list(first)
                for a, b in pairs[1:]:
                    if a == ids[-1]:
                        ids.append(b)
                    elif b == ids[-1]:
                        ids.append(a)
                    else:
                        break
                if len(ids) == len(pairs) + 1 and ids[-1] == ids[0] and len(set(ids[:-1])) == len(pairs):
                    break
            else:
                return None
            polygon = [at(i) for i in ids[:-1]]
            turns = [dot(cross(sub(polygon[(i+1) % len(polygon)], a), sub(b, a)), normal)
                     for i, a in enumerate(polygon) for j, b in enumerate(polygon)
                     if j not in (i, (i+1) % len(polygon))]
            return polygon if turns and (all(t > 1e-8 for t in turns) or all(t < -1e-8 for t in turns)) else None

        def within(p, polygon):
            turns = [dot(cross(sub(polygon[(i+1) % len(polygon)], a), sub(p, a)), normal) for i, a in enumerate(polygon)]
            return all(t > 0 for t in turns) or all(t < 0 for t in turns)

        try:
            polygons = [convex(loop) for loop in loops]
            if None in polygons:
                continue
            # (one within another is a hole's outline)
            if any(within(p, a) for i, a in enumerate(polygons) for j, b in enumerate(polygons) if i != j
                   for p in b + [[sum(v[k] for v in b) / len(b) for k in range(3)]]):
                continue
            for polygon in polygons:
                for which, h in (("start", 0.), ("top", far)):
                    caps.append((g["id"], which, polygon, normal, [origin[k] + h * normal[k] for k in range(3)]))
        except (KeyError, IndexError, TypeError, ValueError):
            continue

    planes = {}
    for face in faces:
        name, normal, point = face.get("name"), face.get("plane_normal"), face.get("point")
        if not name or not normal or not point:
            continue
        parsed = _faces(name + "|" + name, prefix)
        if parsed and parsed[0][0] in ("side", "end"):
            planes[parsed[0]] = (normal, point)

    edge_records = {}
    for record in records or []:
        name = record.get("name")
        edge_records[name] = None if name in edge_records else record

    out = []
    for fc, mid, name in sc:
        choices = []
        for face in fc:
            aliases = [face]
            plane = planes.get(face)
            if plane:
                fn, fp = plane
                for fid, curve, a, line, n, sn, lo, hi in sweeps:
                    if fid <= face[1] or abs(dot(fn, sn)) < 1 - 1e-8 or abs(dot(sub(fp, a), sn)) > 1e-5:
                        continue
                    w = sub(mid, a)
                    along, height = dot(w, line) / dot(line, line), dot(w, n)
                    segment = _straight_edge(edge_records.get(name))
                    overlaps = (_sweep_overlap(*segment, a, line, n, sn, lo, hi) if segment else
                                -1e-7 <= along <= 1 + 1e-7 and lo - 1e-5 <= height <= hi + 1e-5)
                    if overlaps:
                        aliases.append(("side", fid, curve))
                record = edge_records.get(name)
                segment = _straight_edge(record)
                if segment:
                    for fid, which, poly, n, cp in caps:
                        if (fid <= face[1] or abs(dot(fn, n)) < 1 - 1e-8 or abs(dot(sub(fp, cp), n)) > 1e-5):
                            continue
                        if _cap_overlap(*segment, poly, n, cp):
                            aliases.append(("end", fid, which))
            choices.append(aliases)
        out.extend(((a, b), mid, name) for a, b in itertools.product(*choices) if (a, b) != fc)
    return out


def _numbered_faces(fillet, feats: list, design_id: dict) -> dict:
    """The side faces a round names, by the number SolidWorks gives a face: that of the sketch curve
    it is made from (`Sketch.numbered`)."""
    by_fid = {f.fid: f for f in feats}
    sketches = {f.name: f.sketch for f in feats if f.kind == "sketch" and f.sketch}
    out = {}
    for ref in {r for e in [*fillet.edges, *(fillet.edge_ends or ())] for r in e}:
        kind, fid, number = ref
        source = by_fid.get(fid)
        sk = sketches.get(source.profile) if kind == "side" and source is not None and fid in design_id else None
        curve = sk.numbered.get(number) if sk is not None else None
        if curve is not None:
            out[ref] = ("side", design_id[fid], curve)
    return out


def _candidates(prefix: dict, fillet, feats: list, cli: str, tmp: str, known: list | None = None,
                part_edges: list | None = None) -> list:
    """The edge sets the fillet `fillet` could round in the design `prefix` (everything before
    it), each with the assignments of SolidWorks faces that reach it. Smooth edges (an arc running on
    from a line) are no fillet's: they are left out."""
    raw: list = []
    records: list = []
    sc = body_edges(prefix, cli, tmp, raw, records)
    if not sc:
        return []
    every = sc
    smooth = _smooth_pairs(prefix)
    imports = {f["id"] for f in prefix["features"] if f.get("type") == "import"}
    def sharp(edge):
        a, b = edge[0]
        if a[0] == b[0] == "side" and a[1] == b[1]:
            # A periodic face's seam and two halves of the same numbered
            # sheet face are not sharp edges. (An imported body's faces are all numbered: two
            # of them are two faces.)
            if a[2] == b[2] or a[1] not in imports and a[2].startswith("face:") and b[2].startswith("face:"):
                return False
        return True

    def drawn_smooth(edge):
        a, b = edge[0]
        return a[0] == b[0] == "side" and (a[1], frozenset((a[2], b[2]))) in smooth
    not_seams = [e for e in sc if sharp(e)]
    if part_edges:
        # the search keeps so many answers: those on edges the part no longer has first
        there = _still_there(part_edges)
        not_seams.sort(key=lambda e: there(e[1]))
    sc = [e for e in not_seams if not drawn_smooth(e)]
    by_name = {f["name"]: f for f in prefix["features"]}
    design_id = {f.fid: by_name[f.name]["id"] for f in feats if f.name in by_name}
    sketches = {f["id"]: f for f in prefix["features"] if f.get("type") == "sketch"}
    curves = {}
    for f in prefix["features"]:
        sk = sketches.get(f.get("sketch")) if isinstance(f.get("sketch"), int) else None
        if sk:
            curves[f["id"]] = [c["id"] for c in sk["sketch"]["curves"] if not c.get("construction")]
    # an imported body's faces come from no sketch curve, nor do a mirror's or pattern's copies: its
    # numbered faces, and the copies, stand for them
    copies = {f["id"] for f in prefix["features"] if f.get("type") in ("mirror", "pattern")}
    for fc, _mid, _name in sc:
        for kind, fid, which in fc:
            if (fid in imports or fid in copies) and kind == "side" and which not in curves.setdefault(fid, []):
                curves[fid].append(which)
    blends = {f["id"]: f.get("edge_names", []) for f in prefix["features"] if f.get("type") in ("fillet", "chamfer")}
    # A coplanar face can be absent from the ordinary solutions even when
    # other, ambiguous assignments exist. Keep both sets for verification.
    wanted = {r[1] for edge in fillet.edges for r in edge if r[0] in ("side", "end")}
    joined = any(f.fid in wanted and f.kind == "boss" and
                 any(g.get("name") == f.name and g.get("operation") == "join" for g in prefix.get("features", []))
                 for f in feats)
    # the side faces by the numbers of their curves' records, where those say; then as earlier rounds
    # left the faces; then without them, as those may have been another set that only looks right; then with the edges the sketch draws smooth too, as a sketch with several
    # outlines can have a pair of curves that is smooth in one place and not in another
    out = []
    tries = [(known, sc)] + [(None, sc)] * bool(known) + [(None, not_seams)] * (len(not_seams) > len(sc))
    numbered = _numbered_faces(fillet, feats, design_id)
    if numbered:
        agree = [{**k, **numbered} for k in known or () if all(k.get(r, face) == face for r, face in numbered.items())]
        tries = [(agree, sc)] * bool(agree) + [([numbered], sc)] + [([numbered], not_seams)] * (len(not_seams) > len(sc)) + tries
    for bound, offered in tries:
        if out:
            break
        out = solve(fillet.edges, offered, design_id, curves, bound, blends, fillet.edge_ends, every)
        aliases = _merged_face_edges(prefix, feats, offered, body_faces(prefix, cli, tmp) or [], wanted, records) if joined else []
        if aliases:
            extra = solve(fillet.edges, aliases + offered, design_id, curves, bound, blends, fillet.edge_ends, every + aliases)
            seen = {frozenset(n for _m, n in edges) for edges, _maps in out}
            out.extend((edges, maps) for edges, maps in extra if frozenset(n for _m, n in edges) not in seen)
    extra = list(itertools.islice((candidate for edges, _maps in out
                                  for candidate in _inherited_edge_sets(fillet, design_id, sc, records, edges)), 8))
    if extra:
        out = extra + out
    def off_axis(m, p, d):
        w = [m[k] - p[k] for k in range(3)]
        t = sum(w[k] * d[k] for k in range(3))
        return math.sqrt(max(0.0, sum(w[k] * w[k] for k in range(3)) - t * t))
    # the edges its own faces in the part's solid round (each face a cylinder whose axis runs along
    # its edge, 1 to 3 radii from it): the nearest edge to each axis, tried first
    axes = getattr(fillet, "round_axes", None) or []
    if axes:
        got = []
        for p, d, r in axes:
            # (ties, a hole's two rims both a radius off: the one nearer the face's point along the axis)
            along = lambda m, p=p, d=d: abs(sum((m[k] - p[k]) * d[k] for k in range(3)))  # noqa: E731
            # a chamfer's cone: the edge it bevels lies at the cone's own radius (a hole's rim), not
            # the nearest edge (the hole's drill-point edge can be a hair nearer)
            cham = fillet.kind == "chamfer"
            score = (lambda o, r=r: abs(o - r)) if cham else (lambda o: o)  # noqa: E731
            # (a seam, one face meeting itself, is no edge to round)
            near = sorted(((off_axis(mid, p, d), mid, name) for mid, name in raw if len(_split(name or "")) == 2),
                          key=lambda x: (round(score(x[0]), 3), along(x[1])))
            near = [x for x in near if (abs(x[0] - r) <= 0.01 if cham else r * 0.999 <= x[0] <= 3 * r)]
            if not near:
                got = []
                break
            if (near[0][1], near[0][2]) not in got:
                got.append((near[0][1], near[0][2]))
        if got:
            out = [(got, [])] + [o for o in out if sorted(n for _m, n in o[0]) != sorted(n for _m, n in got)]
            return out
    # the edges on the lines the face tags give (the sharp edges it rounds), tried first
    lines = getattr(fillet, "edge_lines", None) or []
    if lines and all(ln is not None for ln in lines):
        got = []
        for (p, d) in lines:
            for _fc, mid, name in every:
                w = [mid[k] - p[k] for k in range(3)]
                t = sum(w[k] * d[k] for k in range(3))
                off = math.sqrt(max(0.0, sum(w[k] * w[k] for k in range(3)) - t * t))
                if off <= 1e-3 and (mid, name) not in got:
                    got.append((mid, name))
        if got and all(any(math.sqrt(max(0.0, sum((m[k] - p[k]) ** 2 for k in range(3)) - sum((m[k] - p[k]) * d[k] for k in range(3)) ** 2)) <= 1e-3
                               for m, _n in got) for p, d in lines):
            tagged = (got, [])
            out = [tagged] + [o for o in out if sorted(n for _m, n in o[0]) != sorted(n for _m, n in got)]
    if not out:
        out = _partial_solutions(fillet.edges, sc, design_id, curves, known, blends, fillet.edge_ends, every)
    return _rank_by_edge_ends(out, fillet, design_id, every, records)


def full_round_radius(design: dict, picked: list, cli: str, tmp: str) -> float | None:
    """The radius (mm) of the full round that replaces the face between these two edges: half the
    distance between them. Only where one radius does it: straight parallel edges whose outer faces
    are flat and square to the face between, or circles on one axis."""
    records: list = []
    if len(picked) != 2 or body_edges(design, cli, tmp, records=records) is None:
        return None
    found = [next((e for e in records if e.get("name") == name and math.dist(e["mid"], mid) < 1e-6), None) for mid, name in picked]
    if None in found:
        return None
    if all(math.dist(e["start"], e["end"]) > 1e-6 for e in found):
        planes = {fc.get("name"): fc.get("plane_normal") for fc in body_faces(design, cli, tmp) or []}
        return _round_between(*found, planes)
    return _round_between(*found, {})


def _round_between(one: dict, two: dict, planes: dict) -> float | None:
    """`full_round_radius` from the two edges' records and the flat faces' normals by name."""
    less = lambda a, b: [x - y for x, y in zip(a, b)]  # noqa: E731
    dot = lambda a, b: sum(x * y for x, y in zip(a, b))  # noqa: E731
    ends = [less(e["end"], e["start"]) for e in (one, two)]
    long = [math.sqrt(dot(v, v)) for v in ends]
    if all(n > 1e-6 for n in long):
        if any(abs(n - e["length"]) > 1e-6 * max(1.0, n) for n, e in zip(long, (one, two))):
            return None                     # (an arc)
        u = [c / long[0] for c in ends[0]]
        if abs(abs(dot(u, ends[1])) - long[1]) > 1e-9 * long[1]:
            return None
        w = less(two["start"], one["start"])
        w = [c - dot(w, u) * x for c, x in zip(w, u)]
        gap = math.sqrt(dot(w, w))
        names = [_split(e["name"]) for e in (one, two)]
        shared = set(names[0]) & set(names[1])
        outer = [next((f for f in n if f not in shared), None) for n in names]
        if gap < 1e-6 or len(shared) != 1 or None in outer:
            return None
        for f in outer:
            n = planes.get(f)
            if n is None or abs(abs(dot(n, w)) - gap * math.sqrt(dot(n, n))) > 1e-6 * gap:
                return None
        return round(gap / 2, 9)
    if any(n > 1e-6 for n in long):
        return None
    centres = [[(a + b) / 2 for a, b in zip(e["start"], e["mid"])] for e in (one, two)]
    spokes = [less(e["start"], c) for e, c in zip((one, two), centres)]
    radii = [math.sqrt(dot(s, s)) for s in spokes]
    if any(abs(2 * math.pi * r - e["length"]) > 1e-6 * e["length"] for r, e in zip(radii, (one, two))):
        return None                         # (not a circle)
    w = less(centres[1], centres[0])
    gap = math.sqrt(dot(w, w))
    if gap < 1e-6:
        gap = abs(radii[0] - radii[1])
        return round(gap / 2, 9) if gap > 1e-6 else None
    if abs(radii[0] - radii[1]) > 1e-6 or any(abs(dot(s, w)) > 1e-6 * gap * r for s, r in zip(spokes, radii)):
        return None
    return round(gap / 2, 9)


def _smooth_pairs(design: dict) -> set:
    """(extrude id, {curve, curve}) for curves of its sketch that meet tangentially."""
    out = set()
    sketches = {f["id"]: f["sketch"] for f in design["features"] if f.get("type") == "sketch"}
    for f in design["features"]:
        sk = sketches.get(f.get("sketch")) if isinstance(f.get("sketch"), int) else None
        if not sk:
            continue
        pts = [p["pos"] for p in sk["points"]]
        ends = {}
        for c in sk["curves"]:
            if c.get("construction") or c["type"] not in ("line", "arc"):
                continue
            for k in ("a", "b"):
                p = pts[c[k]]
                if c["type"] == "line":
                    q = pts[c["b" if k == "a" else "a"]]
                    t = (q[0] - p[0], q[1] - p[1])
                else:
                    o = pts[c["c"]]
                    t = (-(p[1] - o[1]), p[0] - o[0])
                ends.setdefault((round(p[0], 6), round(p[1], 6)), []).append((c["id"], t))
        for here in ends.values():
            for i, (c1, t1) in enumerate(here):
                for c2, t2 in here[i + 1:]:
                    n = (t1[0] ** 2 + t1[1] ** 2) ** 0.5 * (t2[0] ** 2 + t2[1] ** 2) ** 0.5
                    if n and abs(t1[0] * t2[1] - t1[1] * t2[0]) <= 1e-6 * n:
                        out.add((f["id"], frozenset((c1, c2))))
    return out


def candidates(prefix: dict, fillet, feats: list, cli: str, tmp: str, known: list | None = None,
               part_edges: list | None = None) -> list:
    """Try the original selection and any explicitly grouped alternatives, those first where the
    original names one edge, with the same faces at its ends, twice: it holds more than a selection."""
    from dataclasses import replace
    from .verify import MAX_FILLET_CHOICES
    if not getattr(fillet, "edge_alternatives", ()):
        return _candidates(prefix, fillet, feats, cli, tmp, known, part_edges)
    readings = [replace(fillet, edges=edges, edge_ends=ends, edge_lines=[], edge_alternatives=[])
                for edges, ends in fillet.edge_alternatives]
    readings.insert(len(readings) if _repeats_an_edge(fillet) else 0, fillet)
    result: list = []
    for reading in readings:
        limit = len(result) + MAX_FILLET_CHOICES
        for choice in _candidates(prefix, reading, feats, cli, tmp, known, part_edges):
            if len(result) >= limit:
                break
            if not any(choice[0] == old[0] for old in result):
                result.append(choice)
    return result


def _repeats_an_edge(fillet) -> bool:
    named = [(frozenset(e), frozenset(ends)) for e, ends in zip(fillet.edges, getattr(fillet, "edge_ends", None) or [])]
    return len(set(named)) < len(named)


def _still_there(part_edges: list):
    """Whether an edge with a middle (mm) is an edge of the finished part. A whole circle may start
    anywhere on it, so its middle is any point as far from its centre; and a straight edge may have
    been shortened since, so its middle is any point of a straight edge. `part_edges`: (start, end,
    middle, ...) of each edge of the part's own solid."""
    tol = 1e-3
    cells: dict = {}
    for e in part_edges:
        cells.setdefault(tuple(math.floor(x / tol) for x in e[2]), []).append(e[2])
    circles = {(tuple((a + b) / 2 for a, b in zip(e[0], e[2])), math.dist(e[0], e[2]) / 2) for e in part_edges
               if e[0] and e[1] and math.dist(e[0], e[1]) < 1e-6 < math.dist(e[0], e[2])}
    lines = [(e[0], e[1], math.dist(e[0], e[1])) for e in part_edges if e[0] and e[1] and math.dist(e[0], e[1]) > 1e-6
             and math.dist([(a + b) / 2 for a, b in zip(e[0], e[1])], e[2]) < 1e-6]

    def there(mid):
        key = [math.floor(x / tol) for x in mid]
        return (any(math.dist(mid, m) <= tol for off in itertools.product((-1, 0, 1), repeat=3)
                    for m in cells.get(tuple(k + o for k, o in zip(key, off)), ()))
                or any(abs(math.dist(mid, c) - r) <= tol for c, r in circles)
                or any(math.dist(mid, a) + math.dist(mid, c) - length <= 1e-7 for a, c, length in lines))
    return there


def rounded_first(solutions: list, part_edges: list) -> list:
    """Edge sets the part no longer has, first. An edge the fillet or chamfer took away isn't an
    edge of the finished part, so a set with edges that are still there is likely another place
    the names fit too. This only orders the sets."""
    if len(solutions) < 2 or not part_edges:
        return solutions
    there = _still_there(part_edges)
    once = [{name: mid for mid, name in edges} for edges, _maps in solutions]   # (a reading can name an edge several times)
    most = max(map(len, once))
    order = sorted(range(len(once)), key=lambda n: most - len(once[n]) + sum(map(there, once[n].values())))
    return [solutions[n] for n in order]


def choice_limit(fillet) -> int:
    from .verify import MAX_FILLET_CHOICES
    return MAX_FILLET_CHOICES * (2 if getattr(fillet, "edge_alternatives", ()) else 1)
