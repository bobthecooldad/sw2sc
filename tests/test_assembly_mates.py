"""Synthetic assembly mate and component-pattern checks."""
import math
import struct
import unittest
from unittest.mock import patch

from sw2sc import assembly_mates as joints, assembly_patterns as patterns, mates
from sw2sc.assembly_eval import same_placements
from sw2sc.assembly_math import IDENTITY, compose, local, occurrence_for, world


def transform(x=0., y=0., z=0., angle=0.):
    c, s = math.cos(angle), math.sin(angle)
    return [[c, s, 0., 0.], [-s, c, 0., 0.], [0., 0., 1., 0.], [x, y, z, 1.]]


def occurrence(i, t, parent=0, cid=20):
    return dict(id=i, component=cid, parent=parent, name=f"part:{i}", transform=t, grounded=True)


def entity(part, p=(0., 0., 0.), d=(0., 0., 1.), kind="plane", face=None, radius=None):
    return mates.Entity(kind, part, face, p, d, radius)


def mate(kind, ents, value=None, instances=()):
    return mates.Mate(kind, "Joint", ents, [], list(instances), value)


def design(occs):
    return dict(format="solidcraft/28", next_id=100, occurrences=occs, features=[], params=[])


def keyword(kind="Local Linear Pattern", **dims):
    dims = "".join(f'<Dimension Name="{k}">{v}</Dimension>' for k, v in dims.items())
    return f'<root><Feature Name="Pattern" Type="{kind}">{dims}</Feature></root>'


class LegacyPlaneTests(unittest.TestCase):
    def test_circular_edge_references_must_share_an_external_object(self):
        from types import SimpleNamespace
        def ref(key):
            return struct.pack("<Hdd5HIII", 0x8001, 1e100, 1e100, 0, 0x8002, 0, 0x8003, 42, *key)
        stream = bytearray(b"\0\0")
        edge = len(stream)
        stream.extend(ref((17, 12345, 6)))
        second = len(stream)
        stream.extend(struct.pack("<4HIII", 0x8002, 0, 0x8003, 42, 17, 12345, 7))
        cylinder = len(stream)
        stream.extend(b"\0\0")
        face = len(stream)
        stream.extend(ref((19, 12346, 1)))
        def record(offset, cls):
            return SimpleNamespace(offset=offset, cls=cls, new_class=False)
        recs = [record(0, "moCircleRef_w"), record(edge, "moEdgeRef_c"),
                record(cylinder, "moCylinderRef_w"), record(face, "moFaceRef_c")]
        self.assertEqual(mates._legacy_circle_cylinder(stream, recs, 0, len(stream)),
                         (((17, 12345, 6), (17, 12345, 7)), (19, 12346, 1)))
        stream[second+6] = 43
        self.assertIsNone(mates._legacy_circle_cylinder(stream, recs, 0, len(stream)))

    def test_circular_edges_require_equal_radii_and_axes(self):
        a = ((1., 2., 3.), (0., 0., 1.), 4.)
        self.assertTrue(joints._coaxial(a, ((1., 2., 12.), (0., 0., -1.), 4.)))
        self.assertFalse(joints._coaxial(a, ((1.1, 2., 12.), (0., 0., 1.), 4.)))
        self.assertFalse(joints._coaxial(a, ((1., 2., 12.), (0., 0., 1.), 4.1)))
        self.assertFalse(joints._coaxial(a, ((1., 2., 12.), (0., 1., 0.), 4.)))

    def test_face_identity_precedes_neighbors(self):
        from types import SimpleNamespace
        stream = struct.pack("<HddHHHHHIII", 0x8001, 1e100, 1e100, 0, 0x8002, 0, 0x8003, 42, 17, 12345, 6)
        stream += struct.pack("<HHIII", 0x8004, 43, 18, 12345, 7)
        rec = SimpleNamespace(offset=0, new_class=False)
        self.assertEqual(mates._legacy_face(stream, rec), (17, 12345, 6))
        self.assertIsNone(mates._legacy_face(stream[:8], rec))

    def test_recovery_rejects_ambiguous_owners_and_timeout(self):
        a, b = (1, 10, 0), (2, 20, 0)
        saved = mates.Mate("Coincident", "Joint", legacy_planes=[a, b])
        saved.legacy_owners = {a: r"c:\a.sldprt", b: r"c:\b.sldprt"}
        occs = [occurrence(1, transform(), cid=11), occurrence(2, transform(), cid=12)]
        files = {11: ("a", "a"), 12: ("b", "b")}
        paths = {11: r"C:\a.sldprt", 12: r"C:\b.sldprt"}
        plane = ((0., 0., 0.), (0., 0., 1.))
        with patch("sw2sc.swfile.SwFile"), patch.object(joints, "_saved_planes", side_effect=[({a: [plane]}, set()), ({b: [plane]}, set())]):
            joints._recover_legacy_planes([saved], occs, files, lambda: False, paths)
        self.assertEqual(len(saved.entities), 2)
        saved.entities = []
        with patch("sw2sc.swfile.SwFile"), patch.object(joints, "_saved_planes", return_value=({a: [plane], b: [plane]}, set())):
            joints._recover_legacy_planes([saved], occs, files, lambda: False, paths)
        self.assertFalse(saved.entities)
        with patch("sw2sc.swfile.SwFile") as open_part:
            joints._recover_legacy_planes([saved], occs, files, lambda: True, paths)
            open_part.assert_not_called()

    def test_recovery_rejects_colliding_face_even_when_only_one_matches(self):
        a, b = (1, 10, 0), (2, 20, 0)
        plane = ((0., 0., 0.), (0., 0., 1.))
        other = ((0., 0., 0.), (1., 0., 0.))
        saved = mates.Mate("Coincident", "Joint", legacy_planes=[a, b])
        saved.legacy_owners = {a: r"c:\a.sldprt", b: r"c:\b.sldprt"}
        occs = [occurrence(1, transform(), cid=11), occurrence(2, transform(), cid=12)]
        files = {11: ("a", "a"), 12: ("b", "b")}
        with patch("sw2sc.swfile.SwFile"), patch.object(joints, "_saved_planes", side_effect=[
                ({a: [plane, other]}, {a}), ({b: [plane]}, set())]):
            joints._recover_legacy_planes([saved], occs, files, lambda: False,
                                         {11: r"C:\a.sldprt", 12: r"C:\b.sldprt"})
        self.assertFalse(saved.entities)

    def test_missing_owner_cannot_bind_to_a_copy_with_the_same_face_key(self):
        a, b = (1, 10, 0), (2, 20, 0)
        saved = mates.Mate("Coincident", "Joint", legacy_planes=[a, b],
                           legacy_owners={a: r"c:\source.sldprt", b: r"c:\other.sldprt"})
        occs = [occurrence(1, transform(), cid=11), occurrence(2, transform(), cid=12)]
        files = {11: ("copy", "copy"), 12: ("other", "other")}
        paths = {11: r"C:\copy.sldprt", 12: r"C:\other.sldprt"}
        with patch("sw2sc.swfile.SwFile"), patch.object(mates, "provenance_alias", return_value=None):
            joints._recover_legacy_planes([saved], occs, files, lambda: False, paths)
        self.assertFalse(saved.entities)
        self.assertIn("absent", saved.legacy_owner_error)

    def test_external_objects_require_complete_ordered_class_and_id_evidence(self):
        from types import SimpleNamespace
        def txt(s):
            return b"\xff\xfe\xff" + bytes([len(s)]) + s.encode("utf-16le")
        def cls(s):
            return b"\xff\xff\x01\x00" + struct.pack("<H", len(s)) + s.encode()
        def ref(i):
            return struct.pack("<HHIIII", 0x8005, i, 1, 10, 0, 0)
        b = cls("moFR_c")
        first = len(b)
        b += cls("moExtObject_c") + b"\x0e\x80" + txt(r"C:\source.sldprt") + txt("source") + txt("Default")
        b += ref(8)
        second = len(b)
        b += b"\x07\x80\x0e\x80" + txt(r"C:\copy.sldprt") + txt("copy") + txt("Default")
        b += ref(9)
        def rec(off, name, new, num):
            return SimpleNamespace(offset=off, cls=name, new_class=new, number=num)
        records = [rec(0, "moFR_c", True, 6), rec(first, "moExtObject_c", True, 8),
                   rec(second, "moExtObject_c", False, 999)]
        direct, reused = mates._legacy_external_objects(b, records)
        self.assertEqual(direct[first], r"c:\source.sldprt")
        self.assertEqual(reused, {8: (first, r"c:\source.sldprt"), 9: (second, r"c:\copy.sldprt")})
        self.assertFalse(mates._legacy_external_objects(b, records[:-1])[1])
        self.assertFalse(mates._legacy_external_objects(b + b"\x07\x80", records)[1])
        self.assertFalse(mates._legacy_external_objects(b + ref(10), records)[1])
        early = bytearray(b)
        struct.pack_into("<H", early, second-20+2, 9)
        self.assertFalse(mates._legacy_external_objects(early, records)[1])

    def test_provenance_requires_matching_headers_history_and_current_path(self):
        from types import SimpleNamespace
        def txt(s):
            return b"\xff\xfe\xff" + bytes([len(s)]) + s.encode("utf-16le")
        old, current = r"C:\old.sldprt", r"C:\new.sldprt"
        header = txt(old) + txt("old")
        bio = txt(old) + txt(old) + txt(current)
        def part(h=header, h2=header, history=bio):
            return SimpleNamespace(streams={"Contents/Config-0-ModelHeader": h, "Header2": h2,
                                            "_MO_VERSION_11000/Biography": history})
        self.assertEqual(mates.provenance_alias(part(), current), r"c:\old.sldprt")
        self.assertIsNone(mates.provenance_alias(part(h2=txt(current)), current))
        self.assertIsNone(mates.provenance_alias(part(history=txt(old) + txt(old) + txt(r"C:\other.sldprt")), current))
        self.assertIsNone(mates.provenance_alias(part(history=txt(old) + txt(r"C:\other.sldprt") + txt(current)), current))
        self.assertIsNone(mates.provenance_alias(part(h=txt(old) + txt("wrong"), h2=txt(old) + txt("wrong")), current))

    def test_duplicate_provenance_aliases_are_rejected(self):
        a, b = (1, 10, 0), (2, 20, 0)
        saved = mates.Mate("Coincident", "Joint", legacy_planes=[a, b],
                           legacy_owners={a: r"c:\source.sldprt", b: r"c:\other.sldprt"})
        occs = [occurrence(i, transform(), cid=10+i) for i in range(1, 4)]
        files = {11: ("one", "one"), 12: ("two", "two"), 13: ("other", "other")}
        paths = {11: r"c:\one.sldprt", 12: r"c:\two.sldprt", 13: r"c:\other.sldprt"}
        with patch("sw2sc.swfile.SwFile"), patch.object(mates, "provenance_alias", return_value=r"c:\source.sldprt"):
            joints._recover_legacy_planes([saved], occs, files, lambda: False, paths)
        self.assertFalse(saved.entities)
        self.assertIn("multiple", saved.legacy_owner_error)

    def test_face_identity_collision_includes_nonplanar_faces(self):
        from types import SimpleNamespace
        from sw2sc import geometry, parasolid
        def node(name, **fields):
            return SimpleNamespace(name=name, f=fields)
        key = (1, 10, 0)
        faces = [node("FACE", surface=3, attributes_groups=5), node("FACE", surface=4, attributes_groups=6)]
        nodes = {3: node("PLANE", pvec=(0., 0., 0.), normal=(0., 0., 1.)),
                 4: node("CYLINDER"), 5: node("ATTRIBUTE", definition=7, fields=[9]),
                 6: node("ATTRIBUTE", definition=7, fields=[9]),
                 7: node("ATTRIBUTE_DEF", identifier=8), 8: node("STRING", string="FACE_ID_2001"),
                 9: node("INT_VALUES", values=[40, 1, 10, 0, 0])}
        part = SimpleNamespace(nodes=nodes, of_type=lambda _: faces)
        data = struct.pack(">II", *key[:2])
        with patch.object(geometry, "parasolid_sources", return_value=[("", data)]), patch.object(parasolid, "read", return_value=part):
            planes, ambiguous = joints._saved_planes(None, {key}, lambda: False)
        self.assertEqual(len(planes[key]), 1)
        self.assertEqual(ambiguous, {key})


class Check:
    def __init__(self, reject=None):
        self.reject = reject or (lambda d: False)

    def evaluate(self, d):
        x = 1. if self.reject(d) else 0.
        return dict(errors=[], lo=[x, 0., 0.], hi=[1., 1., 1.], com=[x, 0., 0.],
                    coms=[[x, 0., 0.]], boxes=[[x, 0., 0., 1., 1., 1.]])

    def faces(self, d):
        return []

    def geometry(self, d, kind):
        return []


class MateTests(unittest.TestCase):
    def setUp(self):
        self.occs = [occurrence(1, transform()), occurrence(2, transform())]
        self.a = entity("part-1@root")
        self.b = entity("part-2@root", d=(0., 0., -1.))

    def test_frame_roundtrip_and_nested_resolution(self):
        a, b = transform(2, 3, 4, .6), transform(5, 6, 7, -.2)
        p = (1., 2., 3.)
        for x, y in zip(world(compose(a, b), p, True), world(a, world(b, p, True), True)):
            self.assertAlmostEqual(x, y)
        for x, y in zip(local(a, world(a, p, True), True), p):
            self.assertAlmostEqual(x, y)
        nested = [occurrence(1, a, cid=20), occurrence(2, b, parent=20, cid=30)]
        self.assertEqual([o["id"] for o in occurrence_for(nested, "part-1@root/part-2@sub")], [1, 2])
        self.assertIsNone(occurrence_for(nested, "part-bad@root"))

    def test_supported_joint_kinds_and_rejected_unsolved_sides(self):
        for kind, expected in (("Coincident", "planar"), ("Parallel", "parallel"), ("Distance", "planar")):
            result, why = joints.make_joint(mate(kind, [self.a, self.b], 0.), self.occs, 100, lambda _: [], lambda _: [])
            self.assertIsNone(why)
            self.assertEqual(result[0]["kind"], expected)
        bad = entity("part-2@root", p=(0., 0., 3.))
        result, why = joints.make_joint(mate("Coincident", [self.a, bad]), self.occs, 100, lambda _: [], lambda _: [])
        self.assertIsNone(result)
        self.assertTrue(why)
        axis_a = entity("part-1@root", kind="cylinder", radius=2.)
        axis_b = entity("part-2@root", kind="cylinder", radius=3.)
        result, _ = joints.make_joint(mate("Concentric", [axis_a, axis_b]), self.occs, 100, lambda _: [], lambda _: [])
        self.assertEqual(result[0]["kind"], "cylindrical")
        result, _ = joints.make_joint(mate("Lock", [], instances=["part-1@root", "part-2@root"]),
                                      self.occs, 100, lambda _: [], lambda _: [])
        self.assertEqual(result[0]["kind"], "rigid")

    def test_slot_and_axis_plane(self):
        pin = entity("part-2@root", kind="cylinder", radius=2.)
        wall = entity("part-1@root", d=(1., 0., 0.))
        for kind, expected in (("Slot", "pin_slot"), ("Coincident", "line_on_plane")):
            result, why = joints.make_joint(mate(kind, [pin, wall]), self.occs, 100, lambda _: [], lambda _: [])
            self.assertIsNone(why)
            self.assertEqual(result[0]["kind"], expected)
        result, _ = joints.make_joint(mate("Slot", [pin, self.a]), self.occs, 100, lambda _: [], lambda _: [])
        self.assertIsNone(result)

    def test_checked_joints_do_not_move_parts(self):
        d = design(self.occs)
        m = mate("Coincident", [self.a, self.b])
        count, _ = joints.add_joints([m], d, Check())
        self.assertEqual(count, 1)
        self.assertEqual([o["grounded"] for o in d["occurrences"]], [True, False])
        self.assertEqual(d["assembly"]["joints"][0]["kind"], "planar")
        d = design(self.occs)
        count, skipped = joints.add_joints([m], d, Check(lambda x: bool((x.get("assembly") or {}).get("joints"))))
        self.assertEqual(count, 0)
        self.assertEqual(len(skipped), 1)
        self.assertNotIn("assembly", d)

    def test_outer_boundary_centre_ignores_holes(self):
        face = dict(name="face", plane_normal=[0., 0., 1.], centroid=[2., 2., 0.])
        def edge(a, b):
            return dict(name="face|other", start=a, end=b, mid=[(x+y)/2 for x, y in zip(a, b)])
        outer = [[0, 0, 0], [6, 0, 0], [6, 4, 0], [0, 4, 0]]
        inner = [[1, 1, 0], [2, 1, 0], [2, 2, 0], [1, 2, 0]]
        edges = [edge(p, ring[(i+1) % 4]) for ring in (outer, inner) for i, p in enumerate(ring)]
        for a, b in zip(joints.outer_centre(face, edges), (3., 2., 0.)):
            self.assertAlmostEqual(a, b)

    def test_stream_text_and_class_mapping(self):
        def txt(s):
            return b"\xff\xfe\xff" + bytes([len(s)]) + s.encode("utf-16le")
        def cls(s):
            return b"\xff\xff\x01\x00" + struct.pack("<H", len(s)) + s.encode("ascii")
        stream = cls("moMateCoincident") + b"\x01\x80" + txt("Coincident1")
        stream += txt("part-1@root") + txt("moFromSktEntSurfIdRep_c")
        stream += cls("moAbsoluteRefPlnData_c") + struct.pack("<6d", 0., 0., .02, 0., 0., 1.)
        result = mates.read_stream(stream)
        self.assertEqual(len(result), 1)
        self.assertEqual(result[0].kind, "Coincident")
        self.assertEqual(result[0].entities[0].point, (0., 0., 20.))
        self.assertEqual(result[0].entities[0].component, "part-1@root")


class PatternTests(unittest.TestCase):
    def test_linear_grid_and_rejection(self):
        occs = [occurrence(i+1, transform(x=10*(i % 3), y=20*(i//3))) for i in range(6)]
        xml = keyword(D1=3, D2=2, D3=10, D4=20)
        d = design(occs)
        taken, skipped = patterns.add_patterns(xml, [], d, Check())
        self.assertEqual(taken, ["Pattern"])
        self.assertFalse(skipped)
        self.assertEqual(d["features"][0]["pattern"]["count2"], "Pattern_D2")
        self.assertEqual(sum(not o["grounded"] for o in d["occurrences"]), 5)
        d = design(occs)
        taken, skipped = patterns.add_patterns(xml, [], d, Check(lambda x: any(f["type"] == "pattern" for f in x["features"])))
        self.assertFalse(taken)
        self.assertEqual(len(skipped), 1)
        self.assertTrue(all(o["grounded"] for o in d["occurrences"]))

    def test_circular_and_no_false_pattern_for_wrong_rotation(self):
        occs = [occurrence(i+1, transform(10*math.cos(i*math.pi/2), 10*math.sin(i*math.pi/2), angle=i*math.pi/2))
                for i in range(4)]
        d = design(occs)
        taken, _ = patterns.add_patterns(keyword("Local Circular Pattern", D1=4, D2=90), [], d, Check())
        self.assertEqual(taken, ["Pattern"])
        self.assertEqual(d["features"][0]["pattern"]["type"], "circular")
        occs[2]["transform"] = transform(-10, 0)
        self.assertIsNone(patterns.find_ring(occs, 4, 90, lambda _: True, lambda _: True))

    def test_missing_measurement_and_excessive_count_are_rejected(self):
        self.assertFalse(same_placements(None, None))
        self.assertIsNone(patterns.find_grid([], 1001, 1, 1, 0, lambda _: True, lambda _: True))
        self.assertIsNone(patterns.find_ring([], 2, 180, lambda _: True, lambda _: True))


if __name__ == "__main__":
    unittest.main()
