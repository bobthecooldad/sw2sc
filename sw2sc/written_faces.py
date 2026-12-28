"""The edges of rounds in old files, where a face is written once and named by its number after that.

Newer files write each selected edge as four whole face references. Older ones store every object
once: the first time in full, afterwards as the two-byte number it got when it was written. Numbers
run through the whole stream, one for each class name and one for each object, so a number is known
once one object near it is. A selection is a count and that many lists of four words: the two faces
that meet at the edge, then the two at its ends. Each word is a face in full or a number.

The first number of a selection isn't written. It is the one at which every number the selection
uses lands on a face written before it. A selection whose words don't all resolve is left out,
unless a single number names nothing: the faces at an edge's ends only help find it, and the edges
with that face as a side are left to the rebuild, which has to match the part's solid as always."""
from __future__ import annotations

import re
import struct
from bisect import bisect_right

_HEAD = re.compile(rb"\x01\x00{7}\x04\x00\x00\x00\x00[\x02\x03]\x00\x00", re.S)
_FACE = re.compile(rb"[\x00-\xff][\x80-\xff][\x00-\xff][\x00-\x7f](?=[\x00-\xff][\x80-\xff])", re.S)
_MADE = re.compile(rb"\xff{16}\x00{9,24}", re.S)       # inside the record of an edge that was made
_MADE_LIST = re.compile(rb"[\x00-\xff][\x80-\xff]\x01\x00{7}\x04\x00\x00\x00\x00\x05\x00\x00", re.S)
_SHOWN = re.compile(rb"\xff{4}([\x00-\xff]{8})\x08\x00\x00\x00\x10\x00\x00\x00[\x00-\xff]{8}\1", re.S)
_SHOWN_TWICE = re.compile(rb"(?=\xff{4}([\x00-\xff]{8})\x08\x00\x00\x00\x10\x00\x00\x00[\x00-\xff]{8}([\x00-\xff]{8}))", re.S)
_RADIUS_MARK = b"\xff\xfe\xff\x01R\x00"
_MAX_EDGES = 400
_RUN_GAP, _RUN_DRIFT = 8, 16


class _Unread(Exception):
    pass


def _u16(b, i):
    if not 0 <= i <= len(b) - 2:
        raise _Unread
    return struct.unpack_from("<H", b, i)[0]


def _u32(b, i):
    if not 0 <= i <= len(b) - 4:
        raise _Unread
    return struct.unpack_from("<I", b, i)[0]


def _class(b, i):
    """An object's class: (class name when it is written here, its tag, where the object goes on)."""
    t = _u16(b, i)
    if t == 0xFFFF:
        n = _u16(b, i + 4)
        name = b[i + 6:i + 6 + n]
        if not 3 < n < 60 or not name.isascii():
            raise _Unread
        return name.decode("ascii"), None, i + 6 + n
    if t < 0x8000:
        raise _Unread
    return None, t, i + 2


def _text(b, i):
    if b[i:i + 3] != b"\xff\xfe\xff":
        raise _Unread
    n = _u16(b, i + 3) & 0xFF
    return i + 4 + 2 * n if n < 255 else i + 6 + 2 * _u16(b, i + 4)


class _Face:
    """A face written in full: its class, feature, number there, own object number (from the
    selection's first), the number of the save record it names, and that record's when written here."""
    __slots__ = ("name", "tag", "fid", "value", "ended", "number", "next", "after", "save", "save_here")


def _face(b, i, n):
    f = _Face()
    f.name, f.tag, i = _class(b, i)
    n += f.name is not None
    f.number = n
    n += 1
    if _u16(b, i) >= 0x8000:
        raise _Unread
    name, _t, i = _class(b, i + 2)
    n += (name is not None) + 1
    f.save, f.save_here = _u16(b, i), None
    if f.save >= 0x8000:
        name, _t, i = _class(b, i)
        n += name is not None
        f.save_here = n
        n += 1
        for _ in range(2):                  # the file's folder and name
            if _u16(b, i) >= 0x8000:
                name, _t, i = _class(b, i)
                n += (name is not None) + 1
                i = _text(b, i)
            else:
                i += 2
        i = _text(b, _text(b, i + 7))
        # a last text stands 17 bytes on, or a few more in a record kept from an older save
        j = b.find(b"\xff\xfe\xff", i + 17, i + 30)
        if j < 0:
            raise _Unread
        i = _text(b, j) + 12
    else:
        i += 2
    f.fid, f.value = _u32(b, i), _u32(b, i + 8)
    i += 12
    f.ended = b[i:i + 4] in (b"\xff" * 4, b"\xfe" + b"\xff" * 3)
    f.next, f.after = n, i + 4 * f.ended
    return f


def _faces(b, s, e, fids):
    """The faces written in full between s and e, by where they start."""
    out, i = {}, s
    while i < e:
        m = _FACE.search(b, i, e)
        named = b.find(b"SurfIdRep_c", i, m.start() if m else e)
        at = b.rfind(b"\xff\xff", max(s, named - 40), named) if named >= 0 else -1
        i = m.start() if m else e
        for o in (at, i):
            if o < 0 or o >= e:
                continue
            try:
                f = _face(b, o, 0)
            except _Unread:
                continue
            if f.fid in fids and f.value < 4096 and f.after <= e:
                out[o] = f
                i = f.after - 1
                break
        i += 1
    return out


class _Selection:
    def __init__(self, b, s, e, fids):
        m = _HEAD.search(b, s, e)
        if not m:
            raise _Unread
        head = m.start() - 2
        if b[m.start() - 2:m.start()] == b"_c":
            head = b.rfind(b"\xff\xff", max(s, m.start() - 40), m.start())
        count = _u16(b, head - 2)
        if not 1 <= count <= _MAX_EDGES:
            raise _Unread
        self.faces, self.saves_here, self.saves, self.names, self.lists, self.words = {}, set(), set(), [], [], []
        self.first_tag = None
        # the round's own faces end where the count stands
        before, own, at = {f.after: o for o, f in _faces(b, s, head, fids).items()}, [], head - 2
        while at in before:
            at = before[at]
            own.insert(0, at)
        n = 0
        for x, o in enumerate(own):
            f = self._add(b, o, n)
            n = f.next
            if x == 1 and f.tag and self.names[:1] and self.names[0][0] == 0:
                self.first_tag = f.tag & 0x7FFF     # the class written with the first face
        i = head
        for _ in range(count):
            name, _t, i = _class(b, i)
            if name:
                self.names.append((n, name))
                n += 1
            self.lists.append(n)
            n += 1
            if b[i:i + 8] != b"\x01" + bytes(7) or _u32(b, i + 8) != 4 or b[i + 36:i + 38] != bytes(2):
                raise _Unread
            i += 38
            words = []
            for _w in range(4):
                if _u16(b, i) >= 0x8000:
                    f = self._add(b, i, n)
                    if f.fid not in fids:
                        raise _Unread
                    n, i = f.next, f.after
                    words.append((True, f.number))
                else:
                    words.append((False, _u16(b, i)))
                    i += 2
            self.words.append(words)
            z = i
            while z < i + 8 and b[z:z + 1] == b"\0":
                z += 1
            i = z
            # some lists hold more before the next one's class tag: go on at the next list
            if len(self.words) < count and _u16(b, i) < 0x8000:
                m = _HEAD.search(b, i, i + 40)
                i = m.start() - 2 if m else i
        self.numbered = any(not here and w for words in self.words for here, w in words)
        self.made = self._made(b, i, e, n)

    def _add(self, b, i, n):
        f = _face(b, i, n)
        if f.name:
            self.names.append((n, f.name))
        self.faces[f.number] = f
        if f.save_here is None:
            self.saves.add(f.save)
        else:
            self.saves_here.add(f.save_here)
        return f

    def _made(self, b, i, e, n):
        """The edges the round made follow, each with the number of its list or a list of its own,
        whose faces later rounds can name. Returns the first number."""
        first = _MADE.search(b, i, e)
        number = _u16(b, first.end()) if first and first.end() + 2 <= len(b) else None
        if number is not None and number >= 0x8000:
            number = None                   # a list of its own stands there
        if not first or not 0x8000 <= _u16(b, i) < 0xFFFF:
            return number
        count, at = _u16(b, i + 2), i + 4
        n += 1
        for _ in range(min(count, _MAX_EDGES)):
            m = _MADE.search(b, at, e)
            if not m:
                break
            n, at = n + 2, m.end()
            own = _MADE_LIST.search(b, m.end() - 2, m.end() + 20)
            if not own:
                continue
            n, j = n + 1, own.start() + 40
            try:
                for _w in range(4):
                    if _u16(b, j) >= 0x8000:
                        f = self._add(b, j, n)
                        n, j = f.next, f.after
                    else:
                        j += 2
            except _Unread:
                break
            at = j
        return number

    def start(self, classes, above, known=()):
        """The number of the selection's first object, or None. `classes`: numbers of the classes
        this stream names; `above`: the last number known to be used before; `known`: numbers of faces
        written before, where they are known."""
        if self.first_tag is not None:
            return self.first_tag
        used = {w for words in self.words for here, w in words if not here and w}
        cand = {classes[name] - n for n, name in self.names if name in classes}
        cand |= {w - n for w in used for n in self.faces}
        cand |= {x - n for x in self.saves for n in self.saves_here}
        if self.made is not None:
            cand.add(self.made - self.lists[-1])
        best = []
        for start in cand:
            if start <= above or any(x >= start and x - start not in self.saves_here for x in self.saves):
                continue
            score = 20 * len({w for w in used if w >= start or w in known}) + 20 * len({x for x in self.saves if x >= start})
            score += 18 * (self.made == self.lists[-1] + start)
            for number, words in zip(self.lists, self.words):
                top = number
                for here, w in words:
                    if here:
                        top = w
                    elif w >= start and (w - start not in self.faces or w - start > top):
                        break               # it names no face, or one written after it
                else:
                    ends = [w + start if here else w for here, w in words]
                    score += 10 * (ends[2] == ends[3] and ends[2] in ends[:2])     # a closed edge
                    continue
                break
            else:
                best.append((score, start))
        best.sort(reverse=True)
        return best[0][1] if best and (len(best) == 1 or best[0][0] > best[1][0]) else None


def edges(b: bytes, spans: list, fids: set, tags: dict, records=list) -> dict:
    """The edges of each round, by where it starts: [(side, side, end, end)], each face as
    ("side" | "end", feature id, number). Only in a file that names faces by number, and only for
    rounds read whole. `records()`: the stream's records numbered plainly. `spans`: each round's start and end; `tags`: the classes by tag.
    """
    read = {}
    for s, e in spans:
        try:
            read[s] = _Selection(b, s, e, fids)
        except _Unread:
            pass
    if not any(x.numbered for x in read.values()):
        return {}
    known: dict = {}
    faces = _faces(b, 0, len(b), fids)
    # a face written with a save record: the next new number of such a record is that one's
    seen, last, higher = set(), None, set()
    for _at, f in sorted(faces.items()):
        if f.value > 1:
            higher.add(f.tag)
        if f.save_here is not None:
            last = f
        elif f.save not in seen:
            if last:
                known.setdefault(f.save - (last.save_here - last.number), last)
            seen.add(f.save)
            last = None
    classes, above = {name: tag & 0x7FFF for tag, name in sorted(tags.items())}, 0
    for s in sorted(read):
        x = read[s]
        start = x.start(classes, above)
        if start is not None:
            above = start + x.lists[-1]
            known.update({start + n: f for n, f in x.faces.items()})

    def face(f):
        name = f.name or tags.get(f.tag) or ""
        end = f.ended and f.value < 2 and "Skt" not in name and f.tag not in higher
        return "end" if end else "side", f.fid, f.value

    def partial(x, numbered):
        """The edges of a selection in which one number names nothing: those with both sides known,
        when that is at least three in four of them. An unknown end face is given as a side."""
        missing = {w for words in x.words for here, w in words if not here and w not in numbered}
        if len(missing) != 1:
            return None
        quads = []
        for words in x.words:
            q = [face(x.faces[w]) if here else face(numbered[w]) if w in numbered else None for here, w in words]
            if q[0] and q[1] and q[0] != q[1]:
                quads.append((q[0], q[1], q[2] or q[0], q[3] or q[0]))
        return quads if 4 * len(quads) >= 3 * len(x.words) else None

    def take(numbered):
        out = {}
        for s, x in read.items():
            found = [[x.faces[w] if here else numbered.get(w) for here, w in words] for words in x.words]
            if all(f is not None for words in found for f in words):
                quads = [tuple(face(f) for f in words) for words in found]
                if all(q[0] != q[1] for q in quads):
                    out[s] = quads
        return out

    out = take(known)
    if len(out) < len(read):
        _by_run(read, faces, records(), known)
        out = take(known)
    if len(out) < len(read):
        # the reading that gets more of the rounds decides where the two differ
        by_records = _by_records(read, faces, records(), classes)
        other = take(by_records)
        out = {**out, **other} if len(other) > len(out) else {**other, **out}
        for s, x in read.items():
            if s not in out:
                found = [q for q in (partial(x, known), partial(x, by_records)) if q]   # (of equals the first)
                if found:
                    out[s] = max(found, key=len)
    return out


def _by_records(read: dict, faces: dict, records: list, classes: dict) -> dict:
    """Faces by number, from the records' own numbering: exact for faces written before the first
    round, and behind by a few objects more after each round. A round's first number is then close
    to its first face's record: the one its own numbers give where that is close, else the one there
    that most numbers used by any round land on."""
    numbers = {r.offset: r.number for r in records}
    offsets = sorted(numbers)
    first = min(read)
    known = {numbers[at]: f for at, f in faces.items() if at < first and at in numbers}
    wanted = {w for x in read.values() for words in x.words for here, w in words if not here and w}
    behind, above = 0, 0
    for s in sorted(read):
        x = read[s]
        if not x.faces:
            continue
        rel, own = min(x.faces.items())
        at = next((o for o, f in sorted(faces.items()) if o >= s and (f.fid, f.value, f.tag, f.name)
                   == (own.fid, own.value, own.tag, own.name)), None)
        i = bisect_right(offsets, at) - 1 if at is not None else -1
        if i < 0:
            continue
        here = numbers[offsets[i]]               # the last record at or before the face
        low = here - rel + behind
        start = x.start(classes, above, known)
        if start is None or not low <= start < low + 6:
            votes = sorted(((len({w for w in wanted if w - n in x.faces}), -n) for n in range(low, low + 6)), reverse=True)
            if not votes[0][0]:
                continue
            start = -votes[0][1]
        above = start + x.lists[-1]
        behind = start + rel - here
        known.update({start + n: f for n, f in x.faces.items()})
    return known


def _by_run(read: dict, faces: dict, records: list, known: dict) -> None:
    """Numbers still unnamed that lie close together name faces written together, whose record
    numbers are all off by one amount there. Where exactly one such amount puts every one of three or
    more of them on a face written before the selections that use them, they are those faces."""
    number = {r.offset: r.number for r in records}
    at = {number[o]: (o, f) for o, f in faces.items() if o in number}
    used: dict = {}
    for s, x in read.items():
        for words in x.words:
            for here, w in words:
                if not here and w and w not in known:
                    used[w] = min(s, used.get(w, s))
    groups: list = []
    for w in sorted(used):
        if groups and w - groups[-1][-1] <= _RUN_GAP:
            groups[-1].append(w)
        else:
            groups.append([w])
    for g in groups:
        if len(g) < 3:
            continue
        fits = [d for d in range(-_RUN_DRIFT, _RUN_DRIFT + 1)
                if all(w + d in at and at[w + d][0] < used[w] for w in g)]
        if len(fits) == 1:
            known.update({w: at[w + fits[0]][1] for w in g})


def shown_distance(b: bytes, s: int, e: int, listed) -> float | None:
    """A chamfer's distance (m) as its dimension shows it, for one whose size is not under its name
    D1: the one value shown (its two copies may differ in the last digits) for which `listed(mm)`
    says that KeyWords lists it. None for several."""
    found: list = []
    for m in _SHOWN_TWICE.finditer(b, s, e):
        v, w = struct.unpack("<d", m[1])[0], struct.unpack("<d", m[2])[0]
        if 1e-7 < w < 10 and abs(v - w) <= 1e-9 * w and listed(w * 1000) \
                and not any(abs(w - x) <= 1e-9 * w for x in found):
            found.append(w)
    return found[0] if len(found) == 1 else None


def shown_radius(b: bytes, s: int, e: int) -> float | None:
    """The radius (m) as its dimension shows it, for one whose size has another name than D1 or is
    another dimension's. None where the feature shows no radius, or several values."""
    if b.find(_RADIUS_MARK, s, e) < 0:
        return None
    values = {struct.unpack("<d", m[1])[0] for m in _SHOWN.finditer(b, s, e)}
    value = values.pop() if len(values) == 1 else None
    return value if value is not None and 1e-7 < value < 10 else None
