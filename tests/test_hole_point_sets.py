import math
import struct
import types
import unittest

from sw2sc import design, features
from sw2sc.features import Feature, Sketch
from sw2sc.planes import _plane_inside
from sw2sc.spatial import SpatialPoint, SpatialSketch
from sw2sc.sketchread import _entities, _read_sketch_once
from sw2sc.verify import _hole_point_sets


class HolePointSets(unittest.TestCase):
    def test_recorded_points_can_exclude_an_unflagged_origin(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (-1., -1.), 2: (-1., 1.), 3: (1., 1.), 4: (1., -1.), 5: (0., 0.)})
        sk.point_flags.update({1: 4, 2: 3, 3: 2, 4: 3})
        sets = _hole_point_sets(sk)
        self.assertIn(frozenset({1, 2, 3, 4, 5}), sets)
        self.assertIn(frozenset({1, 2, 3, 4}), sets)
        self.assertEqual(sets[0], frozenset({1, 2, 3, 4}))
        self.assertIn(frozenset({3}), sets)

    def test_a_single_origin_remains_a_candidate(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (0., 0.)})
        sk.point_flags.update({1: 3})
        self.assertEqual(_hole_point_sets(sk), [frozenset({1})])

    def test_duplicate_positions_and_empty_sets_are_removed(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (0., 0.), 2: (0., 0.), 3: (1., 0.)})
        sk.point_flags.update({1: 2, 2: 2, 3: 2})
        self.assertEqual(_hole_point_sets(sk), [frozenset({1, 3})])

    def test_points_the_record_marks_as_placed_come_first(self):
        sk = Sketch('placement', 0)
        sk.points.update({1: (0., 0.), 2: (1., 0.), 3: (1., 0.), 4: (2., 0.)})
        sk.point_flags.update({1: 0, 2: 0, 3: 0, 4: 2})
        sk.placed_points = [1, 3]
        sets = _hole_point_sets(sk)
        self.assertEqual(sets[0], frozenset({1, 3}))
        self.assertIn(frozenset({4}), sets)


def point_record(pid, x, y, kind, state):
    head = bytearray(b"\xff\xff\x1f\x00\x01" + b"\xff" * 8 + bytes(41))
    head[37] = state
    return struct.pack("<I", pid) + bytes(head) + b"\xf0\x3f" + bytes(8) + b"\x1e\x00" + \
        struct.pack("<2d2H", x, y, kind, 0) + bytes(48)


class PlacedPoints(unittest.TestCase):
    def test_only_free_points_of_the_sketch_itself_are_placed(self):
        b = b"".join(point_record(*r) for r in ((1, .01, .02, 1, 4), (2, .03, .02, 1, 5), (3, .05, .02, 8, 4), (4, .07, .02, 1, 4)))
        sk = Sketch("placement", 0)
        _read_sketch_once(b, {}, sk, 0, len(b))
        self.assertEqual(sorted(sk.points), [1, 2, 3, 4])
        self.assertEqual(sk.placed_points, [1, 4])

    def test_a_point_with_another_mark_keeps_its_place_in_the_list(self):
        def record(own, body):
            return (struct.pack("<I", own) + b"\xff\xff\x1f\x00\x03" + b"\xff" * 8 + b"\x00\x00\x80\xbf" + bytes(16) + b"\x80\xbf" +
                    bytes(22) + b"\xf0\x3f" + bytes(8) + body + bytes(48))
        marks = (0x1E, 0x12, 0x0E, 0x1A, 0x16, 0x0A)
        b = b"".join(record(n + 1, struct.pack("<Hdd", mark, 0.01 * n, 0.02)) for n, mark in enumerate(marks))
        # curves from the 19th and the 15th point stay curves; so does an end that no point mark is
        for own, a, way in ((1, 0x12, 1.0), (2, 0x0E, -1.0), (3, 0x11, 1.0)):
            b += record(own, struct.pack("<4Hd", a, 3, 1, 0, way))
        ents = _entities(b, 0, len(b))
        self.assertEqual([x[1:] for x in ents if x[0] == "P"], [(n + 1, 0.01 * n, 0.02, True) for n in range(6)])
        self.assertEqual([x[2:4] for x in ents if x[0] == "S"], [(0x12, 3), (0x0E, 3), (0x11, 3)])

    def test_a_curve_from_the_31st_point_is_no_second_record_of_the_point_with_its_number(self):
        def record(id_, body):
            return (struct.pack("<I", id_) + b"\xff\xff\x1f\x00\x01" + b"\xff" * 8 + b"\x00\x00\x80\xbf" + bytes(16)
                    + b"\x80\xbf" + bytes(22) + b"\xf0\x3f" + bytes(8) + body + bytes(48))
        # points whose y or x is 1 or 0 stay points
        points = {16: (-.0254, .0225), 17: (1., 1.), 18: (0., 1.), 19: (0., 0.)}
        b = b"".join(record(k, b"\x1e\x00" + struct.pack("<2d", *p)) for k, p in points.items())
        for id_, flag, way in ((16, 1, -1.), (17, 0, 1.)):
            b += record(id_, struct.pack("<4Hd", 30, 6, flag, 0, way))
        sk = Sketch("Sketch1", 0)
        _read_sketch_once(b, {}, sk, 0, len(b))
        self.assertEqual({k: sk.points[k] for k in points}, points)
        self.assertEqual([x[1:5] for x in _entities(b, 0, len(b)) if x[0] == "S"], [(16, 30, 6, 1), (17, 30, 6, 0)])


class PlacementPlane(unittest.TestCase):
    def test_the_sketchs_own_reference_is_the_last(self):
        def reference(fid):
            return b"\x01\x80\x02\x80\x02\x00" + bytes(41) + struct.pack("<I", fid) + bytes(300)
        b = reference(73) + reference(74)
        axes = ((1., 0., 0.), (0., 1., 0.), (0., 0., 1.))
        ids = {73: (axes, (0., 0., 0.)), 74: (axes, (0., 0., .1))}
        recs = [types.SimpleNamespace(offset=k, cls="moCompRefPlane_c", new_class=False) for k in (0, len(b) // 2)]
        self.assertEqual(_plane_inside(b, recs, 0, len(b), ids, {})[0], ids[73])
        self.assertEqual(_plane_inside(b, recs, 0, len(b), ids, {}, last=True)[0], ids[74])

    def test_a_recorded_transform_is_read_into_the_sketchs_own_axes(self):
        # turned about two axes, so rows and columns differ in every reading
        axes, t = ((0., 1., 0.), (0., 0., 1.), (1., 0., 0.)), (.01, .02, .03)
        sk, how = Sketch("placement", 0), "rotation in its plane reference"
        sk.add_plane((axes, t), how)
        features._rotation_planes(sk)
        n = len(sk.planes)
        confirmed = Sketch("placement", 0)
        confirmed.planes = [sk.planes[0], (*sk.planes[1][:2], how), *sk.planes[2:]]
        features._placement_rotation_first(sk)
        self.assertEqual((sk.planes[0][:2], len(sk.planes)), ((tuple(zip(*axes)), (-.02, -.03, -.01)), n))
        # each point's own coordinates come back through the recorded transform
        ((x, y, _n), o), (u, v) = sk.planes[0][:2], (.004, .005)
        w = [o[i] + u * x[i] + v * y[i] for i in range(3)]
        for col, move, want in zip(zip(*axes), t, (u, v, 0.)):
            self.assertAlmostEqual(sum(a * b for a, b in zip(col, w)) + move, want)
        # a frame a named plane settled, and one without a translation, stay first
        features._placement_rotation_first(confirmed)
        self.assertEqual(confirmed.planes[0][:2], (axes, t))
        plain = Sketch("placement", 0)
        plain.add_plane((axes, (0., 0., 0.)), how)
        features._rotation_planes(plain)
        features._placement_rotation_first(plain)
        self.assertEqual(plain.planes[0][:2], (axes, (0., 0., 0.)))

    def test_a_hole_numbered_as_a_cosmetic_thread_is_a_hole(self):
        from sw2sc.archive import Record

        def cls(new_class, following, kw):
            named = [(0, Record(0, 1, "moCosmeticThread_c", new_class), "Drill"), (1, Record(4, 2, following, False), "Place")]
            return features._holes_numbered_as_threads(named, kw)[0][1].cls
        kw = '<HoleWizard id="7" Name="Drill">'
        self.assertEqual(cls(False, features.SKETCH, kw), features.HOLE)
        self.assertEqual(cls(False, "mo3DProfileFeature_c", kw), features.HOLE)
        self.assertEqual(cls(True, features.SKETCH, kw), "moCosmeticThread_c")
        self.assertEqual(cls(False, "Fillet_c", kw), "moCosmeticThread_c")
        self.assertEqual(cls(False, features.SKETCH, ""), "moCosmeticThread_c")


class HoleWriting(unittest.TestCase):
    def hole(self, sizes, points, placed, through=False):
        sk = Sketch("placement", 0)
        sk.points.update(points)
        sk.placed_points = placed
        sk.add_plane((features.FRONT, (0., 0., 0.)), "synthetic")
        feats = [Feature("sketch", "placement", 0, "sketch", sketch=sk),
                 Feature("hole", "drill", 1, "hole", profile="placement", hole=sizes)]
        d = design.design("part", feats, {}, fillets={"hole:drill": (through, False), "holepts:drill": frozenset(placed)})
        return next(g for g in d["features"] if g["type"] == "hole")

    def test_blind_counterbores_and_countersinks_keep_their_drill_point(self):
        bore = {"diameter": 5., "depth": 20., "cb_diameter": 9., "cb_depth": 4., "tip_angle": 118.}
        sink = {"diameter": 5., "depth": 20., "cs_diameter": 9., "cs_angle": 90., "tip_angle": 118.}
        for sizes, kind in ((bore, "counterbore"), (sink, "countersink"), ({"diameter": 5., "depth": 20., "tip_angle": 118.}, "drilled")):
            g = self.hole(sizes, {2: (.01, 0.)}, [2])
            self.assertEqual((g["hole"]["type"], g["hole"]["tip_angle"]), (kind, "118.0 deg"))
        self.assertNotIn("tip_angle", self.hole(bore, {2: (.01, 0.)}, [2], through=True)["hole"])

    def test_a_hole_placed_at_the_origin_is_drilled_with_the_others(self):
        g = self.hole({"diameter": 5., "depth": 20.}, {1: (0., 0.), 2: (.01, 0.), 3: (.02, 0.)}, [1, 2])
        self.assertEqual(g["points"]["ids"], ["p2", "origin"])


class HoleWizardSlots(unittest.TestCase):
    def record(self, flag, length):
        return b"U" * 5 + b"\xff\xfe\xff\0" * 2 + struct.pack("<Id", flag, length)

    def test_the_record_says_whether_it_is_a_slot(self):
        self.assertEqual(features._slot_length(self.record(1, 0.13))[0], 0.13)
        # a round hole has a 0 there and an unused default length
        self.assertIsNone(features._slot_length(self.record(0, 0.01)))

    def slot(self, sk, **hole):
        sketch = Feature("sketch", sk.name, 0, "moProfileFeature_c", sketch=sk)
        f = Feature("hole", "Hole1", 1, "moHoleWzd_c", profile=sk.name)
        f.hole = {"diameter": 13.0, "depth": 6.0, **hole}
        features._slot_holes([sketch, f])
        return f

    def test_a_slot_is_centred_on_each_placed_point_along_its_drawn_length(self):
        for drawn_as_arc in (False, True):
            for length, after, half in ((20.0, [7.0], 3.5), (7.0, [7.0], 3.5)):
                sk = Sketch("S", 0)
                full = length / 2000
                sk.points.update({1: (0.0, 0.015), 2: (0.0, 0.015 - full), 3: (0.0, 0.015 + full), 4: (0.04, 0.0)})
                sk.placed_points[:] = [1, 4]
                if drawn_as_arc:
                    sk.arcs.append((2, 3, 1))
                else:
                    sk.lines.append((2, 3))
                f = self.slot(sk, slot_length=length, slot_after=after)
                self.assertEqual((f.kind, f.depth_mm, f.through_all, f.hole), ("cut", 6.0, False, {}))
                lines = [n for n in range(len(sk.lines)) if n not in sk.construction]
                arcs = [n for n in range(len(sk.arcs)) if n not in sk.arc_construction]
                self.assertEqual((len(lines), len(arcs)), (4, 4))
                got = [tuple(round(c * 1000, 6) for c in sk.points[sk.arcs[n][2]]) for n in arcs]
                # the first along its drawn length, the second (nothing drawn there) along x
                self.assertEqual(sorted(got), sorted([(0.0, 15 - half), (0.0, 15 + half), (40 - half, 0.0), (40 + half, 0.0)]))
                for n in arcs:
                    a, c, o = (sk.points[p] for p in sk.arcs[n])
                    self.assertAlmostEqual(math.dist(a, o), 0.0065)
                    self.assertAlmostEqual(math.dist(c, o), 0.0065)

    def test_a_slot_that_cannot_be_placed_is_not_written_as_a_round_hole(self):
        sk = Sketch("S", 0)
        sk.points[1] = (0.0, 0.0)
        f = self.slot(sk, slot_length=20.0, slot_after=[])
        self.assertEqual((f.kind, f.reason), ("tbd", "slot's place or direction not read"))
        self.assertEqual((sk.lines, sk.arcs), ([], []))

    def test_a_round_hole_stays_a_hole(self):
        sk = Sketch("S", 0)
        sk.points[1] = (0.0, 0.0)
        sk.placed_points.append(1)
        self.assertEqual(self.slot(sk).kind, "hole")

    def test_a_named_slot_without_a_length_uses_its_lone_centre_line(self):
        sk = Sketch("S", 0)
        sk.points.update({1: (0.0, 0.0), 2: (0.03, 0.0), 3: (0.03, 0.1), 8: (0.0, 0.11), 9: (0.0, 0.13)})
        sk.lines += [(8, 9), (1, 2), (2, 3)]
        sketch = Feature("sketch", "S", 0, "moProfileFeature_c", sketch=sk)
        f = Feature("hole", "Diameter Slot1", 1, "moHoleWzd_c", profile="S")
        f.hole = {"diameter": 8.5}
        features._slot_holes([sketch, f])
        self.assertEqual((f.kind, f.through_all, sk.construction), ("cut", True, {0, 1, 2}))
        self.assertEqual((len(sk.lines), [a[2] for a in sk.arcs]), (5, [9, 8]))


class HolesPlacedByTheirProfile(unittest.TestCase):
    """The hole's profile sketch: its origin where the first hole starts, its y axis along it."""
    AXES = ((0.0, 0.0, 1.0), (0.6, 0.8, 0.0), (-0.8, 0.6, 0.0))
    START = (0.03, 0.04, 0.01)

    def feats(self, points3d, how="plane of the feature using it: face the sketch is on"):
        prof = Sketch("P", 20)
        prof.points.update({1: (0.0, 0.0), 2: (0.0, 0.012), 3: (0.002, 0.01)})
        prof.lines += [(1, 2), (2, 3)]
        prof.add_plane((features.FRONT, (0.0, 0.0, 0.0)), "plane feature 2")
        prof.add_plane((self.AXES, self.START), how)
        out = [Feature("hole", "Hole1", 1, "moHoleWzd_c")]
        out[0].hole = {"diameter": 4.0}
        if points3d is not None:
            place = Feature("tbd", "S", 10, "mo3DProfileFeature_c")
            place.placed3d = SpatialSketch(points=[SpatialPoint(i, 1, False, p, []) for i, p in enumerate(points3d)])
            out.append(place)
        return out + [Feature("sketch", "P", 20, "moProfileFeature_c", sketch=prof)]

    def places(self, out):
        hole = next(f for f in out if f.cls == "moHoleWzd_c")
        sk = next(f.sketch for f in out if f.name == hole.profile)
        (x, y, n), o = sk.planes[0][:2]
        return n, [tuple(o[k] + u * x[k] + v * y[k] for k in range(3)) for u, v in (sk.points[p] for p in sk.placed_points)]

    def check(self, out, want):
        n, got = self.places(out)
        # the plane faces out of the material: the hole runs along the profile's y
        self.assertLess(math.dist(n, (-0.6, -0.8, 0.0)), 1e-12)
        self.assertEqual(len(got), len(want))
        for a, c in zip(got, want):
            self.assertLess(math.dist(a, c), 1e-12)

    def test_the_points_of_a_3d_sketch_square_to_the_profile(self):
        second = (0.03 + 0.8 * 0.01, 0.04 - 0.6 * 0.01, 0.02)
        for points in ([self.START], [self.START, second]):
            self.check(features._place_holes(self.feats(points)), points)

    def test_a_lost_dimension_is_named_but_does_not_stop_the_part(self):
        out = self.feats([self.START])
        out[1].placed3d.unread = ["D2"]
        sk = features._place_holes(out)[0].sketch
        self.assertEqual(sk.problems, [])
        self.assertIn("D2 not read", sk.planes[0][2])

    def test_points_with_other_directions_are_not_forced_onto_one_plane(self):
        out = features._place_holes(self.feats([self.START, (-0.03, 0.04, 0.01)]))
        self.assertEqual(out[0].kind, "tbd")
        # nor points the profile does not start at
        out = features._place_holes(self.feats([(0.0, 0.0, 0.0)]))
        self.assertEqual(out[0].kind, "tbd")

    def test_a_hole_followed_by_its_profile_alone(self):
        out = features._place_holes(self.feats(None))
        self.check(out, [self.START])
        self.assertIn("isn't read", out[0].sketch.planes[0][2])
        # the plane written after the profile's records is its own, not the one before it
        out = self.feats(None, "plane reference after it: face it is on (after its points)")
        out[1].sketch.planes.insert(0, (features.FRONT, (1.0, 1.0, 1.0), "plane reference before it: face the sketch is on"))
        self.check(features._place_holes(out), [self.START])


if __name__ == '__main__':
    unittest.main()
