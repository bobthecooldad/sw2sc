import struct

from sw2sc.regions import picked_outlines


def outline(position, numbers):
    return (b"\x10\x90" + struct.pack("<H", len(numbers))
            + struct.pack(f"<{len(numbers)}I", *numbers)
            + b"\x01\x00" + struct.pack("<I", position)
            + b"\x01\x00\x00\x00" + b"\xff" * 12 + b"\x05\x00\x00\x00\x05\x00\x00\x00")


def test_outline_positions_can_be_written_out_of_order():
    first, second = outline(0, [12]), outline(1, [27])
    data = second + first
    assert picked_outlines(data, 0, len(data)) == [[12], [27]]
    assert picked_outlines(second, 0, len(second)) == []
