"""End references are projected in model space and checked as normal rebuilds."""
import struct
import unittest

from sw2sc import archive
from sw2sc.endrefs import (curved_face_points, read_end_face, read_end_points, read_end_reference,
                           settle_end_points, target_spans)
from sw2sc.features import Feature, Sketch


XY = ((1., 0., 0.), (0., 1., 0.), (0., 0., 1.))
XZ = ((1., 0., 0.), (0., 0., -1.), (0., 1., 0.))


def sketch_feature(name, fid, axes, origin, points=None):
    s = Sketch(name, 0)
    s.add_plane((axes, origin), "test")
    s.points = points or {}
    f = Feature("sketch", name, 0, "test", sketch=s)
    f.fid = fid
    return f


def end_at_points(points, one_way, older=False):
    """An end spec that names sketch points, and its records: `points` is (sketch, point, place)."""
    b = bytearray(b"\xff" * 40)
    struct.pack_into("<HHIIIII", b, 12, 0, one_way, 0, 0, 0, 3, 0 if one_way else 3)
    for sketch, point, place in points:
        b += struct.pack("<IIHHiIIII", sketch, 77, 0x8abc, 5, -1, 0, point, 1, 0)
        b += b"\xff" * (40 if older else 52) + struct.pack("<3d", *place) + b"\xff" * 30
    return bytes(b), [archive.Record(0, 0, "feature", False), archive.Record(10, 1, "moEndSpec_c", False)]


class EndReferenceTests(unittest.TestCase):
    def test_selected_face_uses_first_surface_and_checks_source(self):
        records = [archive.Record(offset, offset, cls, False) for offset, cls in (
            (2, "moSingleFaceRef_w"), (100, "moEndSpec_c"), (114, "pre43"),
            (184, "moFaceRef_c"), (186, "moFromSktEnt3IntSurfIdRep_c"), (190, "moFR_c"),
            (214, "moEndFace3IntSurfIdRep_c"), (218, "moFR_c"))]
        b = bytearray(256)
        signature = bytes([0x12, 0x81, 0x34, 0x82, 2, 0])
        b[4:10] = b[112:118] = signature
        struct.pack_into("<II", b, 123, 9, 9)
        b[192:194] = bytes([0x27, 0x01])
        struct.pack_into("<I", b, 194, 42)
        struct.pack_into("<II", b, 202, 6, 0xffffffff)
        source = Feature("cut", "source", 0, "test", fid=42)
        self.assertEqual(read_end_face(b, records, 0, 256, [source]), ("side", 42, 6))
        self.assertIsNone(read_end_face(b, records, 0, 256, []))
        self.assertIsNone(read_end_face(b, records, 0, 190, [source]))
        records[4].cls = "moEndFace3IntSurfIdRep_c"
        self.assertIsNone(read_end_face(b, records, 0, 256, [source]))
        struct.pack_into("<II", b, 202, 1, 0)
        self.assertEqual(read_end_face(b, records, 0, 256, [source]), ("end", 42, 1))
        b[127] = 8
        self.assertIsNone(read_end_face(b, records, 0, 256, [source]))

    def test_surface_offset_is_written_as_an_editable_offset(self):
        from sw2sc import design
        sk = Sketch("S", 0)
        sk.points[1] = (0., 0.)
        sk.circles = [(1, .01)]
        sk.add_plane((XY, (0., 0., 0.)), "test")
        profile = Feature("sketch", "S", 0, "test", sketch=sk)
        boss = Feature("boss", "B", 1, "test", profile="S", end_type=5, depth_mm=2.)
        d = design.design("test", [profile, boss], {}, fillets={"to:B": [0, 0, 10], "tooffset:B": -2.})
        extent = d["features"][-1]["extent"]
        self.assertEqual(extent["to_offset"], "B_D1")
        self.assertEqual(next(p["expr"] for p in d["params"] if p["name"] == "B_D1"), "-2.0")

    def test_curved_surface_picks_are_bounded_and_only_for_surface_ends(self):
        f = Feature("cut", "cut", 0, "test", end_type=4)
        faces = [{"surface_type": "plane", "point": [0, 0, 0]},
                 {"surface_type": "spline", "point": [1, 0, 0]},
                 {"surface_type": "cylinder", "point": [float("nan"), 0, 0]},
                 {"surface_type": "cylinder", "point": [1, 0, 0]},
                 {"surface_type": "cone", "point": [1, 0, 0]}]
        faces += [{"surface_type": "torus", "point": [i, 2, 3]} for i in range(12)]
        self.assertEqual(curved_face_points(f, faces)[0], (1, 0, 0))
        self.assertEqual(len(curved_face_points(f, faces)), 8)
        f.end_type = 2
        self.assertEqual(curved_face_points(f, faces), [])

    def test_point_is_projected_from_its_own_sketch(self):
        source = sketch_feature("reference", 12, XY, (0., 0., 0.), {7: (0., .03)})
        profile = sketch_feature("profile", 20, XZ, (0., .01, 0.))
        boss = Feature("boss", "boss", 0, "test", profile="profile", end_type=3, end_point=(12, 7))
        self.assertAlmostEqual(target_spans(boss, [source, profile, boss], {})[0][1], 20.)
        boss.end_point = (12, 8)
        self.assertEqual(target_spans(boss, [source, profile, boss], {}), [])

    def test_parallel_plane_and_offset(self):
        profile = sketch_feature("profile", 20, XZ, (0., .01, 0.))
        # Translation expressed in the reference plane's own axes.
        axes = ((1., 0., 0.), (0., 0., 1.), (0., -1., 0.))
        boss = Feature("boss", "boss", 0, "test", profile="profile", end_type=5,
                       depth_mm=5., end_plane=(axes, (0., 0., -.035)))
        spans = target_spans(boss, [profile, boss], {})
        self.assertTrue(any(d == "positive" and abs(s - 20.) < 1e-8 for d, s in spans))
        self.assertTrue(any(d == "positive" and abs(s - 30.) < 1e-8 for d, s in spans))
        boss.end_plane = (XY, (0., 0., .035))
        self.assertEqual(target_spans(boss, [profile, boss], {}), [])

    def test_point_handle_requires_matching_local_ids(self):
        b = bytearray(260)
        records = [archive.Record(0, 0, "feature", False),
                   archive.Record(10, 1, "moEndSpec_c", False),
                   archive.Record(20, 2, "moPointRef_w", False),
                   archive.Record(30, 3, "moCompSketchEntHandle_c", False),
                   archive.Record(120, 4, "sgPointHandle", False)]
        struct.pack_into("<H", b, 34, 2)
        struct.pack_into("<I", b, 32 + 81, 12)
        b[122:128] = bytes.fromhex("00 00 ff ff ff ff")
        struct.pack_into("<II", b, 132, 7, 7)
        self.assertEqual(read_end_reference(b, records, 0, len(b), {}), (None, (12, 7)))
        struct.pack_into("<I", b, 136, 8)
        self.assertEqual(read_end_reference(b, records, 0, len(b), {}), (None, None))

    def test_points_named_by_an_end_spec_are_read_with_their_places(self):
        up, down = (0., .004, .01), (0., -.004, -.02)
        for older in (False, True):
            b, records = end_at_points([(12, 7, up), (12, 9, down)], 0, older)
            self.assertEqual(read_end_points(b, records, 0, len(b), {12}), [up, down])
            # a handle of something that isn't one of the part's sketches
            self.assertEqual(read_end_points(b, records, 0, len(b), {13}), [])
        b, records = end_at_points([(12, 7, up)], 1)
        self.assertEqual(read_end_points(b, records, 0, len(b), {12}), [up])
        # both directions end at a point, and only one was read
        b, records = end_at_points([(12, 7, up)], 0)
        self.assertEqual(read_end_points(b, records, 0, len(b), {12}), [])
        # no place, and a record cut short
        b, records = end_at_points([(12, 7, (float("nan"), 0., 0.))], 1)
        self.assertEqual(read_end_points(b, records, 0, len(b), {12}), [])
        self.assertEqual(read_end_points(b[:30], records, 0, 30, {12}), [])

    def test_points_on_both_sides_are_two_depths(self):
        profile = sketch_feature("profile", 20, XY, (0., 0., 0.))
        boss = Feature("boss", "boss", 0, "test", profile="profile", end_type=3)
        boss.end_points = [(0., .03, -.01), (0., 0., .004)]
        settle_end_points([profile, boss])
        self.assertTrue(boss.both_ways)
        self.assertEqual([(n, s, round(d, 9)) for n, s, d in boss.depth_sides_mm], [("D1", -1, 10.), ("D2", 1, 4.)])
        self.assertAlmostEqual(boss.depth_mm, 10.)

    def test_one_point_gives_the_depth_and_side(self):
        profile = sketch_feature("profile", 20, XY, (0., 0., .002))
        boss = Feature("boss", "boss", 0, "test", profile="profile", end_type=3)
        boss.end_points = [(.5, .03, -.01)]
        settle_end_points([profile, boss])
        self.assertFalse(boss.both_ways)
        [(side, span)] = target_spans(boss, [profile, boss], {})
        self.assertEqual(side, "negative")
        self.assertAlmostEqual(span, 12.)


if __name__ == "__main__":
    unittest.main()
