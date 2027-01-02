"""Recover closed profiles when coincident arc centres have distinct point IDs."""
import struct
import unittest

from sw2sc import features, sketchread
from sw2sc.features import Sketch


def point(pid, x, y):
    out = bytearray(struct.pack("<I", pid))
    out.extend(bytes.fromhex("ff ff 1f 00 01") + b"\xff" * 8)
    out.extend(bytes.fromhex("00 00 80 bf") + bytes(16))
    out.extend(bytes.fromhex("80 bf 00 00 f0 3f 1e 00"))
    out.extend(struct.pack("<dd", x, y))
    return bytes(out)


def segment(cid, a, c, center=None, flag=1):
    out = bytearray(point(cid, 0., 0.)[:-18])
    k = len(out)
    out.extend(struct.pack("<HHH", a, c, flag))
    out.extend(bytes(26))
    if center is not None:
        struct.pack_into("<HH", out, k + 20, center, 0xFFFE)
    return bytes(out)

class ClosedRecordCenters(unittest.TestCase):
    def recover(self, center_delta):
        coords = [(11, 0., 0.), (9, 1., 0.5), (10, -1., 0.5),
                  (12, -1., -0.5), (13, 1., -0.5), (3, center_delta, 0.)]
        data = b"".join(point(*p) for p in coords)
        data += b"".join([segment(1, 2, 3), segment(2, 1, 4),
                          segment(2, 1, 2, 0), segment(3, 3, 4, 0)])
        sk = Sketch("S", 0)
        sk.points = {pid: (x, y) for pid, x, y in coords}
        sk.arcs = [(9, 10, 11), (12, 13, 3)]
        sk.curve_of = {("arc", 2): "a1", ("arc", 3): "a2"}
        sketchread._recover_closed_record_profile(data, sk, 0, len(data))
        return sk

    def test_coincident_centers_with_different_ids_recover_lines(self):
        sk = self.recover(0.)
        self.assertEqual(sk.lines, [(10, 12), (9, 13)])
        self.assertEqual(sk.arcs, [(9, 10, 11), (12, 13, 11)])
        self.assertEqual(sk.srec_of[("arc", 3)], "a2")
        self.assertEqual(sk.curve_of[("arc", 3)], "a2")

    def test_distinct_centers_do_not_replace_existing_profile(self):
        sk = self.recover(0.0001)
        self.assertEqual(sk.lines, [])
        self.assertEqual(sk.arcs, [(9, 10, 11), (12, 13, 3)])
        self.assertEqual(sk.srec_of, {})

    def test_explicit_construction_record_preserves_a_handle_during_recovery(self):
        coords = [(1, 0., 0.), (2, 1., 0.), (3, 1., 1.), (4, 0., 1.),
                  (5, 2., 0.), (6, 3., 0.)]
        for flag, recovered in [(0, True), (1, False)]:
            data = b"".join(point(*p) for p in coords)
            data += b"".join(segment(*s) for s in [(1, 0, 1), (2, 1, 2), (3, 2, 3), (4, 3, 0)])
            data += segment(5, 4, 5, flag=flag)
            sk = Sketch("S", 0)
            sk.points = {pid: (x, y) for pid, x, y in coords}
            sk.lines = [(1, 2), (2, 3), (3, 4), (5, 6)]
            sk.curve_of = {("line", i): f"l{i + 1}" for i in range(4)}
            sketchread._recover_closed_record_profile(data, sk, 0, len(data))
            self.assertEqual(bool(sk.srec_of), recovered)
            if recovered:
                self.assertEqual(sk.lines[-1], (5, 6))
                self.assertEqual(sk.construction, {4})
                self.assertEqual(sk.curve_of[("line", 3)], "l5")


if __name__ == "__main__":
    unittest.main()
