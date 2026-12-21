"""Sheet rule dimensions use their recorded length units and a unitless k-factor."""
import struct
from unittest.mock import patch

from sw2sc.features import _sheet_rule


def test_sheet_rule_requires_all_three_values():
    with patch("sw2sc.features._kw_length", side_effect=lambda v, *_: float(v)):
        assert _sheet_rule([("Thickness", "2"), ("D1", "R3"), ("D2", "0.42")], b"", 0, 0, [1.]) == {
            "thickness": 2., "bend_radius": 3., "k_factor": .42}
        assert _sheet_rule([("Thickness", "2"), ("D1", "R3")], b"", 0, 0, [1.]) is None
        assert _sheet_rule([("Thickness", "0"), ("D1", "R3"), ("D2", "0.42")], b"", 0, 0, [1.]) is None


def test_sheet_rule_uses_exact_record_lengths():
    data = b"a" + struct.pack("<d", .002) + b"b" + struct.pack("<d", .003) + bytes(16)
    assert _sheet_rule([("Thickness", "2"), ("D1", "R3"), ("D2", "0.42")], data, 0, len(data), [1.]) == {
        "thickness": 2., "bend_radius": 3., "k_factor": .42}
