"""SolidWorks Toolbox fastener designations to SolidCraft's Insert Fastener (``parts.insert``).

``convert("ISO 4762 M8 x 45 - 28N")`` gives the family, size and length to insert.
The sizes SolidCraft offers are in ``solidcraft_fasteners.json``, taken from its own
``parts.library`` (see docs/fasteners.md, which also lists the gaps).
"""
from __future__ import annotations

import itertools
import json
import os
import re
from dataclasses import dataclass

with open(os.path.join(os.path.dirname(__file__), "solidcraft_fasteners.json"), encoding="utf-8") as _f:
    LIBRARY = json.load(_f)["families"]

# fit: "same" = the standard SolidCraft builds, or its equivalent; "near" = same thread and use,
# some outside sizes differ; "substitute" = a different part that keeps the thread, check clearances
SAME, NEAR, SUBSTITUTE = "same", "near", "substitute"

_FLATS = "across flats differ from ISO at M10, M12, M14 and M22"
_HEAD = "head sizes differ"

# standard -> (family, fit, note)
STANDARDS = {
    "ISO 4762": ("socket_head_cap_screw", SAME, ""),
    "DIN 912": ("socket_head_cap_screw", SAME, ""),
    "ANSI B18.3.1M": ("socket_head_cap_screw", NEAR, _HEAD),
    "DIN 7984": ("socket_head_cap_screw", SUBSTITUTE, "the original has a low head"),
    "DIN 6912": ("socket_head_cap_screw", SUBSTITUTE, "the original has a low head"),
    "ISO 7380": ("button_head_cap_screw", SAME, ""),
    "ISO 7380-1": ("button_head_cap_screw", SAME, ""),
    "ISO 10642": ("countersunk_socket_screw", SAME, ""),
    "DIN 7991": ("countersunk_socket_screw", NEAR, _HEAD),
    "ISO 7045": ("pan_head_screw", SAME, ""),
    "ISO 4014": ("hex_bolt", SAME, ""),
    "ISO 4017": ("hex_bolt", SAME, ""),
    "DIN 931": ("hex_bolt", NEAR, _FLATS),
    "DIN 933": ("hex_bolt", NEAR, _FLATS),
    "ANSI B18.2.3.5M": ("hex_bolt", NEAR, _HEAD),
    "ISO 4032": ("hex_nut", SAME, ""),
    "ISO 4034": ("hex_nut", NEAR, "grade C nut, height differs"),
    "DIN 934": ("hex_nut", NEAR, _FLATS),
    "ANSI B18.2.4.1M": ("hex_nut", NEAR, "height may differ"),
    "ISO 7040": ("hex_nut", SUBSTITUTE, "the original is a taller nylon-insert lock nut"),
    "DIN 985": ("hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    "ISO 4035": ("hex_nut_thin", SAME, ""),
    "DIN 439": ("hex_nut_thin", NEAR, ""),
    "ISO 4161": ("hex_nut_flange", SAME, ""),
    "DIN 6923": ("hex_nut_flange", NEAR, ""),
    "DIN 6334": ("coupling_nut", SAME, ""),
    "DIN 1624": ("tee_nut", SAME, ""),
    "ISO 7089": ("washer", SAME, ""),
    "DIN 125": ("washer", NEAR, ""),
    "ISO 10669": ("washer", SUBSTITUTE, "the original is a washer for screw assemblies"),
    "ISO 7092": ("washer_narrow", SAME, ""),
    "DIN 433": ("washer_narrow", SAME, ""),
    "ISO 7093": ("washer_large", SAME, ""),
    "DIN 9021": ("washer_large", SAME, ""),
    "ISO 7094": ("washer_extra_large", SAME, ""),
    "DIN 127": ("spring_washer", SAME, ""),
    "ISO 4026": ("set_screw", SAME, ""),
    "DIN 913": ("set_screw", SAME, ""),
    "ISO 4029": ("set_screw", SUBSTITUTE, "the original has a cup point, this one is flat"),
    "DIN 916": ("set_screw", SUBSTITUTE, "the original has a cup point, this one is flat"),
    "ISO 4027": ("set_screw_cone", SAME, ""),
    "DIN 914": ("set_screw_cone", SAME, ""),
    "ISO 4028": ("set_screw_dog", SAME, ""),
    "DIN 915": ("set_screw_dog", SAME, ""),
    "ISO 8734": ("dowel_pin", SAME, ""),
    "DIN 6325": ("dowel_pin", SAME, ""),
    "ISO 2338": ("parallel_pin_unhardened", SAME, ""),
    "DIN 7": ("parallel_pin_unhardened", SAME, ""),
    "DIN 7997": ("wood_screw", SAME, ""),
}

# standards SolidCraft has nothing for: the converted part's own solid has to stay
NO_FAMILY = {
    "DIN 471": "external circlip",
    "DIN 472": "internal circlip",
    "DIN 71412": "lubricating nipple",
    "ISO 1207": "slotted cheese head screw",
    "ISO 1580": "slotted pan head screw",
    "ISO 2009": "slotted countersunk screw",
    "ISO 7046": "cross recess countersunk screw",
    "ISO 7047": "cross recess raised countersunk screw",
    "ISO 1481": "slotted self-tapping screw",
    "ISO 7049": "cross recess self-tapping screw",
}

# the diameters each standard's usual range holds (general knowledge, not checked against the
# standards' text); what SolidCraft lacks of them is a size gap
_WIDE = (1.6, 2, 2.5, 3, 4, 5, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 27, 30, 33, 36, 39, 42, 48, 56, 64)
STANDARD_SIZES = {
    "ISO 4762": (1.6, 2, 2.5, 3, 4, 5, 6, 8, 10, 12, 14, 16, 20, 24, 30, 36, 42, 48, 56, 64),
    "ISO 4017": _WIDE,
    "ISO 4032": _WIDE,
    "ISO 7089": _WIDE,
    "ISO 7380-1": (3, 4, 5, 6, 8, 10, 12, 16),
    "ISO 10642": (3, 4, 5, 6, 8, 10, 12, 14, 16, 20),
    "ISO 7045": (1.6, 2, 2.5, 3, 3.5, 4, 5, 6, 8, 10),
    "ISO 4026": (1.6, 2, 2.5, 3, 4, 5, 6, 8, 10, 12, 16, 20, 24),
}

# families whose designation gives a length after the diameter
_WITH_LENGTH = {
    "socket_head_cap_screw", "button_head_cap_screw", "countersunk_socket_screw", "pan_head_screw",
    "hex_bolt", "set_screw", "set_screw_cone", "set_screw_dog", "wood_screw",
}
_PINS = {"dowel_pin", "parallel_pin_unhardened"}
# DIN 125 names a washer by its hole, not by its thread
_DIN125_HOLES = {3.2: 3, 4.3: 4, 5.3: 5, 6.4: 6, 8.4: 8, 10.5: 10, 13: 12, 15: 14, 17: 16, 21: 20, 25: 24, 31: 30}


@dataclass(frozen=True)
class Match:
    family: str
    size: str
    length: float | None  # mm
    fit: str
    note: str = ""

    def params(self) -> dict:
        """The parameters ``parts.insert`` takes; a position is the caller's."""
        out = {"family": self.family, "size": self.size}
        if self.length is not None:
            out["length"] = self.length
        return out


@dataclass(frozen=True)
class Gap:
    reason: str


_STD = re.compile(r"\bANSI\s*B\s*(18(?:\.\d+)+)(\s?M\b)?|\b(?:DIN\s+(?:EN\s+)?)?(ISO)\s*-?\s*(\d+(?:-\d\b)?)|\b(DIN)\s*-?\s*(\d+(?:-\d\b)?)", re.I)
_NUM = r"\d+(?:\.\d+)?"
_METRIC = re.compile(rf"\bM\s?({_NUM})((?:\s*x\s*{_NUM}){{0,2}})", re.I)
_BARE = re.compile(rf"^\s*-?\s*(?:[A-Z]\s+)?({_NUM})((?:\s*x\s*{_NUM}){{0,2}})", re.I)


def _standard(text: str) -> tuple[str, int] | None:
    m = _STD.search(text)
    if not m:
        return None
    if m[1]:
        return f"ANSI B{m[1]}{'M' if m[2] else ''}", m.end()
    name = f"{(m[3] or m[5]).upper()} {m[4] or m[6]}"
    if name not in STANDARDS and name not in NO_FAMILY:
        name = name.split("-")[0]  # a part of the standard, as DIN 125-1
    return name, m.end()


def convert(designation: str) -> Match | Gap | None:
    """A Toolbox designation such as ``Washer ISO 7089 - 10``; None when it names no
    fastener standard."""
    found = _standard(designation)
    if found is None:
        return None
    standard, end = found
    if standard in NO_FAMILY:
        return Gap(f"{standard}: SolidCraft has no {NO_FAMILY[standard]}")
    if standard not in STANDARDS:
        return Gap(f"{standard} is not in the table")
    family, fit, note = STANDARDS[standard]
    rest = designation[end:]
    m = _METRIC.search(rest) or _BARE.search(rest)
    if not m:
        return Gap(f"{standard}: no size read from {designation!r}")
    d = float(m[1])
    if standard == "DIN 125" and m.re is _BARE:
        d = float(_DIN125_HOLES.get(d, d))
    extra = [float(v) for v in re.findall(_NUM, m[2])]
    length = pitch = None
    if family in _WITH_LENGTH or family in _PINS:
        if extra:
            length = extra[-1]
            pitch = extra[0] if len(extra) == 2 else None
    elif extra:
        pitch = extra[0]
    sizes = LIBRARY[family]["sizes"]
    name = f"{d:g}" if family in _PINS or family == "wood_screw" else f"M{d:g}"
    if name not in sizes:
        return Gap(f"SolidCraft's {family} has no {name}")
    if pitch is not None and "pitch" in sizes[name] and pitch != sizes[name]["pitch"]:
        if pitch not in sizes[name]["fine"]:
            return Gap(f"SolidCraft's {family} has no {name}x{pitch:g} thread")
        name = f"{name}x{pitch:g}"
    return Match(family, name, length, fit, note)


def inch_size(family: str, diameter: float, tpi: int) -> str | None:
    """SolidCraft's size name in an inch family for a thread (``0.25, 20`` -> ``1/4-20 UNC``)."""
    for name in LIBRARY[family]["sizes"]:
        m = re.match(r"(#?)(\d+)(?:/(\d+))?-(\d+) UN[CF]$", name)
        if not m or int(m[4]) != tpi:
            continue
        d = 0.060 + 0.013 * int(m[2]) if m[1] else int(m[2]) / int(m[3] or 1)
        if abs(d - diameter) < 0.0005:
            return name
    return None


def size_gaps() -> dict[str, list[str]]:
    """Per standard, the sizes of its usual range that SolidCraft doesn't offer."""
    out = {}
    for standard, diameters in STANDARD_SIZES.items():
        sizes = LIBRARY[STANDARDS[standard][0]]["sizes"]
        out[standard] = [f"M{d:g}" for d in diameters if f"M{d:g}" not in sizes]
    return out


# the families whose part has a head end: Toolbox files put the head at the low end of the screw's
# axis (seen in a public socket head part and in the boxes assemblies save), SolidCraft at +z
_HEADED = {
    "socket_head_cap_screw", "button_head_cap_screw", "countersunk_socket_screw", "pan_head_screw",
    "hex_bolt",
}

# the 24 proper turns that keep the axes on the axes, as (column x, column y, column z)
_TURNS = []
for _p in itertools.permutations(range(3)):
    for _s in itertools.product((1.0, -1.0), repeat=3):
        _odd = sum(_p[i] > _p[j] for i, j in ((0, 1), (0, 2), (1, 2))) % 2
        if _s[0] * _s[1] * _s[2] * (-1 if _odd else 1) > 0:
            _TURNS.append([[_s[c] if r == _p[c] else 0.0 for r in range(3)] for c in range(3)])


def placement(family: str, have, want) -> list | None:
    """Where to put SolidCraft's part (its box ``have``) so that it fills the box ``want``
    SolidWorks saved for the Toolbox configuration, both ``[lo x, y, z, hi x, y, z]`` in mm: a
    4x4 ``m[column][row]`` in the Toolbox part's own frame, or None when the sizes don't agree."""
    size = [want[k + 3] - want[k] for k in range(3)]
    headed = family in _HEADED
    best = None
    for n, turn in enumerate(_TURNS):
        lo, hi = [0.0] * 3, [0.0] * 3
        axis = 0
        for r in range(3):
            c = next(c for c in range(3) if turn[c][r])
            a, b = have[c] * turn[c][r], have[c + 3] * turn[c][r]
            lo[r], hi[r] = min(a, b), max(a, b)
            if c == 2:
                axis = r
        # the part's axis: a screw's length has to agree closely, a nut's or washer's height
        # differs between grades
        along = 0.5 if family in _WITH_LENGTH | _PINS else 0.3 + 0.1 * size[axis]
        miss = [abs((hi[r] - lo[r]) - size[r]) for r in range(3)]
        if any(miss[r] > (along if r == axis else 0.3 + 0.03 * size[r]) for r in range(3)):
            continue
        # a screw's head is at the low end of the saved box
        if headed and turn[2][axis] > 0:
            continue
        move = [(want[r] + want[r + 3] - lo[r] - hi[r]) / 2.0 for r in range(3)]
        if headed:   # the tip end, so the seat under the head stays where the length puts it
            move[axis] = want[axis + 3] - hi[axis]
        score = (round(sum(miss), 6), n)
        if best is None or score < best[0]:
            best = (score, [turn[0] + [0.0], turn[1] + [0.0], turn[2] + [0.0], move + [1.0]])
    return best[1] if best else None
