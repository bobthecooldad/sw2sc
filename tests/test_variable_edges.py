import struct
import unittest
from sw2sc import features


def ref(tag, fid, value, next_value=0):
    return struct.pack("<HHHHIIII", tag, 0, 0x8020, 0, fid, 0, value, next_value)


class VariableEdges(unittest.TestCase):
    def test_controls_require_complete_ordered_distinct_records(self):
        names = ["D0", "D01", "D02", "D03"]
        radii = list(zip(names, [2.0, 3.0, 4.0, 5.0]))
        points = list(zip(names, [(0., 0., 0.), (1., 0., 0.), (0., 1., 0.), (1., 1., 0.)]))
        controls = features._variable_edge_controls([7, 3], radii, points)
        self.assertEqual(controls[0], (7, [("D0", 2., (0., 0., 0.)), ("D01", 3., (1., 0., 0.))]))
        self.assertEqual(controls[1][0], 3)
        for ids, rs, ps in [([7, 7], radii, points), ([7], radii, points),
                            ([7, 3], radii, points[:-1]), ([7, 3], radii, points[::-1]),
                            ([7, 3], [("D0", float("nan"))] + radii[1:], points),
                            ([7, 3], radii, [points[0], ("D01", points[0][1])] + points[2:])]:
            self.assertEqual(features._variable_edge_controls(ids, rs, ps), [])

    def test_dimensions_do_not_cross_feature_boundaries(self):
        kw = ('<Feature id="1" Name="Empty" Type="Fillet"/>'
              '<Feature id="2" Name="Round &amp; Blend" Type="Fillet">'
              '<Dimension Name="D0">1.25</Dimension><Dimension Name="D01">2.5</Dimension>'
              '</Feature>')
        self.assertEqual(features.sheetread.own_dims(kw, "Empty"), [])
        self.assertEqual(features.sheetread.own_dims(kw, "Round & Blend"), [("D0", "1.25"), ("D01", "2.5")])
        self.assertEqual(features.sheetread.own_dims(kw, "Missing"), [])

    def test_radius_points_require_matching_value_and_repeated_point(self):
        name = b"\xff\xfe\xff\x02" + "D0".encode("utf-16le")
        payload = bytearray(101)
        payload[8:12] = b"\xff" * 4
        payload[16:22] = b"\xff\xfe\xff\0\0\0"
        struct.pack_into("<d", payload, 22, 0.0125)
        struct.pack_into("<3d", payload, 53, 0.1, -0.2, 0.3)
        struct.pack_into("<3d", payload, 77, 0.1, -0.2, 0.3)
        data = name + payload
        self.assertEqual(features._variable_radius_points(data, 0, len(data), [("D0", 12.5)]),
                         [("D0", (0.1, -0.2, 0.3))])
        self.assertEqual(features._variable_radius_points(data, 0, len(data), [("D0", 13)]), [])
        self.assertEqual(features._variable_radius_points(data, 0, len(data) - 1, [("D0", 12.5)]), [])
        self.assertEqual(features._variable_radius_points(data + data, 0, 2 * len(data), [("D0", 12.5)]), [])

    def test_requires_each_own_face_and_two_selected_faces(self):
        data = (ref(0x8012, 10, 2) + ref(0x8010, 11, 4, 100) + ref(0x8011, 12, 0)
                + ref(0x8012, 10, 1) + ref(0x8010, 11, 5, 100) + ref(0x8011, 12, 1))
        refs = features._variable_edge_refs(data, [], 0, len(data), 10, {10, 11, 12}, 2)
        self.assertEqual(refs, [(2, ("side", 11, 4), ("end", 12, 0)),
                                (1, ("side", 11, 5), ("end", 12, 1))])
        self.assertEqual(features._variable_edge_refs(data, [], 0, len(data) - 24, 10, {10, 11, 12}, 2), [])
        self.assertEqual(features._variable_edge_refs(data, [], 0, len(data), 10, {10, 11}, 2), [])
        self.assertEqual(features._variable_edge_refs(data, [], 0, len(data), 10, {10, 11, 12}, 3), [])


if __name__ == "__main__":
    unittest.main()
