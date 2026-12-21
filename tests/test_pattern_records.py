"""Synthetic record layouts for pattern sources and skipped instances."""
import struct

from sw2sc.archive import Record
from sw2sc.features import Feature
from sw2sc.patternread import _assign, listed, read_pattern_records, read_sources, skipped_copies


def write_list(b, at, tag, numbers):
    data = struct.pack("<HH", tag, len(numbers))
    data += b"".join(struct.pack("<H", n) for n in numbers)
    data += struct.pack("<HHI", tag, 0, 1)
    b[at:at + len(data)] = data


def test_list_requires_matching_tags_and_complete_numbers():
    b = bytearray(40)
    write_list(b, 4, 0x8155, [17, 23])
    assert listed(b, 0, 20) == [17, 23]
    assert listed(b, 0, 19) == []
    b[12] ^= 1
    assert listed(b, 0, len(b)) == []
    write_list(b, 4, 0x8155, [0, 23])
    assert listed(b, 0, len(b)) == []


def test_alignment_uses_class_anchors_and_monotonic_order():
    places = [
        (100000, 1000, "cut", True, "first"),
        (200000, 2000, "cut", False, "second"),
        (210000, 2060, "mirror", True, "mirror"),
        (300000, 2900, "sheettab", False, "tab"),
        (302000, 2924, "sheetedge", False, "flange"),
    ]
    wanted = {2390: (210000, None, True), 2460: (250000, "mirror", False),
              3500: (320000, None, True), 3530: (320000, None, True)}
    assert _assign(wanted, places) == {2390: 1, 2460: 2, 3500: 3, 3530: 4}
    assert _assign({1: (100000, None, True)}, places) is None


def test_sources_and_skips_use_their_own_feature_boundaries():
    b = bytearray(200)
    records = [Record(at, number, "object", False) for at, number in
               ((0, 10), (20, 20), (60, 30), (100, 40), (130, 50))]
    feats = [Feature("boss", "Base", 0, ""), Feature("cut", "Cut", 20, ""),
             Feature("mirror", "Mirror", 60, ""),
             Feature("pattern", "Pattern", 100, "moLPattern_c")]
    write_list(b, 64, 0x8155, [20, 10, 20])
    write_list(b, 104, 0x8156, [20])
    records[-1].cls = "moLPatternItemId_c"
    p = 132
    for i, j, tag in ((2, -1, 0x8100), (4, 2, 0)):
        struct.pack_into("<ii", b, p, i, j)
        struct.pack_into("<H", b, p + 17, tag)
        p += 19
    read_pattern_records(b, records, feats)
    assert feats[2].sources == ["Base", "Cut"]
    assert feats[3].sources == ["Cut"]
    assert feats[3].pattern["skip"] == [[2, -1], [4, 2]]
    assert skipped_copies(b, records, 100, 151) == [[2, -1]]


def test_skip_records_reject_invalid_padding_and_out_of_range_steps():
    b = bytearray(50)
    records = [Record(4, 1, "moCirPatternItemId_c", True)]
    struct.pack_into("<H", b, 8, 3)
    p = 13
    struct.pack_into("<ii", b, p, 1, -1)
    struct.pack_into("<H", b, p + 17, 0)
    assert skipped_copies(b, records, 0, len(b)) == [[1, -1]]
    b[p + 10] = 1
    assert skipped_copies(b, records, 0, len(b)) == []
    b[p + 10] = 0
    struct.pack_into("<i", b, p + 4, 1000)
    assert skipped_copies(b, records, 0, len(b)) == []


def test_recovered_feature_tags_anchor_later_source_numbers():
    b = bytearray(321000)
    records = []
    for offset, number, new_class in ((100000, 1000, True), (200000, 2000, False),
                                      (210000, 2060, True), (300000, 2900, False),
                                      (302000, 2924, False), (320000, 4000, False)):
        records.append(Record(offset, number, "object", new_class))
        struct.pack_into("<H", b, offset, 0xffff if new_class else 0x8001)
    # This feature was recovered by name and has no corresponding archive record.
    struct.pack_into("<H", b, 250000, 0x8000 | 2459)
    feats = [Feature(kind, name, offset, cls) for kind, name, offset, cls in (
        ("cut", "First", 100000, ""), ("cut", "Second", 200000, ""),
        ("mirror", "Anchor", 210000, ""), ("mirror", "Recovered", 250000, ""),
        ("sheettab", "Tab", 300000, ""), ("sheetedge", "Flange", 302000, ""),
        ("pattern", "Pattern", 320000, "moLPattern_c"))]
    write_list(b, 250004, 0x8150, [2390])
    write_list(b, 320004, 0x8151, [3530, 3500])
    read_sources(b, records, feats)
    assert feats[3].sources == ["Second"]
    assert feats[-1].sources == ["Tab", "Flange"]
