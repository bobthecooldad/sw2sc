"""SolidWorks object streams (F-006): the records and their numbers.

The feature tree (`Contents/Config-N-ResolvedFeatures`) and the part's main section
(`Contents/Config-N`) are written in the layout of the publicly documented MFC `CArchive`
object format; see docs/clean-room.md. Every new class and every new object takes the next
number, and later records refer to a class as `0x8000 | number`.

- A new class: `FF FF`, u16 schema, u16 name length, ASCII name. It takes one number and its
  first object the next.
- An object of a class already numbered: `0x8000 | class number`. It takes one number.
- Newer files (SolidWorks 2015+) start the feature stream with a u32: the number the stream
  carries on from (classes numbered below it were written in other sections). Older files
  start with a u16 and carry on from `Contents/Config-N` instead; that start is not settled yet.

Field layouts per class are not decoded here; this only finds the records and numbers them,
so references between records can be followed.
"""
from __future__ import annotations

import re
import struct
from dataclasses import dataclass

_NAME = re.compile(rb"[A-Za-z_][A-Za-z0-9_]*")


@dataclass
class Record:
    offset: int       # where its tag starts in the stream
    number: int       # the object's number
    cls: str          # its class name ("pre<n>" for a class numbered in another section)
    new_class: bool   # the record also brought in the class (its number is number - 1)


def start_number(stream: bytes) -> int | None:
    """The number a feature stream carries on from, when its header says (2015+ files)."""
    if len(stream) >= 6 and stream[4:6] != b"\xff\xff" and stream[6:8] == b"\xff\xff":
        n = struct.unpack_from("<I", stream, 0)[0]
        return n if 0 < n < 0x7FFF else None
    return None


_NAMED_AFTER = re.compile(rb"([\x00-\xff][\x80-\xff])([\x00-\xff][\x80-\xff])\xff\xfe\xff", re.S)


def _start_by_fit(stream: bytes, outside: set | None) -> int | None:
    """A pre-2015 stream whose standard planes are in `Contents/Config-N` itself (SolidWorks 2012
    saves of the NIST CTC set: no `moRefPlane_c` here): the start that lets the most records be
    told apart in the stream's first 30 kB. A wrong start soon names a tag no class has, and the
    records stop; the right one carries on (NIST CTC 01: 442 records against 332 for the next
    best). It lies past every class number of the section it carries on from; taken only where
    it stands clear of the next best."""
    if not outside:
        return None
    head = stream[:30000]
    lo = max(outside)
    scores = sorted(((len(records(head, s, outside)), s) for s in range(lo, lo + 500)), reverse=True)
    if len(scores) >= 2 and scores[0][0] < 1.15 * scores[1][0]:
        # too close to tell (NIST CTC 04: 245 against 217): the best few again on 100 kB
        # (1294 against 1086)
        head = stream[:100000]
        scores = sorted(((len(records(head, s, outside)), s) for _n, s in scores[:8]), reverse=True)
    if len(scores) < 2 or scores[0][0] < 50 or scores[0][0] < 1.15 * scores[1][0]:
        return None
    return scores[0][1]


def old_start_number(stream: bytes, outside: set | None = None) -> int | None:
    """The number a pre-2015 feature stream carries on from (it continues `Contents/Config-N`'s
    numbering and doesn't say where). Anchor: the three standard planes are written one after
    another, Front bringing in `moRefPlane_c` and the next two tagged with its number, in any
    language; the start is the one that gives `moRefPlane_c` that number. `outside` as for
    records()."""
    i = stream.find(b"moRefPlane_c")
    if i < 0:
        return _start_by_fit(stream, outside)
    # moRefPlane_c's number is settled where it is brought in, so only the stream up to there is
    # numbered for each start tried: numbering the whole stream up to 600 times made opening a
    # large old file take minutes
    head = stream[:i + len(b"moRefPlane_c")]
    records_ = lambda s: records(head, s, outside)  # noqa: E731
    m = _NAMED_AFTER.search(stream, i + 12, i + 3000)
    if not m:
        return None
    target = struct.unpack("<H", m.group(1))[0] & 0x7FFF
    s = target
    seen = set()
    for _ in range(16):
        c = class_numbers(records_(s)).get("moRefPlane_c")
        if c is None:
            return None
        if c == target:
            return s
        seen.add(s)
        s += target - c
        if s in seen or s <= 0:
            break
    for s in range(max(1, target - 600), target + 1):  # not converging: search
        if class_numbers(records_(s)).get("moRefPlane_c") == target:
            return s
    return None


def records(stream: bytes, start: int | None = None, outside: set | None = None,
            resync: bool = False, types: dict | None = None) -> list[Record]:
    """Every record that can be told apart by its tag, in order, with its number.

    `start` is the number the stream carries on from; by default the header's (2015+), else 0.
    `outside`: the numbers of the classes written in the section the stream carries on from
    (pre-2015 files: `Contents/Config-N`); a tag naming one of them is an object too. Without
    it every number below `start` is taken as such a class. A two-byte value that only looks
    like a tag inside some object's data is counted too, so numbers can run ahead in streams
    whose layouts aren't known; the checks in the tests say where the numbering is exact.
    With `types`, saved feature types also help identify classes when the count drifts.
    """
    header = start_number(stream)
    if start is None:
        start = header
    if header is not None:
        pos = 6                      # u32 start, u16
    elif len(stream) > 4 and stream[2:4] == b"\xff\xff":
        pos = 2                      # pre-2015: a u16, then the first class
    else:
        pos = 0
    num = (start - 1) if start else 0
    classes: dict[int, str] = {}
    out: list[Record] = []
    # Keys observed on named records of each class, and the latest confirmed class number.
    stems: dict[str, set[str]] = {}
    st = start or 0
    verified = st - 1
    n = len(stream)
    while pos < n - 1:
        if stream[pos] == 0xFF and stream[pos + 1] == 0xFF and pos + 6 < n:
            ln = struct.unpack_from("<H", stream, pos + 4)[0]
            name = stream[pos + 6:pos + 6 + ln]
            if 3 <= ln <= 64 and len(name) == ln and _NAME.fullmatch(name):
                num += 1
                cls = name.decode()
                classes[num] = cls
                num += 1
                keys = _name_keys_at(stream, pos + 6 + ln, types)
                if keys:
                    stems.setdefault(cls, set()).update(keys)
                out.append(Record(pos, num, cls, True))
                pos += 6 + ln
                continue
        tag = struct.unpack_from("<H", stream, pos)[0]
        k = tag & 0x7FFF
        real_tag = bool(tag & 0x8000 and tag != 0xFFFF)
        kind = _anchored(stream, pos) if resync and real_tag and k not in classes else None
        typed_drift = None
        if (resync and real_tag and types is not None and k in classes
                and classes[k] not in stems and _anchored(stream, pos) == "named"):
            keys = {s for s in _name_keys_at(stream, pos + 2, types) if s.startswith("type:")}
            candidates = [c for c, nm in classes.items()
                          if _KIND["named"](nm) and st <= c < k and k - c <= RESYNC_TYPE_MAX
                          and not keys.isdisjoint(stems.get(nm, ()))]
            typed_drift = max(candidates, default=None)
        if typed_drift is not None:
            # A named record's saved type identifies an earlier class whose count has drifted.
            x = typed_drift
            start_at = min((c for c in classes if verified < c and st <= c <= x), default=x) \
                if x - verified <= RESYNC_CONFIRMED_NEAR else x
            classes, num = _shift_classes(classes, out, num, start_at, k - x)
            verified = max(verified, k)
        if kind:
            keys = _name_keys_at(stream, pos + 2, types) if kind == "named" else set()
            shares = lambda nm: not keys.isdisjoint(stems.get(nm, ()))  # noqa: E731
            stem_matches = [c for c, nm in classes.items()
                            if _KIND[kind](nm) and st <= c < k and k - c <= RESYNC_STEM_MAX and shares(nm)]
            by_stem = min(stem_matches, key=lambda c: (abs(c - k), c), default=None)
            nearby = [c for c, nm in classes.items()
                      if _KIND[kind](nm) and c >= st and abs(c - k) <= RESYNC_MAX]
            near = min(nearby, key=lambda c: (not shares(classes[c]), abs(c - k), c), default=None)
            x = by_stem if by_stem is not None else near
            if x is not None and x != k:
                start_at = min((c for c in classes if verified < c and st <= c <= x), default=x) \
                    if by_stem is not None and x - verified <= RESYNC_CONFIRMED_NEAR else x
                classes, num = _shift_classes(classes, out, num, start_at, k - x)
                if by_stem is not None:
                    verified = max(verified, k)
        k_known = k in classes
        k_outside = bool(st and 0 < k < st and (outside is None or k in outside))
        if resync and real_tag and not k_known and not k_outside and types is not None and _anchored(stream, pos) == "named":
            keys = {s for s in _name_keys_at(stream, pos + 2, types) if s.startswith("type:")}
            matches = [nm for nm in classes.values() if _KIND["named"](nm)
                       and not keys.isdisjoint(stems.get(nm, ()))]
            if keys and len(matches) == 1:
                # No nearby class number can be shifted, but the saved type is unique.
                out.append(Record(pos, num, matches[0], False))
                pos += 2
                continue
        if resync and real_tag and k_known:
            keys = _name_keys_at(stream, pos + 2, types)
            if k > verified:
                anchored = _anchored(stream, pos)
                if anchored == "named" and _KIND["named"](classes[k]):
                    other = any(cls != classes[k] and not keys.isdisjoint(s) for cls, s in stems.items())
                    if not other:
                        stems.setdefault(classes[k], set()).update(keys)
                        verified = k
                elif anchored and anchored != "named" and _KIND[anchored](classes[k]):
                    verified = k
            elif keys and not any(cls != classes[k] and not keys.isdisjoint(s) for cls, s in stems.items()):
                stems.setdefault(classes[k], set()).update(keys)
        if real_tag and (k_known or k_outside):
            num += 1
            out.append(Record(pos, num, classes.get(k, f"pre{k}"), False))
            pos += 2
            continue
        pos += 1
    return out


RESYNC_MAX = 6
RESYNC_STEM_MAX = 48
RESYNC_CONFIRMED_NEAR = 24
RESYNC_TYPE_MAX = 160

# These labels occur on records of the same class in the observed streams.
_SAME_CLASS = (("Basis-Blech", "Zunge", "Base-Flange", "Tab"),)


def _name_keys_at(stream: bytes, at: int, types: dict | None) -> set[str]:
    """Name stem and, when available, saved feature type of the object at its node tag."""
    if at < 0 or stream[at + 1:at + 5] != b"\x80\xff\xfe\xff" or at + 6 > len(stream):
        return set()
    size = 2 * stream[at + 5]
    raw = stream[at + 6:at + 6 + size]
    if len(raw) != size:
        return set()
    try:
        name = raw.decode("utf-16le")
    except UnicodeDecodeError:
        return set()
    words = name.split()
    stem = words[0].rstrip("0123456789") if words else ""
    keys = {stem} if len(stem) >= 3 and any(c.isalpha() for c in stem) else set()
    t = types.get(name) if types is not None and "___EndTag___" not in name else None
    if t is not None:
        keys.add("type:" + t)
        for group in _SAME_CLASS:
            if t in group:
                keys.add("type:" + group[0])
                break
    return keys


def _shift_classes(classes, out, num, start, delta):
    """Move class numbers and the records written since their introduction together."""
    first = _intro(out, start)
    moved = {(c + delta if c >= start else c): nm for c, nm in sorted(classes.items())}
    for r in out:
        if r.number - int(r.new_class) >= start and r.offset >= first:
            r.number += delta
    return moved, num + delta


def _anchored(s: bytes, pos: int) -> str | None:
    """What the bytes after a tag show starts there: a named object (node tag, then `FF FE FF`),
    a curve handle (u16 id, `FF FF FF FF`, 4 zero bytes) or a component reference such as a
    plane reference (sub-tag, `02 00`, zero bytes); None when it isn't clear."""
    t = s[pos + 2:pos + 14]
    if t[1:2] == b"\x80" and t[2:5] == b"\xff\xfe\xff":
        return "named"
    if t[2:10] == b"\xff\xff\xff\xff\x00\x00\x00\x00":
        return "handle"
    if t[1:2] == b"\x80" and t[2:4] == b"\x02\x00" and t[4:12] == bytes(8):
        return "component"
    return None


_KIND = {"named": lambda nm: not nm.endswith("Handle") and not nm.startswith("moComp"),
         "handle": lambda nm: nm.endswith("Handle"),
         "component": lambda nm: nm.startswith("moComp")}


def _intro(out: list, number: int) -> int:
    for r in out:
        if r.new_class and r.number - 1 == number:
            return r.offset
    return 0


def class_numbers(recs: list[Record]) -> dict[str, int]:
    """Each class brought in by the stream and its number."""
    return {r.cls: r.number - 1 for r in recs if r.new_class}
