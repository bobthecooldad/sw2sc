import struct
import unittest

from sw2sc.spatial import read_spatial_lines


def point(pid, xyz, tag=0x8010, curve_id=4):
    b = bytearray(48)
    struct.pack_into("<I", b, 0, pid)
    b[4:8] = bytes([0xff, 0xff, 0x1f, 0])
    b[17:21] = bytes([0, 0, 0x80, 0xbf])
    b[37:39] = bytes([0x80, 0xbf])
    b.extend(struct.pack("<d", 1.0) + bytes(8) + struct.pack("<H3dHHHH", 14, *xyz, 0, 1, tag, curve_id))
    b.extend(bytes([0xff] * 4) + bytes(14))
    return bytes(b)


def segment(cid, a, b, flag=1):
    raw = bytearray(point(cid, (0., 0., 0.))[:48])
    raw.extend(struct.pack("<d", 1.0) + bytes(8))
    raw.extend(struct.pack("<HHH", a, b, flag) + bytes(14))
    raw.extend(struct.pack("<6H", 0, 0, cid + 1, 0, 0xffff, 31) + bytes(48))
    return bytes(raw)


class SpatialLines(unittest.TestCase):
    def test_wires_keep_model_coordinates_and_ids(self):
        from sw2sc import features, design
        sk = features.Sketch("Spatial", 0)
        sk.add_plane((features.STANDARD_PLANES[0], (0.0, 0.0, 0.0)), "test")
        sk.spatial_lines = [(4, (0.01, 0.02, 0.03), (0.02, 0.02, 0.05))]
        written = design.sketch_feature(sk, 1)["sketch"]
        self.assertEqual(written["wires"], [{
            "id": "w5", "space": "component",
            "pts": [[10.0, 20.0, 30.0], [20.0, 20.0, 50.0]],
            "fit": [[10.0, 20.0, 30.0], [20.0, 20.0, 50.0]],
        }])

    def test_requires_two_complete_line_handles(self):
        tags = {0x8010: "sgLineHandle"}
        a, b = (0.0, 0.0, 0.01), (0.01, 0.0, 0.02)
        first, second = point(1, a), point(2, b)
        self.assertEqual(read_spatial_lines(first, 0, len(first), tags), [])
        data = first + second + segment(3, 0, 1)
        self.assertEqual(read_spatial_lines(data, 0, len(data), tags), [(4, a, b)])
        self.assertEqual(read_spatial_lines(data, 0, len(first + second) - 15, tags), [])
        self.assertEqual(read_spatial_lines(data, 0, len(data), {0x8010: "sgArcHandle"}), [])

    def test_only_a_verified_nonconstruction_segment_is_a_wire(self):
        tags = {0x8010: "sgLineHandle"}
        a, b = (0.0, 0.0, 0.01), (0.01, 0.0, 0.02)
        points = point(1, a) + point(2, b)
        self.assertEqual(read_spatial_lines(points, 0, len(points), tags), [])
        construction = points + segment(3, 0, 1, 0)
        self.assertEqual(read_spatial_lines(construction, 0, len(construction), tags), [])
        conflict = points + segment(3, 0, 1, 1) + segment(4, 0, 1, 0)
        self.assertEqual(read_spatial_lines(conflict, 0, len(conflict), tags), [])

    def test_other_entities_and_incomplete_lines_remain_partial(self):
        a, b = (0.0, 0.0, 0.01), (0.01, 0.0, 0.02)
        incomplete = bytearray(point(3, (0.02, 0.0, 0.03)))
        struct.pack_into("<H", incomplete, 96, 7)
        invalid = bytearray(point(4, (0.03, 0.0, 0.04)))
        struct.pack_into("<H", invalid, 90, 13)
        struct.pack_into("<H", invalid, 96, 7)
        data = point(1, a) + point(2, b) + point(5, (0.0, 0.1, 0.0), 0x8011) + incomplete + invalid + segment(6, 0, 1)
        tags = {0x8010: "sgLineHandle", 0x8011: "sgArcHandle"}
        self.assertEqual(read_spatial_lines(data, 0, len(data), tags), [(4, a, b)])

    def test_sparse_point_ids_are_used_when_two_lines_confirm_them(self):
        tags = {0x8010: "sgLineHandle"}
        a, b, c, d, e, f = [(i * .001, i * .002, i * .003) for i in range(1, 7)]
        data = b"".join(point(pid, xyz, curve_id=cid) for pid, xyz, cid in
                        [(1, a, 4), (4, b, 4), (8, c, 5), (11, d, 5), (15, e, 6), (18, f, 6)])
        data += segment(5, 0, 3) + segment(6, 7, 10) + segment(7, 14, 17, 0)
        self.assertEqual(read_spatial_lines(data, 0, len(data), tags), [(4, a, b), (5, c, d)])
        # A conflicting duplicate id cannot be used to establish the mapping.
        broken = data + point(4, (.07, .08, .09), curve_id=99)
        self.assertEqual(read_spatial_lines(broken, 0, len(broken), tags), [])

    def test_id_mapping_keeps_uncontradicted_positional_evidence(self):
        pts = [(i * .001, i * .002, i * .003) for i in range(1, 7)]
        data = b"".join(point(pid, xyz, curve_id=cid) for pid, xyz, cid in
                        zip((30, 31, 1, 4, 8, 11), pts, (4, 4, 5, 5, 6, 6)))
        data += segment(5, 0, 1) + segment(6, 0, 3) + segment(7, 7, 10)
        self.assertEqual(read_spatial_lines(data, 0, len(data), {0x8010: "sgLineHandle"}),
                         [(4, pts[0], pts[1]), (5, pts[2], pts[3]), (6, pts[4], pts[5])])

    def test_malformed_unrelated_point_does_not_discard_verified_line(self):
        a, b = (0., 0., .01), (.01, 0., .02)
        broken = bytearray(point(5, (.03, .02, .01)))
        broken[98:102] = bytes(4)  # malformed handle payload in the unrelated point
        data = point(1, a) + point(2, b) + segment(3, 0, 1) + broken
        self.assertEqual(read_spatial_lines(data, 0, len(data), {0x8010: 'sgLineHandle'}), [(4, a, b)])

    def test_damaged_point_naming_a_line_keeps_that_line_unresolved(self):
        a, b = (0., 0., .01), (.01, 0., .02)
        broken = bytearray(point(5, (.03, .02, .01)))
        struct.pack_into('<HH', broken, 108, 0x8010, 4)
        broken[112:116] = bytes(4)
        data = point(1, a) + point(2, b) + segment(3, 0, 1) + broken
        self.assertEqual(read_spatial_lines(data, 0, len(data), {0x8010: 'sgLineHandle'}), [])


if __name__ == "__main__":
    unittest.main()
