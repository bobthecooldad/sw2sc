import struct

from sw2sc import features  # Load the sketch reader through its public entry point.
from sw2sc.sketchread import _raw_end_specs


def test_tagged_end_spec_requires_complete_layout():
    b = struct.pack('<H', 0x8012) + b'\0\0\1\0' + bytes(12)
    b += struct.pack('<III', 2, 1, 0) + b'\1\0\0\1'
    assert _raw_end_specs(b, 0, len(b)) == [(0x8012, 2)]
    assert _raw_end_specs(b, 0, len(b)-1) == []
    bad = bytearray(b)
    bad[22] = 0
    assert _raw_end_specs(bad, 0, len(bad)) == []
