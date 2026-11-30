"""F-039: a sketch's segment records number their end points by file age.

In 2015+ files the two references are `point id - 1`; in pre-2015 files they are positions
in the sketch's point-record list (the same numbering the curve records use). These tests build
synthetic segment records and drive `_read_segments` both ways, so they need no sample file.
"""
import struct
import unittest

from sw2sc import features
from sw2sc.features import Sketch


def _seg(cid, a, c, flag):
    """One segment record in the on-disk layout `_read_segments` reads: a u32 curve id, the
    `FF FF 1F 00` header, `F0 3F`, then the two references and the flag (no `1E 00`, so it is a
    segment and not a point). A trailing `01 00` keeps the eight bytes after `F0 3F` non-zero."""
    return struct.pack("<I", cid) + b"\xff\xff\x1f\x00" + b"\xf0\x3f" + struct.pack("<HHHH", a, c, flag, 1)


class OldFileNumbering(unittest.TestCase):
    """A pre-2015 sketch: a triangle read from the point handles (ids 10, 20, 30) plus two
    construction centrelines whose references are positions in the point list, not ids."""

    def setUp(self):
        self.order = [10, 20, 30, 40, 50]          # the entity point-record order (positions 0..4)
        pts = {10: (0.0, 0.0), 20: (10.0, 0.0), 30: (5.0, 8.0), 40: (5.0, 0.0), 50: (5.0, 8.0)}
        self.coords = pts
        self._orig = features._entities
        features._entities = lambda b, s, e: [("P", pid, *pts[pid], True) for pid in self.order]

    def tearDown(self):
        features._entities = self._orig

    def _sketch(self):
        sk = Sketch("Sketch1", 0, 0)
        sk.points = dict(self.coords)
        sk.lines = [(10, 20), (20, 30), (30, 10)]   # the three triangle edges, from the handles
        return sk

    def test_positions_decode_to_point_ids_and_add_centrelines(self):
        # normal records (flag 1) at positions matching the three edges, so the sketch validates;
        # then two construction records (flag 0): a known edge, and a new centreline 40->50.
        b = b"".join([
            _seg(1, 0, 1, 1),   # positions 0,1 -> ids 10,20   == edge (10,20)
            _seg(2, 1, 2, 1),   # positions 1,2 -> ids 20,30   == edge (20,30)
            _seg(3, 2, 0, 1),   # positions 2,0 -> ids 30,10   == edge (30,10)
            _seg(4, 0, 1, 0),   # construction over the existing edge (10,20)
            _seg(5, 3, 4, 0),   # construction centreline 40->50, on no edge: must be added
        ])
        sk = self._sketch()
        features._read_segments(b, sk, 0, len(b), {}, old=True)
        self.assertIn((40, 50), sk.lines)                       # the centreline was read
        self.assertEqual(sorted(sk.lines[i] for i in sk.construction), [(10, 20), (40, 50)])

    def test_misread_numbering_reads_nothing(self):
        # with too few normal records naming a known edge, the sketch is left as the handles read it
        b = b"".join([_seg(1, 0, 3, 1), _seg(2, 3, 4, 0)])      # position 3,4 -> ids 40,50: not edges
        sk = self._sketch()
        features._read_segments(b, sk, 0, len(b), {}, old=True)
        self.assertEqual(sk.lines, [(10, 20), (20, 30), (30, 10)])
        self.assertEqual(sk.construction, set())


class NewFileNumbering(unittest.TestCase):
    """A 2015+ sketch is unchanged: the references are `point id - 1`, read without `_entities`."""

    def _sketch(self):
        sk = Sketch("Sketch1", 0, 0)
        sk.points = {1: (0.0, 0.0), 2: (10.0, 0.0), 3: (5.0, 8.0), 4: (5.0, 0.0)}
        sk.lines = [(1, 2), (2, 3), (3, 1)]
        return sk

    def test_id_minus_one_still_used(self):
        b = b"".join([
            _seg(1, 0, 1, 1),   # id-1: 0,1 -> ids 1,2 == edge (1,2)
            _seg(2, 1, 2, 1),   # -> ids 2,3 == edge (2,3)
            _seg(3, 0, 3, 0),   # construction centreline ids 1,4 : added
        ])
        sk = self._sketch()
        features._read_segments(b, sk, 0, len(b), {}, old=False)
        self.assertIn((1, 4), sk.lines)
        self.assertIn(sk.lines.index((1, 4)), sk.construction)


if __name__ == "__main__":
    unittest.main()
