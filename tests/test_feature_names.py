"""Feature names in their records (synthetic layouts)."""
import struct

from sw2sc.archive import Record
from sw2sc.features import _name


def test_a_slash_in_a_name_is_a_path_unless_keywords_lists_that_feature():
    name = "15/64 (0.23438) Diameter Hole1"
    cls = b"moHoleWzd_c"
    b = (b"\xff\xff\x01\x00" + struct.pack("<H", len(cls)) + cls + b"\x04\x80\xff\xfe\xff"
         + bytes([len(name)]) + name.encode("utf-16le") + bytes(16))
    r = Record(0, 1, "moHoleWzd_c", True)
    assert _name(b, r) is None
    assert _name(b, r, {"another"}) is None
    assert _name(b, r, {name}) == name
