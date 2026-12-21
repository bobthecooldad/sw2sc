"""A pattern's values and way read from its own dimension records (synthetic layouts)."""
import math
import struct

from sw2sc import features, verify
from sw2sc.features import Feature, _shown_as
from sw2sc.patternread import placement, recorded_values


def parameter(name, value):
    return (b"\x04\x80\xff\xfe\xff\x02" + name.encode("utf-16le") + bytes(7) + b"\x40\xff\xff\xff\xff"
            + bytes(4) + b"\xff\xfe\xff" + bytes(3) + value)


def frame(rows, t):
    return (b"\x01\x00" + bytes([rows is not None]) + struct.pack(f"<{len(rows or ()) + 4}d", *(rows or ()), *t, 1.0)
            + b"\0\0\0\x01\0\x01\0\0\0")


def line(d):
    return b"\xc7\xcf\xff\xff" * 2 + b"\0\0\0\0\x58\x1b\0\0" + bytes(16) + struct.pack("<7d", 0.1, 0, 0, 0, *d)


def count(n):
    return struct.pack("<I", n) + b"\0\0\0\xb5"


def grid(first_line=(0, 0, -1)):
    """Two rows: the first against the edge it names, the second along +x, no rotation stored."""
    return (bytes(40) + parameter("D1", count(3)) + parameter("D3", struct.pack("<d", 0.0508))
            + frame((0, 0, -1, 0, 1, 0, 1, 0, 0), (0.1, -0.003, 0.05))
            + parameter("D2", count(2)) + parameter("D4", struct.pack("<d", 0.01905))
            + frame(None, (0.05, -0.003, 0.1)) + line(first_line) + line((1, 0, 0)) + bytes(40))


def test_grid_reads_values_and_signed_directions():
    b = grid()
    assert recorded_values(b, 0, len(b), "linear") == {"count1": 3.0, "spacing1": 50.8, "count2": 2.0, "spacing2": 19.05}
    assert placement(b, 0, len(b), "linear", True) == {"dir1": [0, 0, 1], "dir2": [1, 0, 0]}
    assert placement(b, 0, len(b), "linear") == {"dir1": [0, 0, 1]}
    assert set(recorded_values(b, 0, 40, "linear").values()) == {None}


def test_a_frame_across_the_named_line_is_not_used():
    b = grid(first_line=(0, 1, 0))
    assert placement(b, 0, len(b), "linear", True) == {}


def test_circular_axis_is_the_normal_of_the_angles_frame():
    b = (bytes(40) + parameter("D1", count(3)) + parameter("D2", struct.pack("<d", math.pi / 4))
         + frame((1, 0, 0, 0, 0, 1, 0, -1, 0), (-0.0508, 0.0127, -0.003)))
    assert recorded_values(b, 0, len(b), "circular") == {"count1": 3.0, "angle": 45.0}
    assert placement(b, 0, len(b), "circular") == {"origin": [50.8, 3.0, 12.7], "axis": [0, 1, 0]}


def test_shown_length_must_round_to_the_recorded_one():
    assert _shown_as("2", 50.8) and _shown_as("2.00", 50.8) and _shown_as(None, 50.8)
    assert not _shown_as("2.10", 50.8)


def test_recorded_way_gives_one_grid_and_both_turns():
    linear = {"kind": "linear", "count1": 3.0, "spacing1": 5.0, "count2": 2.0, "spacing2": 4.0,
              "dir1": [0.0, 0.0, 1.0], "dir2": [1.0, 0.0, 0.0], "skip": [[2, 1]]}
    assert verify._recorded_patterns(linear) == [
        {"type": "rectangular", "dir1": [0, 0, 1], "count1": "3", "spacing1": "5.0", "dir2": [1, 0, 0],
         "count2": "2", "spacing2": "4.0", "skip": [[[0, 2, 1]]]}]
    assert verify._recorded_patterns({k: v for k, v in linear.items() if k != "dir2"}) == []
    turns = verify._recorded_patterns({"kind": "circular", "count1": 3.0, "angle": 45.0, "origin": [1, 2, 3], "axis": [0, 1, 0]})
    assert [(p["angle"], p["axis"][1]) for p in turns] == [("90 deg", 1), ("90 deg", -1), ("45 deg", 1), ("45 deg", -1)]
