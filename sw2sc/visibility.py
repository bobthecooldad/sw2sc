"""Which features SolidWorks shows and hides, from the part's display states.

``ThirdPtyStore/VisualStates`` keeps one record per feature with a state of its own:

* class ``moCompFeature_c`` (its declaration, then the class number with the top bit set),
  a class number, 43 zero bytes, 16 bytes of FF, 8 zero bytes;
* u32 feature id, u32 stamp, u32 number of display states;
* per display state: u32 its number from 1, u32 2, the visual properties object, the visual
  state object. Each is an object number, or a class number with the top bit set and the
  object's bytes.

A visual state object (``visStateVisualStateAttribute_c``) is five u32: 1, shown (1) or
hidden (0), 6, 1, 0. A part has one of each at most, so an object number says which it is."""
from __future__ import annotations

import re
import struct

STREAM = "ThirdPtyStore/VisualStates"
_FEATURE = b"\xff\xff\x01\x00\x0f\x00moCompFeature_c"
_STATE = b"visStateVisualStateAttribute_c"
_STATE_BODY = re.compile(rb"\x01\0\0\0([\0\x01])\0\0\0\x06\0\0\0\x01\0\0\0\0\0\0\0", re.S)
_RECORD = re.compile(rb"(?=.[\x80-\xfe]\0{43}\xff{16}\0{8})", re.S)
_NEW = 0x8000


def hidden_features(b: bytes) -> frozenset:
    """The ids of the features hidden in every display state. Empty where any of it reads otherwise
    than the layout above, or no state is recorded."""
    at = b.find(_STATE)
    first = _STATE_BODY.match(b, at + len(_STATE)) if at >= 0 else None
    if not first or b.count(_FEATURE) != 1:
        return frozenset()
    # the only other visual state object, written out where it is first used
    others = [m for m in _STATE_BODY.finditer(b, first.end())
              if struct.unpack_from("<H", b, m.start() - 2)[0] & _NEW]
    if len(others) != 1 or others[0][1] == first[1]:
        return frozenset()
    state_class = struct.unpack_from("<H", b, others[0].start() - 2)[0]
    start = b.find(_FEATURE) + len(_FEATURE)
    count, tags, hidden = None, set(), set()
    for m in _RECORD.finditer(b, start):
        got = _record(b, m.start(), state_class, first[1] == b"\x01")
        if m.start() == start:
            if got is None:
                return frozenset()
            count = len(got[1])
        elif got is not None and len(got[1]) == count:
            tags.add(b[m.start() - 2:m.start()])    # this class again, not a face's or a body's
        else:
            continue
        if not any(got[1]):
            hidden.add(got[0])
    return frozenset(hidden) if len(tags) <= 1 else frozenset()


def _record(b: bytes, at: int, state_class: int, first_shown: bool) -> tuple | None:
    """A feature's id and whether it is shown in each display state, None where not such a record."""
    try:
        fid, _stamp, count = struct.unpack_from("<III", b, at + 69)
        at += 81
        shown = []
        if not fid or not 1 <= count <= 1024:
            return None
        for n in range(1, count + 1):
            number, two, properties = struct.unpack_from("<IIH", b, at)
            at += 10
            if (number, two) != (n, 2):
                return None
            if properties & _NEW:       # one of its own, without colours
                if b[at:at + 6] != b"\x01\0\0\0\0\0":
                    return None
                at += 6
            state = struct.unpack_from("<H", b, at)[0]
            at += 2
            if state == state_class:
                body = _STATE_BODY.match(b, at)
                if not body:
                    return None
                shown.append(body[1] == b"\x01")
                at = body.end()
            elif state & _NEW or not state:
                return None
            else:
                shown.append((state == (state_class & ~_NEW) + 1) == first_shown)
        return fid, shown
    except struct.error:
        return None


def hidden_sketches(feats: list, written: list) -> list:
    """The ids, in the delivered design, of the sketches SolidWorks hides."""
    names = {f.name for f in feats if f.kind == "sketch" and f.hidden}
    return [g["id"] for g in written if g.get("type") == "sketch" and g["name"] in names]


def hide_sketches(design: dict, feats: list) -> None:
    """Hides in the design the sketches SolidWorks hides."""
    ids = hidden_sketches(feats, design["features"])
    if ids:
        design["visibility"] = dict(design.get("visibility") or {}, hidden_sketches=ids)
