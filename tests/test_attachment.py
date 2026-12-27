"""F-038: dimension attachment records carry projected model edges.

A dimension whose line handle names no line read can reference projected model geometry:
the sketch stores the dimension's attachment — the measured value (at least twice) and the
projected edge's endpoints as two coordinate pairs exactly 24 bytes apart. The recovery takes
a stored line only when it validates exactly (parallel at exactly the saved distance, unique).
These tests build synthetic attachment bytes, so they need no sample file.
"""
import struct
import unittest

from sw2sc import features
from sw2sc.features import Sketch


def _attachment(value, p1, p2):
    """A synthetic attachment region: the projected edge's endpoints as two coordinate pairs
    24 bytes apart, then the measured value twice (the on-disk shape `_attachment_lines` reads)."""
    return (struct.pack("<dd", *p1) + bytes(8) + struct.pack("<dd", *p2) + bytes(8)
            + bytes(64) + struct.pack("<d", value) + bytes(16) + struct.pack("<d", value))


class AttachmentLines(unittest.TestCase):
    def test_stored_line_extracted(self):
        b = _attachment(0.01, (-0.02, 0.01), (0.03, 0.01))
        lines = features._attachment_lines(b, 0, len(b), 0.01)
        self.assertIn(((-0.02, 0.01), (0.03, 0.01)), lines)

    def test_value_once_is_not_an_attachment(self):
        b = struct.pack("<dd", -0.02, 0.03) + bytes(8) + struct.pack("<dd", 0.04, 0.03) + bytes(8)
        b += bytes(64) + struct.pack("<d", 0.01)   # the value only once
        self.assertEqual(features._attachment_lines(b, 0, len(b), 0.01), [])


class RecoverAttachmentLines(unittest.TestCase):
    def _point_line_sketch(self):
        sk = Sketch("S", 0, 0)
        sk.points = {1: (-.04, .07), 2: (.05, .08), 3: (0., .02)}
        sk.point_order = [1, 2, 3]
        sk.raw_point_ids = [None, None, 3]
        sk.dims = [("D1", "sgPntLineDist", .01, [("sgPointHandle", 2), ("sgLineHandle", 7)])]
        return sk

    def test_point_line_attachment_links_unique_projected_edge(self):
        sk = self._point_line_sketch()
        b = _attachment(.01, (-.02, .01), (.03, .01))
        features._recover_attachment_lines(b, sk, 0, len(b))
        self.assertEqual(sk.curve_of[("line", 7)], "l1")
        self.assertIn(0, sk.construction)
        self.assertEqual(tuple(sk.points[p] for p in sk.lines[0]), ((-.02, .01), (.03, .01)))

    def test_point_line_attachment_rejects_ambiguous_or_missing_records(self):
        b = _attachment(.01, (-.02, .01), (.03, .01))
        for case in ("point", "line", "raw", "resolved", "record", "distance"):
            sk = self._point_line_sketch()
            data = b
            if case == "point": sk.points[2] = (.05, 0.)
            if case == "line": data += _attachment(.01, (-.04, .03), (.05, .03))
            if case == "raw": sk.raw_point_ids[2] = None
            if case == "resolved": sk.curve_of[("line", 7)] = "l9"
            if case == "record": sk.srec_geom[("line", 7)] = (1, 2)
            if case == "distance": sk.points[3] = (0., .04)
            features._recover_attachment_lines(data, sk, 0, len(data))
            self.assertFalse(sk.lines, case)
            self.assertEqual(sk.curve_of.get(("line", 7)), "l9" if case == "resolved" else None, case)

    def _sketch(self):
        sk = Sketch("Sketch1", 0, 0)
        sk.points = {1: (0.0, 0.0), 2: (0.05, 0.0)}
        sk.lines = [(1, 2)]
        sk.dims = [("D1", "sgLLDist", 0.01, [("sgLineHandle", 0), ("sgLineHandle", 7)])]
        sk.curve_of = {("line", 0): "l1"}
        return sk

    def test_unique_parallel_stored_line_links_the_handle(self):
        sk = self._sketch()
        b = _attachment(0.01, (-0.02, 0.01), (0.03, 0.01))
        features._recover_attachment_lines(b, sk, 0, len(b))
        self.assertEqual(sk.lines[-1], (3, 4))
        self.assertIn(len(sk.lines) - 1, sk.construction)
        self.assertEqual(sk.curve_of[("line", 7)], f"l{len(sk.lines)}")
        self.assertEqual(sk.points[3], (-0.02, 0.01))
        self.assertEqual(sk.points[4], (0.03, 0.01))

    def test_existing_points_are_reused(self):
        sk = self._sketch()
        sk.points[3] = (-0.02, 0.01)
        b = _attachment(0.01, (-0.02, 0.01), (0.03, 0.01))
        features._recover_attachment_lines(b, sk, 0, len(b))
        self.assertEqual(sk.lines[-1], (3, 4))
        self.assertEqual(len(sk.points), 4)

    def test_wrong_distance_links_nothing(self):
        sk = self._sketch()
        b = _attachment(0.01, (-0.02, 0.02), (0.03, 0.02))   # 20 mm away, value says 10
        features._recover_attachment_lines(b, sk, 0, len(b))
        self.assertEqual(sk.lines, [(1, 2)])
        self.assertNotIn(("line", 7), sk.curve_of)

    def test_two_fitting_lines_are_ambiguous_and_link_nothing(self):
        sk = self._sketch()
        b = _attachment(0.01, (-0.02, 0.01), (0.03, 0.01)) + _attachment(0.01, (-0.04, -0.01), (0.05, -0.01))
        features._recover_attachment_lines(b, sk, 0, len(b))
        self.assertEqual(sk.lines, [(1, 2)])
        self.assertNotIn(("line", 7), sk.curve_of)

    def test_non_parallel_stored_line_links_nothing(self):
        sk = self._sketch()
        b = _attachment(0.01, (0.0, -0.01), (0.0, 0.03))   # vertical, anchor is horizontal
        features._recover_attachment_lines(b, sk, 0, len(b))
        self.assertEqual(sk.lines, [(1, 2)])


if __name__ == "__main__":
    unittest.main()
