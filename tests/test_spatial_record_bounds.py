import struct
import unittest

from sw2sc import features, design


class SpatialRecordBoundsTests(unittest.TestCase):
    def test_point_record_must_fit_in_its_feature(self):
        p = (0.0231, 0.0367, 0.0449)
        record = struct.pack("<dH3d", 1.0, 0x8038, *p) + bytes((8, 0, 1))
        self.assertEqual(features._point_records_3d(record, 0, len(record)), [p])
        self.assertEqual(features._point_records_3d(record, 0, len(record) - 1), [])
        self.assertEqual(features._point_records_3d(record, 0, 8), [])

    def test_repeated_point_can_end_at_the_feature_boundary(self):
        p = (0.0231, 0.0367, 0.0449)
        packed = struct.pack("<3d", *p)
        body = packed + bytes((0x55, 0x66, 0x77)) + packed
        self.assertEqual(features._points_3d(body, 0, len(body)), [p])
        self.assertEqual(features._points_3d(body, 0, len(body) - 1), [])

    def test_variable_fillet_is_not_a_constant_radius_fillet(self):
        self.assertFalse(features._is_fillet_class("VarFillet_c", "Fillet"))
        self.assertTrue(features._is_fillet_class("Fillet_c", "Fillet"))

    def test_shifted_point_line_handle_requires_unique_distance(self):
        sk = features.Sketch("S", 0)
        sk.points = {1: (0.0, 0.0), 2: (0.010, 0.0), 3: (0.0, 0.020),
                     4: (0.010, 0.020), 5: (0.005, 0.003),
                     6: (0.0, 0.006), 7: (0.010, 0.006)}
        sk.lines = [(1, 2), (3, 4), (6, 7)]
        sk.curve_of = {("line", 4): "l2", ("line", 5): "l1"}
        sk.dims = [("D1", "sgPntLineDist", 0.003, [("sgPointHandle", 4), ("sgLineHandle", 4)])]
        sk.add_plane((features.FRONT, (0.0, 0.0, 0.0)), "test")
        written = design.sketch_feature(sk, 1)
        self.assertEqual(sk.params[0]["name"], "S_D1")
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "point_line_distance")

        # Two shifted lines at the same distance leave the dimension ambiguous.
        sk.curve_of[("line", 3)] = "l3"
        design.sketch_feature(sk, 1)
        self.assertFalse(sk.params)

    def test_displayed_radius_uses_document_units(self):
        body = bytes((0x55, 0x66, 0x77)) + struct.pack("<d", 0.0127) + bytes(8)
        unit = [25.4]
        self.assertAlmostEqual(features._kw_length("R0.5", body, 0, len(body), unit), 12.7)
        self.assertEqual(unit, [25.4])


if __name__ == "__main__":
    unittest.main()
