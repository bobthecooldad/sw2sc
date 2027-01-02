"""Write the regression test parts: small .sldprt files built from nothing.

Every byte comes from the layouts in docs/clean-room.md and the numbers in this file, so the parts
hold nobody's design and may be shared freely. SolidWorks is not expected to open them: they carry
only what sw2sc reads (the feature stream and KeyWords), with no saved solid.

    python tests/regression/make_parts.py FOLDER
"""
from __future__ import annotations

import html
import os
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from sw2sc import archive  # noqa: E402

MM = 0.001
FIRST_NUMBER = 100   # the number the feature stream carries on from
NAME_MARK = b"\xff\xfe\xff"
# SolidWorks' Front, Top and Right planes as sketch axes (x, y, normal)
PLANES = {"Front Plane": ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
          "Top Plane": ((1, 0, 0), (0, 0, -1), (0, 1, 0)),
          "Right Plane": ((0, 0, -1), (0, 1, 0), (1, 0, 0))}


def text(s: str) -> bytes:
    return NAME_MARK + bytes([len(s)]) + s.encode("utf-16le")


class Stream:
    """A feature stream being written: objects, each brought in by its class name or, once its
    class has a number, by that number (the MFC archive layout)."""

    def __init__(self):
        self.b = bytearray(struct.pack("<IH", FIRST_NUMBER, 0))

    def start(self, cls: str) -> None:
        """The head of an object of `cls`."""
        number = archive.class_numbers(archive.records(bytes(self.b) + bytes(8), resync=False)).get(cls)
        if number is None:
            self.b += b"\xff\xff" + struct.pack("<HH", 1, len(cls)) + cls.encode()
        else:
            self.b += struct.pack("<H", 0x8000 | number)

    def named(self, cls: str, name: str, fid: int, kind: bytes = b"\x00\x00") -> None:
        """A feature: its node tag and name, 4 zero bytes, a u16 saying boss or cut, and its id."""
        self.start(cls)
        self.b += b"\x01\x80" + text(name) + bytes(4) + kind + bytes(1) + b"\x40" + struct.pack("<H", fid) + bytes(4)

    def length(self, name: str, mm: float, cls: str = "moLengthParameter_c") -> None:
        """A length parameter: name, flags, then the value in metres."""
        self.start(cls)
        if cls.startswith("sg"):
            self.b += bytes(4)   # a dimension's object has 4 zero bytes before its parameter
        self.b += text(name) + bytes(8) + b"\xff" * 4 + bytes(4) + NAME_MARK + b"\x00" + bytes(2)
        self.b += struct.pack("<d", mm * MM) + bytes(12)

    def plane(self, name: str, fid: int, along: str | None = None, offset: float = 0) -> None:
        """A standard plane, or one `offset` mm off the standard plane `along`."""
        self.named("moRefPlane_c", name, fid)
        x, y, n = PLANES[along or name]
        self.b += struct.pack("<12d", *x, *y, *n, *(offset * MM * c for c in n)) + bytes(8)

    def plane_reference(self, fid: int) -> None:
        self.start("moCompRefPlane_c")
        self.b += b"\x01\x80\x02\x00" + bytes(44) + struct.pack("<I", fid) + bytes(8)

    def sketch(self, name: str, fid: int, points: dict, lines=(), circles=(), dims=()) -> None:
        """`points`: id -> (x, y) in mm. `lines`: (id, id). `circles`: (point on it, centre).
        `dims`: (dimension class, value mm, point ids), named D1, D2, ... in order."""
        self.named("moProfileFeature_c", name, fid)
        on: dict = {}
        for curve, ends in enumerate(lines):
            for p in ends:
                on.setdefault(p, []).append(("sgLineHandle", curve + 1))
        for curve, (rim, _centre) in enumerate(circles):
            on.setdefault(rim, []).append(("sgArcHandle", len(lines) + curve + 1))
        centres = {c: sum(1 for _r, o in circles if o == c) for _r, c in circles}
        for pid, (x, y) in points.items():
            # id, header, flags, then `F0 3F`, 8 zero bytes, `1E 00`, x, y, kind, 2 bytes
            head = bytearray(b"\xff\xff\x1f\x00\x01" + b"\xff" * 8 + b"\x00\x00\x80\xbf")
            head += bytes(16) + b"\x80\xbf" + bytes(5)
            self.b += struct.pack("<I", pid) + head + b"\xf0\x3f" + bytes(8) + b"\x1e\x00"
            self.b += struct.pack("<dd", x * MM, y * MM) + bytes(4)
            for cls, curve in on.get(pid, []):
                self.start(cls)
                self.b += struct.pack("<H", curve) + b"\xff" * 4 + bytes(4)
            self.b += struct.pack("<H", centres.get(pid, 0)) + b"\xfe\xff\xff\xff" + bytes(4)
        if dims:
            self.start("sgPointHandle")   # brings the class in, so the dimensions can refer to it
            self.b += bytes(16)
        for n, (cls, value, ends) in enumerate(dims, start=1):
            self.length(f"D{n}", value, cls)
            for end in ends:
                self.start("sgArcHandle" if cls == "sgCircleDim" else "sgPointHandle")
                self.b += struct.pack("<H", end) + b"\xff" * 4 + bytes(4)
            self.b += bytes(16)

    def extrude(self, name: str, fid: int, depth: float, cut: bool = False) -> None:
        self.named("moICE_c" if cut else "moExtrusion_c", name, fid, b"\xca\x01" if cut else b"\x40\x01")
        self.start("moEndSpec_c")
        self.b += bytes(16) + struct.pack("<I", 0) + bytes(12)   # end type 0: blind
        self.length("D1", depth)


def keywords(features: list) -> str:
    """KeyWords: each sketch and extrude by name, with the dimensions SolidWorks would show."""
    out = ['<?xml version="1.0" encoding="UTF-8"?><Keywords>']
    for element, name, fid, kind, dims in features:
        attr = 'Dissectable="true"' if element == "Sketch" else f'Type="{kind}"'
        body = "".join(f'<Dimension Name="D{i + 1}">{html.escape(v)}</Dimension>' for i, v in enumerate(dims))
        out.append(f'<{element} id="{fid}" Name="{name}" {attr}>{body}</{element}>')
    return "".join(out) + "</Keywords>"


def container(streams: dict) -> bytes:
    """The 2015+ file layout: a run of tagged records, each a named DEFLATE stream."""
    out = bytearray()
    for name, data in streams.items():
        pack = zlib.compressobj(9, zlib.DEFLATED, -15)
        packed = pack.compress(data) + pack.flush()
        raw_name = bytes(((c << 4) | (c >> 4)) & 0xFF for c in name.encode("latin-1"))
        out += b"\x53\x57\x54\x31" + bytes.fromhex("140006000800")
        out += struct.pack("<IIIII", 0, zlib.crc32(data), len(packed), len(data), len(raw_name)) + raw_name + packed
    return bytes(out)


def rectangle(x0, y0, x1, y1, first=1):
    points = {first: (x0, y0), first + 1: (x1, y0), first + 2: (x1, y1), first + 3: (x0, y1)}
    return points, [(first, first + 1), (first + 1, first + 2), (first + 2, first + 3), (first + 3, first)]


def sizes(shape, first=1):
    """A rectangle's width and height as dimensions between its corners."""
    (x0, y0), (x1, y1) = shape[0][first], shape[0][first + 2]
    return [("sgPntPntHorDist", x1 - x0, (first, first + 1)), ("sgPntPntVertDist", y1 - y0, (first + 1, first + 2))]


def outline(corners):
    points = {i + 1: p for i, p in enumerate(corners)}
    return points, [(i + 1, (i + 1) % len(corners) + 1) for i in range(len(corners))]


def circle(x, y, radius, first=1):
    return {first: (x + radius, y), first + 1: (x, y)}, [(first, first + 1)]


def part(steps: list) -> bytes:
    """A part from its steps: ("boss" | "cut", plane, depth mm, sketch) where a plane is a standard
    plane's name or (name, offset mm) and a sketch is (points, lines, circles, dimensions). A boss
    grows along the plane's normal and a cut goes against it, as SolidWorks does by default."""
    s = Stream()
    for fid, name in enumerate(PLANES, start=1):
        s.plane(name, fid)
    s.named("moOriginProfileFeature_c", "Origin", 4)
    listed, fid, counts = [], 5, {"boss": 0, "cut": 0, "plane": 0}
    for n, (kind, plane, depth, (points, lines, circles, dims)) in enumerate(steps, start=1):
        sketch = f"Sketch{n}"
        counts[kind] += 1
        feature = f"{'Boss' if kind == 'boss' else 'Cut'}-Extrude{counts[kind]}"
        if isinstance(plane, str):
            reference = list(PLANES).index(plane) + 1
        else:
            counts["plane"] += 1
            reference, fid = fid, fid + 1
            s.plane(f"Plane{counts['plane']}", reference, *plane)
        s.plane_reference(reference)
        s.sketch(sketch, fid, points, lines, circles, dims)
        s.extrude(feature, fid + 1, depth, cut=kind == "cut")
        listed.append(("Sketch", sketch, fid, None, [f"<MOD-DIAM>{value:g}" if c == "sgCircleDim" else f"{value:g}" for c, value, _e in dims]))
        listed.append(("Extrusion", feature, fid + 1, "Boss-Extrude" if kind == "boss" else "Cut-Extrude", [f"{depth:g}"]))
        fid += 2
    return container({"Contents/Config-0-ResolvedFeatures": bytes(s.b),
                      "swXmlContents/KeyWords": keywords(listed).encode("utf-8")})


def lines_of(shape, dims=()):
    return shape[0], shape[1], [], list(dims)


def circles_of(shape, sized=True):
    """A circle, dimensioned by its diameter unless told not to."""
    points, circles = shape
    rim, centre = circles[0]
    diameter = 2 * abs(points[rim][0] - points[centre][0])
    return points, [], circles, [("sgCircleDim", diameter, (1,))] if sized else []


# name -> steps. Sizes are made up; each part differs in plane, outline or features.
PARTS = {
    "plate": [("boss", "Front Plane", 10, lines_of(rectangle(0, 0, 40, 30), sizes(rectangle(0, 0, 40, 30))))],
    "bracket": [("boss", "Top Plane", 25, lines_of(outline([(0, 0), (60, 0), (60, 8), (12, 8), (12, 45), (0, 45)])))],
    "round-bar": [("boss", "Right Plane", 55, circles_of(circle(5, 7, 9)))],
    "holed-plate": [("boss", "Front Plane", 12, lines_of(rectangle(-30, -20, 30, 20), sizes(rectangle(-30, -20, 30, 20)))),
                    ("cut", ("Front Plane", 12), 12, circles_of(circle(-12, 4, 6)))],
    "pocket-block": [("boss", "Top Plane", 20, lines_of(rectangle(-25, -15, 25, 15), sizes(rectangle(-25, -15, 25, 15)))),
                     ("cut", ("Top Plane", 20), 8, lines_of(rectangle(-10, -6, 14, 9), sizes(rectangle(-10, -6, 14, 9))))],
    "two-bosses": [("boss", "Front Plane", 6, lines_of(rectangle(-20, -20, 20, 20), sizes(rectangle(-20, -20, 20, 20)))),
                   ("boss", "Front Plane", 18, circles_of(circle(3, -4, 7)))],
}


def write(folder) -> list[Path]:
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    out = []
    for name, steps in PARTS.items():
        path = folder / f"{name}.sldprt"
        path.write_bytes(part(steps))
        out.append(path)
    return out


if __name__ == "__main__":
    for p in write(sys.argv[1] if len(sys.argv) > 1 else os.path.join("out", "regression-parts")):
        print(p)
