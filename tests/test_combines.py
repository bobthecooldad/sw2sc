"""Combined bodies read from their own records."""
import struct

from sw2sc import combines


def record(bodies, code, guard):
    """A combine of the given bodies, with its operation's number."""
    b = b"\xff\xfe\xff\x01C\x00" + bytes(153) + struct.pack("<IHHIH", 1, 1, 0x8111, 1, len(bodies))
    b += b"\x12\x81" * len(bodies)
    for x in bodies:
        b += b"\x2e\x80\x02" + bytes(6) + struct.pack("<II", x, x) + bytes(20)
    b += b"\xc7\xcf\xff\xff" + bytes(4) + struct.pack("<I", 18000) + bytes(12)
    return b + (b"\xff" * 4 if guard else b"") + struct.pack("<III", 77, 0, code)


def test_a_combine_keeps_its_operation_and_its_main_body_first():
    for guard in (False, True):
        b = record([108, 114, 110], 0, guard)
        assert combines.read_combine(b, 0, len(b)) == ("join", [108, 114, 110])
        b = record([116, 118], 1, guard)
        assert combines.read_combine(b, 0, len(b)) == ("cut", [116, 118])
        b = record([116, 118], 2, guard)
        assert combines.read_combine(b, 0, len(b))[0] is None


def test_a_combine_with_a_body_missing_names_none():
    b = record([116, 118], 1, False)
    b = b.replace(struct.pack("<I", 118), struct.pack("<I", 119), 1)
    assert combines.read_combine(b, 0, len(b)) == ("cut", [])
    for end in range(len(b)):
        combines.read_combine(b, 0, end)
