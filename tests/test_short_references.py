"""References of 8 bytes (SolidWorks 2012) are read like those of 12: curves, dimensions, relations."""
import struct

from sw2sc import features, sketchread

P, L = 0x8010, 0x8020


def triangle(zeros):
    def handle(tag, number):
        return struct.pack("<HH", tag, number) + b"\xff" * 4 + bytes(zeros)
    raw = b""
    for pid, (x, y), on in ((1, (0., 0.), (1, 3)), (2, (.05, 0.), (1, 2)), (3, (0., .03), (2, 3))):
        raw += (struct.pack("<I", pid) + b"\xff\xff\x1f\0\1" + b"\xff" * 8 + b"\0\0\x80\xbf" + bytes(16) + b"\x80\xbf\0\0\4\0"
                + bytes(18) + b"\xf0\x3f\x1e\0" + struct.pack("<dd", x, y) + b"\0\0\2\0")
        raw += b"".join(handle(L, n) for n in on) + b"\0\0\xfe\xff\xff\xff" + bytes(40)
    for name, value, ids in (("D1", .05, (0, 1)), ("D2", .03, (0, 2))):
        raw += (b"\x99\x87\0\0\0\0\x88\x88\4\x80\xff\xfe\xff\2" + name.encode("utf-16le") + bytes(8) + b"\xff" * 4 + bytes(4)
                + b"\xff\xfe\xff\0\0\0" + struct.pack("<d", value) + b"".join(handle(P, n) for n in ids) + b"\1\0\1\0\1\0")
    return raw + b"\1\0\0\0\2\0\0\0\0\0\xfe\xff\0\0" + handle(L, 1) + bytes(8) + b"\xff" * 8 + bytes(40)


def read(raw):
    sk = features.Sketch("S", 0, len(raw))
    sketchread._read_sketch(raw, {P: "sgPointHandle", L: "sgLineHandle"}, sk, 0, len(raw), {})
    return sk


def test_references_of_eight_bytes_are_read_like_those_of_twelve():
    for zeros in (4, 0):
        sk = read(triangle(zeros))
        assert sk.short_handles == (zeros == 0)
        assert sorted(tuple(sorted(ends)) for ends in sk.lines) == [(1, 2), (1, 3), (2, 3)]
        assert [(d[0], d[2]) for d in sk.dims] == [("D1", .05), ("D2", .03)]
        assert sk.relations == [(1, [[("line", 1)]])]
