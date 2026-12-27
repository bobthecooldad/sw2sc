"""Unnumbered extrusions need evidence of their direction or class."""

import struct

from sw2sc.features import BOSS, CUT, Feature
from sw2sc.sketchread import _edge_refs, _fid, _recover
from sw2sc.archive import Record
from sw2sc.verify import fully_decoded


def test_untyped_extrusion_requires_a_known_class_or_direction():
    data = bytes([0x20, 0x80, 0x01, 0x80, 0x20, 0x80, 0x02, 0x80, 0xff, 0xfe, 0xff, 5])
    data += "Plain".encode("utf-16le")
    assert _recover(data, [], '<Extrusion Name="Plain"/>') == []

    for kw, expected in (
        ('<Extrusion Name="Plain" Type="Boss-Extrude"/>', BOSS),
        ('<Extrusion Name="Plain" Type="Cut-Extrude"/>', CUT),
        ('<Cut Name="Plain"/>', CUT),
    ):
        records = _recover(data, [], kw)
        assert len(records) == 1
        assert records[0][1].cls == expected

    known = (0, Record(0, 1, CUT, False), "Known")
    kw = '<Feature id="1" Name="Known" Type="Control"/><Extrusion Name="Plain"/>'
    records = _recover(data, [known], kw)
    assert len(records) == 2
    assert records[1][1].cls == CUT


def test_untyped_record_keeps_its_identity_without_guessing_direction():
    head = bytes([0x20, 0x80, 0x01, 0x80, 0x20, 0x80, 0x02, 0x80, 0xff, 0xfe, 0xff, 5])
    head += "Plain".encode("utf-16le")
    tail = bytes(8) + struct.pack("<I", 37)
    kw = '<Extrusion Name="Plain"/>'
    data = head + tail
    records = _recover(data, [], kw)
    assert len(records) == 1
    record = records[0][1]
    assert record.cls == "" and _fid(data, record) == 37
    assert not fully_decoded([Feature("boss", "Base", 0, BOSS), Feature("tbd", "Plain", 0, "",
                              reason="extrusion kind not read")])

    # A later fillet can refer to the operation's ID without knowing its direction.
    refs = bytes([4, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0])
    refs += b"".join(struct.pack("<HHHHIIII", 0x8001, 0, 0x8002, 0, 37, 0, v, 0)
                     for v in (2, 3, 0, 1))
    assert not _edge_refs(refs, [], None, len(refs), set(), 999, 0)
    assert len(_edge_refs(refs, [], None, len(refs), {_fid(data, record)}, 999, 0)) == 1

    # Truncation, a nonzero fixed prefix or an invalid ID must not create an identity.
    for invalid in (head + tail[:8], head + b"\x01" + tail[1:],
                    head + bytes(8) + struct.pack("<I", 0),
                    head + bytes(8) + struct.pack("<I", 0x10000)):
        assert _recover(invalid, [], kw) == []
    assert _recover(data, [], '<Feature id="1" Name="Plain" Type="Other"/>') == []
