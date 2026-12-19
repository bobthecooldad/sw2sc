import math
import os
import unittest

from sw2sc import features

DOCS = os.path.expanduser(r"~\Documents")
SLIPPAD = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "..", "..", "..", "samples",
                       "slippad-solidworks")
if not os.path.isdir(SLIPPAD):
    SLIPPAD = r"C:\Solidworks to Solidcraft\samples\slippad-solidworks"


def sketch(points, lines=(), arcs=(), circles=()):
    s = features.Sketch("S", 0)
    s.points = {k: (x / 1000, y / 1000) for k, (x, y) in points.items()}
    s.lines, s.arcs, s.circles = list(lines), list(arcs), list(circles)
    s.add_plane((features.FRONT, (0.0, 0.0, 0.0)), "test")
    return s


def parameter_record(name, value):
    import struct
    encoded = name.encode("utf-16le")
    return (b"\xff\xfe\xff" + bytes([len(name)]) + encoded + bytes(8) + b"\xff" * 4 + bytes(4) +
            b"\xff\xfe\xff\x00" + bytes(2) + struct.pack("<d", value))


def handle(tag, hid):
    import struct
    return struct.pack("<HH", tag, hid) + b"\xff" * 4 + bytes(4)


class RegionTests(unittest.TestCase):
    TAGS = {100: "sgLineHandle", 102: "sgArcHandle"}

    def region(self, *entries):
        import struct
        body = b""
        for tag, cid in entries:
            body += struct.pack("<4H", tag, cid, 0xFFFF, 0xFFFF) + bytes(4)
        return b"\x00moSketchRegion_c" + body + b"\x00moSketchChain_c" + bytes(8)

    def test_the_region_names_its_curves_and_their_kind(self):
        b = self.region((100, 4), (102, 2))
        self.assertEqual(features._region_curves(b, 0, len(b), self.TAGS), [("line", 4), ("arc", 2)])

    def test_a_tag_that_is_not_a_handle_is_not_a_curve(self):
        b = self.region((555, 4))
        self.assertEqual(features._region_curves(b, 0, len(b), self.TAGS), [])

    def test_a_sketch_without_a_region_has_none(self):
        self.assertEqual(features._region_curves(b"nothing here", 0, 12, self.TAGS), [])


class ChainTests(unittest.TestCase):
    def chain(self, ids, n=None):
        import struct
        head = struct.pack("<H", len(ids) if n is None else n)
        body = b"".join(struct.pack("<I", i) for i in ids)
        return b"\x00moSketchChain_c" + head + body + struct.pack("<3H", 1, 0, 6)

    def test_the_chain_names_its_points_in_order(self):
        b = self.chain([8, 7, 6, 4, 5, 11])
        self.assertEqual(features._chain_points(b, 0, len(b)), [8, 7, 6, 4, 5, 11])

    def test_a_count_that_runs_past_the_ids_is_not_trusted(self):
        self.assertEqual(features._chain_points(self.chain([8, 7], n=99), 0, 64), [])

    def test_a_sentinel_stops_the_list(self):
        self.assertEqual(features._chain_points(self.chain([8, 0xFFFFFFFF, 7]), 0, 64), [8])

    def test_no_chain_record(self):
        self.assertEqual(features._chain_points(b"nothing here", 0, 12), [])


class ProfileTests(unittest.TestCase):
    def test_nested_loops_are_holes_and_touching_loops_are_not(self):
        # a 30 x 20 outline, a 10 x 6 tab sharing part of its top edge, a hole inside
        pts = {1: (0, 0), 2: (30, 0), 3: (30, 20), 4: (0, 20),
               5: (5, 20), 6: (15, 20), 7: (15, 26), 8: (5, 26),
               9: (10, 5), 10: (20, 5), 11: (20, 15), 12: (10, 15)}
        s = sketch(pts, lines=[(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7), (7, 8), (8, 5),
                               (9, 10), (10, 11), (11, 12), (12, 9)])
        loops = features.profile_loops(s)
        self.assertEqual(len(loops), 2)  # outline and tab; the inner loop is a hole
        self.assertNotIn(["l9", "l10", "l11", "l12"], loops)

    def test_arc_runs_on_with_the_line_it_meets(self):
        # a slot end: line along +x into (10, 0), half circle about (10, 5) to (10, 10)
        s = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (10, 5)}, lines=[(1, 2)], arcs=[(3, 2, 4)])
        a, c = features._arc_ends(s, 3, 2, 4)
        self.assertEqual((a, c), (2, 3))  # anticlockwise from (10, 0) carries the line on

    def test_short_way_without_a_line(self):
        s = sketch({1: (5, 0), 2: (0, 5), 3: (0, 0)}, arcs=[(2, 1, 3)])
        self.assertEqual(features._arc_ends(s, 2, 1, 3), (1, 2))


class RevolveTests(unittest.TestCase):
    def test_sequential_builds_revolve_and_revolved_cut(self):
        from unittest import mock
        from sw2sc import verify
        sk = sketch({1: (10, 0), 2: (20, 0), 3: (20, 10), 4: (10, 10)}, lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
        sk.name = "Sketch1"
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
                 features.Feature("revolve", "Revolve1", 1, features.REVOLVE, profile="Sketch1", angle_deg=90.0),
                 features.Feature("revcut", "Cut-Revolve1", 2, features.REVCUT, profile="Sketch1", angle_deg=270.0)]
        choices = {"Revolve1": (0, 1), "Cut-Revolve1": (1, -1)}

        def evaluated(*args):
            volume = 100.0 if args[6] == "Revolve1" else 80.0
            return {}, {"volume": volume, "area": volume, "errors": [], "lo": [0, 0, 0], "hi": [1, 1, 1]}

        with mock.patch("sw2sc.verify._prefix", side_effect=evaluated):
            built = list(verify._sequential("Part", feats, choices, {"Sketch1": 0}, True, "unused", "tmp"))
        self.assertEqual(len(built), 1)
        revolves = [f for f in built[0]["features"] if f["type"] == "revolve"]
        self.assertEqual([(f["operation"], f["angle"]) for f in revolves], [("new_body", "90.0"), ("cut", "-270.0")])
        self.assertEqual([f["axis"] for f in revolves],
                         [{"type": "sketch_axis", "axis": "x"}, {"type": "sketch_axis", "axis": "y"}])


class BodyMoveTests(unittest.TestCase):
    def test_rotation_and_translation_become_a_rigid_matrix(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (0, 10)}, lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
        sk.name = "Sketch1"
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
                 features.Feature("boss", "Boss-Extrude1", 1, features.BOSS, profile="Sketch1", depth_mm=5),
                 features.Feature("move", "Body-Move/Copy1", 2, "moMoveCopyBody_c",
                                  rotation=((0, -1, 0), (1, 0, 0), (0, 0, 1)), translate=(10, 20, 30))]
        move = features.design("Part", feats, {}, None, True, {})["features"][-1]
        self.assertEqual(move["matrix"], [[0.0, -1.0, 0.0, 10.0], [1.0, 0.0, 0.0, 20.0],
                                          [0.0, 0.0, 1.0, 30.0], [0.0, 0.0, 0.0, 1.0]])
        self.assertNotIn("translate", move)

    def test_identity_move_keeps_translate(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (0, 10)}, lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
        sk.name = "Sketch1"
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
                 features.Feature("boss", "Boss-Extrude1", 1, features.BOSS, profile="Sketch1", depth_mm=5),
                 features.Feature("move", "Body-Move/Copy1", 2, "moMoveCopyBody_c",
                                  rotation=((1, 0, 0), (0, 1, 0), (0, 0, 1)), translate=(10, 20, 30))]
        move = features.design("Part", feats, {}, None, True, {})["features"][-1]
        self.assertEqual(move["translate"], ["10", "20", "30"])
        self.assertNotIn("matrix", move)


class ScaleTests(unittest.TestCase):
    def test_factors_are_the_first_three_sizes_after_the_name(self):
        import struct
        name = "Scale1".encode("utf-16le")
        rec = b"\x04\x80\xff\xfe\xff\x06" + name + bytes(8) + struct.pack("<d", 0.062) + bytes(20) + \
            struct.pack("<3d", 1.06, 1.06, 1.06) + bytes(8)
        self.assertEqual(features._scale_factors(rec, 0, len(rec)), (1.06, 1.06, 1.06))

    def test_the_rebuild_finds_what_it_scales_about(self):
        import json
        import tempfile
        from sw2sc import verify
        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")
        # an L-shaped plate, 10 mm thick, scaled 1.06 about its centre of mass (the origin, the
        # centre of mass and the middle of its box all differ)
        s = sketch({1: (0, 0), 2: (40, 0), 3: (40, 10), 4: (10, 10), 5: (10, 30), 6: (0, 30)},
                   lines=[(1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 1)])
        s.name = "Sketch1"
        boss = features.Feature("boss", "Boss-Extrude1", 1, "moExtrusion_c", depth_mm=10.0, profile="Sketch1")
        sc = features.Feature("scale", "Scale1", 2, "moScale_c")
        sc.scale = (1.06, 1.06, 1.06)
        feats = [features.Feature("sketch", "Sketch1", 0, "moProfileFeature_c", sketch=s), boss, sc]
        with tempfile.TemporaryDirectory() as tmp:
            p = os.path.join(tmp, "pre.solidcraft")
            json.dump(features.design("t", feats, {}, None, True, {}, upto="Boss-Extrude1"), open(p, "w"))
            com = verify.evaluate(cli, p)["com"]
        ref = features.design("t", feats, {}, None, True, {"scale:Scale1": com})
        ref.pop("pending", None)
        built = verify.rebuild(feats, ref, "t", cli)
        self.assertIsNotNone(built)
        g = next(x for x in built["features"] if x["type"] == "scale")
        self.assertEqual((g["factor"], [round(c, 6) for c in g["origin"]]), ("1.06", [round(c, 6) for c in com]))


class EndConditionTests(unittest.TestCase):
    def test_mid_plane_has_no_one_sided_search_branches(self):
        from unittest import mock
        from sw2sc import verify
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (0, 10)},
                    lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
        sk.name = "Sketch1"
        boss = features.Feature("boss", "Boss-Extrude1", 1, features.BOSS,
                                profile="Sketch1", depth_mm=55.0)
        boss.mid_plane = True
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk), boss]
        result = {"volume": 100.0, "area": 100.0, "errors": [], "lo": None, "hi": None}
        with mock.patch("sw2sc.verify._prefix", return_value=({}, result)) as prefix:
            list(verify._sequential("Part", feats, {}, {"Sketch1": 0}, True, "unused", "tmp"))
        directions = [call.args[2][boss.name][0] for call in prefix.call_args_list]
        self.assertEqual(directions, ["symmetric"])


class PatternDimensionTests(unittest.TestCase):
    def test_fixed_dimensions_supply_spacing_then_count(self):
        dims = {"FIX_27": "2", "FIX_26": "20"}
        self.assertEqual(features._fixed_pattern_dims(dims), {"D1": "2", "D3": "20"})

    def test_fixed_dimensions_require_one_consecutive_pair(self):
        self.assertEqual(features._fixed_pattern_dims({"FIX_26": "20", "FIX_28": "2"}), {})
        self.assertEqual(features._fixed_pattern_dims({"FIX_26": "20", "FIX_27": "2", "FIX_28": "3"}), {})
        self.assertEqual(features._fixed_pattern_dims({"FIX_26": "20", "FIX_27": "2.5"}), {})

    def test_curve_pattern_path_is_a_unique_referenced_unused_line(self):
        import struct
        sk = sketch({1: (0, 0), 2: (10, 0)}, lines=[(1, 2)])
        sk.name = "Path"
        feature = features.Feature("sketch", "Path", 0, features.SKETCH, sketch=sk, fid=42)
        raw = struct.pack("<I", 42)
        self.assertEqual(features._straight_pattern_path(raw, 0, len(raw), [feature]), "Path")
        self.assertIsNone(features._straight_pattern_path(bytes(4), 0, 4, [feature]))
        other_sk = sketch({1: (0, 0), 2: (20, 0)}, lines=[(1, 2)])
        other_sk.name = "Other"
        other = features.Feature("sketch", "Other", 0, features.SKETCH, sketch=other_sk, fid=43)
        both = raw + struct.pack("<I", 43)
        self.assertIsNone(features._straight_pattern_path(both, 0, len(both), [feature, other]))

    def test_straight_curve_pattern_direction_follows_the_path(self):
        sk = sketch({1: (0, 0), 2: (10, 10)}, lines=[(1, 2)])
        directions = features.straight_pattern_directions(sk, 0)
        self.assertAlmostEqual(directions[0][0], math.sqrt(0.5))
        self.assertAlmostEqual(directions[0][1], math.sqrt(0.5))
        self.assertEqual(directions[1], [-directions[0][0], -directions[0][1], -directions[0][2]])


class SavedSketchGeometryTests(unittest.TestCase):
    def test_design_marks_a_sketch_without_a_plane_pending(self):
        feature = features.Feature("sketch", "S", 0, features.SKETCH, sketch=sketch({1: (0, 0)}))
        feature.sketch.planes = []
        written = features.design("case", [feature], {})
        self.assertEqual(written["pending"], "S (no sketch plane)")

    def test_saved_arc_sense_is_preserved(self):
        from sw2sc import xtgeom
        sk = sketch({1: (10, 0), 2: (0, 10), 3: (0, 0)}, arcs=[(1, 2, 3)])
        edge = xtgeom.Edge(xtgeom.Vertex((0.01, 0.0, 0.0)), xtgeom.Vertex((0.0, 0.01, 0.0)),
                           ("circle", (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), 0.01), False)
        features._correct_sketch_from_saved(sk, [edge])
        self.assertEqual(sk.arcs, [(2, 1, 3)])

    def test_saved_circle_selects_an_existing_point_as_its_centre(self):
        from sw2sc import xtgeom
        sk = sketch({1: (20, 0), 2: (0, 0), 3: (2, 0)})
        sk.circles = [(1, 0.003)]
        edge = xtgeom.Edge(xtgeom.Vertex((0.002, 0.0, 0.0)), xtgeom.Vertex((0.002, 0.0, 0.0)),
                           ("circle", (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), 0.002), True)
        features._correct_sketch_from_saved(sk, [edge])
        self.assertEqual(sk.circles, [(2, 0.002)])

    def test_contour_selection_filters_geometry_and_its_relations(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (10, 10), 4: (0, 10), 5: (5, 5), 6: (7, 5)},
                    lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
        sk.circles = [(5, 0.002)]
        sk.curve_of = {("arc", 7): "c1", ("line", 1): "l1"}
        sk.relations = [(9, [[("arc", 7)]]), (1, [[("line", 1)]])]
        selected = features.select_sketch_loops(sk, [["l1", "l2", "l3", "l4"]])
        self.assertEqual(len(selected.lines), 4)
        # the arc a relation names is kept (as construction) so the clone can carry the relation
        self.assertEqual(selected.circles, [(5, 0.002)])
        self.assertIn(0, selected.construction_circles)
        self.assertEqual(len(selected.relations), 2)
        self.assertEqual(set(selected.points), {1, 2, 3, 4, 5})

    def test_contour_selection_drops_a_reference_to_an_undecoded_curve(self):
        sk = sketch({1: (0, 0)}, circles=[(1, 0.002)])
        sk.curve_of = {("arc", 0): "c1", ("arc", 1): "c2"}
        selected = features.select_sketch_loops(sk, [["c1", "c2"]])
        self.assertEqual(selected.curve_of, {("arc", 0): "c1"})

    def test_external_point_beyond_legacy_scanner_window_is_merged(self):
        import struct
        raw = bytearray(160)
        struct.pack_into("<I", raw, 0, 7)
        raw[4:17] = b"\xff\xff\x1f\x00\x01" + b"\xff" * 8
        raw[17:21] = b"\x00\x00\x80\xbf"
        raw[37:39] = b"\x80\xbf"
        name = b"sgExternalPointWithALongClassName_c"
        record = b"\xff\xff\x01\x00" + bytes([len(name), 0]) + name
        raw[39:39 + len(record)] = record
        at = 39 + len(record) + 20
        raw[at:at + 2] = b"\xf0\x3f"
        raw[at + 10:at + 12] = b"\x1e\x00"
        struct.pack_into("<dd", raw, at + 12, 0.005, 0.006)
        raw.extend("Point1@Origin".encode("utf-16le"))
        sk = features.Sketch("S", 0)
        sk.end = len(raw)
        features._read_sketch(bytes(raw), {}, sk, 0, len(raw))
        self.assertEqual(sk.points[7], (0.005, 0.006))
        self.assertEqual(sk.point_order, [7])
        self.assertTrue(sk.origin_external)

    def test_untyped_dimension_uses_saved_positions_and_exact_value(self):
        raw = parameter_record("D9", 0.0365125) + handle(0x80B4, 0) + handle(0x80B4, 1)
        sk = features.Sketch("S", 0)
        sk.points = {20: (0.0, 0.0), 24: (0.0, 0.0365125)}
        sk.point_order = [20, 24]
        sk.end = len(raw)
        features._read_dimensions(raw, {0x80B4: "sgPointHandle"}, sk, 0, len(raw))
        self.assertEqual(sk.dims, [("D9", "sgPntPntDist", 0.0365125, [("sgPointHandle", 0), ("sgPointHandle", 1)])])

    def test_drifted_point_tag_is_estimated_from_saved_relation_handles(self):
        import struct
        raw = struct.pack("<II", 9, 2) + bytes(4) + b"\xfe\xff\x00\x00" + handle(0x9000, 0)
        raw += parameter_record("D9", 0.0365125) + handle(0x9000, 0) + handle(0x9000, 1)
        sk = features.Sketch("S", 0)
        sk.points = {20: (0.0, 0.0), 24: (0.0, 0.0365125)}
        sk.point_order = [20, 24]
        sk.end = len(raw)
        learned = {0x9000: "moCompRefPlane", 0x9002: "sgLineHandle"}
        declared = {0x8000: "sgPointHandle", 0x8002: "sgLineHandle"}
        features._read_dimensions(raw, learned, sk, 0, len(raw), declared=declared)
        self.assertEqual(sk.dims[0][:3], ("D9", "sgPntPntDist", 0.0365125))

    def test_dimension_handles_stop_after_the_first_contiguous_run(self):
        raw = parameter_record("D5", 0.004) + handle(0x80C9, 8) + b"\x00" + handle(0x80C9, 9)
        parameters = features._parameter_records(raw, 0, len(raw))
        handles = features._dimension_handles(raw, {0x80C9: "sgArcHandle"}, parameters[0][0], len(raw), parameters)
        self.assertEqual(handles, [("sgArcHandle", 8)])

    def test_untyped_parallel_line_distance_is_recovered(self):
        raw = parameter_record("D4", 0.003) + handle(0x81CB, 2) + handle(0x81CB, 1)
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 3), 4: (10, 3)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 2): "l1", ("line", 1): "l2"}
        sk.end = len(raw)
        features._read_dimensions(raw, {0x81CB: "sgLineHandle"}, sk, 0, len(raw))
        self.assertEqual(sk.dims, [("D4", "sgLLDist", 0.003, [("sgLineHandle", 2), ("sgLineHandle", 1)])])

    def test_untyped_point_line_distance_is_recovered(self):
        raw = parameter_record("D5", 0.005) + handle(0x80AA, 0) + handle(0x81CB, 2)
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (5, 0), 4: (5, 4)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 2): "l2"}
        sk.point_order = [1, 2, 3, 4]
        sk.end = len(raw)
        features._read_dimensions(raw, {0x80AA: "moOriginProfileFeature_c", 0x81CB: "sgLineHandle"}, sk, 0, len(raw))
        self.assertEqual(sk.dims, [("D5", "sgPntLineDist", 0.005, [("sgPointHandle", 0), ("sgLineHandle", 2)])])

    def test_sg_sketch_operands_are_normalized_to_saved_points(self):
        cls = b"sgPntPntDist"
        raw = b"\xff\xff\x01\x00" + bytes([len(cls), 0]) + cls + parameter_record("D3", 0.005) + handle(0x80DD, 1) + handle(0x80DD, 2)
        sk = sketch({9: (0, 0), 20: (0, 0), 4: (5, 0)})
        sk.point_order = [9, 20, 4]
        sk.end = len(raw)
        features._read_dimensions(raw, {0x80DD: "sgSketch"}, sk, 0, len(raw))
        self.assertEqual(sk.dims, [("D3", "sgPntPntDist", 0.005, [("sgPointHandle", 1), ("sgPointHandle", 2)])])

    def test_repeated_dimension_uses_its_current_parameter_and_own_handles(self):
        cls = b"sgPntPntDist"
        raw = (b"\xff\xff\x01\x00" + bytes([len(cls), 0]) + cls + parameter_record("D3", 0.010) +
               parameter_record("D3", 0.038) + handle(0x80B4, 5) + handle(0x80B4, 4) + handle(0x81CB, 0))
        sk = features.Sketch("S", 0)
        sk.end = len(raw)
        features._read_dimensions(raw, {0x80B4: "sgPointHandle", 0x81CB: "sgLineHandle"}, sk, 0, len(raw))
        self.assertEqual(sk.dims, [("D3", "sgPntPntDist", 0.038, [("sgPointHandle", 5), ("sgPointHandle", 4), ("sgLineHandle", 0)])])

    def test_later_dimension_object_inherits_the_explicit_class(self):
        import struct
        cls = b"sgPntPntDist"
        raw = b"\xff\xff\x01\x00" + bytes([len(cls), 0]) + cls + parameter_record("D1", 0.010) + handle(0x80B4, 1) + handle(0x80B4, 2)
        raw += struct.pack("<H", 0x8123) + bytes(4) + b"\xf2\x81\xe1\x80" + parameter_record("D2", 0.020) + handle(0x80B4, 3) + handle(0x80B4, 4)
        raw += struct.pack("<H", 0x8124) + bytes(4) + b"\xf2\x81\xe1\x80" + parameter_record("D3", 0.030) + handle(0x81CB, 5) + handle(0x81CB, 6)
        sk = features.Sketch("S", 0)
        sk.end = len(raw)
        features._read_dimensions(raw, {0x80B4: "sgPointHandle", 0x81CB: "sgLineHandle"}, sk, 0, len(raw))
        self.assertEqual([(d[0], d[1], d[2]) for d in sk.dims], [("D1", "sgPntPntDist", 0.010), ("D2", "sgPntPntDist", 0.020)])
        self.assertEqual(sk.dims[1][3], [("sgPointHandle", 3), ("sgPointHandle", 4)])

    def test_contour_filter_keeps_valid_reference_and_renumbers_it(self):
        sk = sketch({1: (0, 0), 2: (0, 70), 3: (123, 456), 4: (9, 8), 5: (-5, 70), 6: (5, 70)},
                    lines=[(1, 2), (3, 4), (5, 6)])
        sk.curve_of = {("line", 1): "l1", ("line", 2): "l2", ("line", 3): "l3"}
        sk.dims = [("D4", "sgPntLineDist", 0.070, [("sgPointHandle", 0), ("sgLineHandle", 3)])]
        sk.relations = [(4, [[("point", 2)]])]
        selected = features.select_sketch_loops(sk, [["l1"]])
        self.assertEqual(selected.curve_of, {("line", 1): "l1", ("line", 3): "l2"})
        self.assertEqual(selected.construction, {1})
        # the relation's point is kept under every numbering reading (2, 3 and the order slots)
        self.assertEqual(set(selected.points), {1, 2, 3, 5, 6})
        # and the relation survives filtering; the writer's checks decide whether it is written
        self.assertEqual(len(selected.relations), 1)
        features.sketch_feature(selected, 1)
        self.assertEqual([p["name"] for p in selected.params], ["S_D4"])
        self.assertEqual(selected.dims_skipped, [])

    def test_contour_filter_retains_point_line_reference_beyond_profile_span(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (5, 0), 4: (5, 4)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
        sk.dims = [("D6", "sgPntLineDist", 0.005, [("sgPointHandle", 0), ("sgLineHandle", 2)])]
        selected = features.select_sketch_loops(sk, [["l1"]])
        features.sketch_feature(selected, 1)
        self.assertEqual([p["name"] for p in selected.params], ["S_D6"])
        self.assertEqual(selected.construction, {1})
        self.assertEqual(len(selected.lines), 2)

    def test_arc_centre_can_drive_a_point_line_distance(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 5)}, lines=[(1, 2)], circles=[(3, 0.002)])
        sk.curve_of = {("line", 2): "l1", ("arc", 7): "c1"}
        sk.dims = [("D8", "sgPntLineDist", 0.005, [("sgArcHandle", 7), ("sgLineHandle", 2)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D8"])
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "point_line_distance")

    def test_point_line_distance_can_use_generic_point_distance_class(self):
        sk = sketch({1: (0, 0), 2: (5, 0), 3: (5, 4)}, lines=[(2, 3)])
        sk.curve_of = {("line", 2): "l1"}
        sk.dims = [("D5", "sgPntPntDist", 0.005, [("sgPointHandle", 0), ("sgLineHandle", 2)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D5"])
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "point_line_distance")

    def test_point_distance_uses_only_the_unique_matching_reference(self):
        sk = sketch({4: (-19, 0), 5: (19, 0), 6: (0, 0)}, circles=[(4, 0.002), (5, 0.002)])
        sk.dims = [("D3", "sgPntPntDist", 0.038, [("sgPointHandle", 5), ("sgPointHandle", 4)])]
        features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D3"])
        sk.dims[0] = ("D3", "sgPntPntDist", 0.039, sk.dims[0][3])
        features.sketch_feature(sk, 1)
        self.assertEqual(sk.params, [])
        self.assertEqual(sk.dims_skipped, ["D3 (sgPntPntDist)"])
        preferred = sketch({1: (0, 0), 2: (10, 0), 3: (20, 0)})
        preferred.dims = [("D1", "sgPntPntDist", 0.010, [("sgPointHandle", 1), ("sgPointHandle", 2)])]
        written = features.sketch_feature(preferred, 1)
        self.assertEqual([p["name"] for p in preferred.params], ["S_D1"])
        self.assertEqual((written["sketch"]["constraints"][0]["p"], written["sketch"]["constraints"][0]["q"]), (1, 2))
        positioned = sketch({1: (0, 0), 2: (99, 0), 4: (20, 0), 5: (30, 0), 6: (10, 0)})
        positioned.dims = [("D2", "sgPntPntDist", 0.010, [("sgPointHandle", 4), ("sgPointHandle", 0)])]
        features.sketch_feature(positioned, 1)
        self.assertEqual([p["name"] for p in positioned.params], ["S_D2"])
        one_based = sketch({1: (0, 0), 2: (99, 0), 4: (20, 0), 8: (10, 0), 6: (30, 0)})
        one_based.dims = [("D3", "sgPntPntDist", 0.010, [("sgPointHandle", 4), ("sgPointHandle", 0)])]
        features.sketch_feature(one_based, 1)
        self.assertEqual([p["name"] for p in one_based.params], ["S_D3"])
        for cls, value in [("sgPntPntDist", 0.010), ("sgPntPntVertDist", math.hypot(10, 10) / 1000)]:
            diagonal = sketch({1: (0, 0), 2: (10, 10)})
            diagonal.dims = [("D9", cls, value, [("sgPointHandle", 0), ("sgPointHandle", 1)])]
            features.sketch_feature(diagonal, 1)
            self.assertEqual(diagonal.params, [])

    def test_contour_filter_preserves_positional_dimension_references(self):
        sk = sketch({9: (99, 0), 20: (0, 0), 4: (5, 0), 8: (10, 0)}, lines=[(20, 4), (4, 8)])
        sk.dims = [("D5", "sgPntPntDist", 0.005, [("sgPointHandle", 1), ("sgPointHandle", 2)])]
        selected = features.select_sketch_loops(sk, [["l1"]])
        written = features.sketch_feature(selected, 1)
        self.assertEqual([p["name"] for p in selected.params], ["S_D5"])
        self.assertEqual(selected.point_order, [9, 20, 4, 8])
        constraint = written["sketch"]["constraints"][0]
        self.assertEqual(constraint["type"], "distance")

    def test_arc_centres_can_drive_a_point_distance(self):
        sk = sketch({1: (0, 0), 2: (10, 0)}, circles=[(1, 0.002), (2, 0.003)])
        sk.curve_of = {("arc", 4): "c1", ("arc", 7): "c2"}
        sk.dims = [("D8", "sgPntPntDist", 0.010, [("sgArcHandle", 4), ("sgArcHandle", 7)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D8"])
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "distance")

    def test_unique_line_length_can_drive_a_point_distance(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 0), 4: (20, 0)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 4): "l1", ("line", 0): "l2"}
        sk.dims = [("D5", "sgPntPntDist", 0.010, [("sgLineHandle", 4), ("sgLineHandle", 0)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D5"])
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "distance")
        sk.lines[1] = (3, 2)
        features.sketch_feature(sk, 1)
        self.assertEqual(sk.params, [])

    def test_generic_point_distance_can_use_parallel_line_separation(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 3), 4: (20, 3)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 2): "l1", ("line", 1): "l2"}
        sk.dims = [("D5", "sgPntPntDist", 0.003, [("sgLineHandle", 2), ("sgLineHandle", 1)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D5"])
        self.assertEqual([c["type"] for c in written["sketch"]["constraints"]], ["parallel", "point_line_distance"])

    def test_origin_horizontal_diameter_uses_a_derived_radial_parameter(self):
        sk = sketch({9: (0, 0), 2: (0, 2), 3: (10, 2)}, lines=[(2, 3)])
        sk.curve_of = {("line", 5): "l1"}
        sk.relations = [(4, [[("line", 0)]])]
        sk.origin_external = True
        sk.diameter_names = {"D4"}
        sk.dims = [("D4", "sgLLDist", 0.004, [("sgLineHandle", 5), ("sgLineHandle", 0)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["expr"] for p in sk.params], ["4.0", "S_D4 / 2"])
        self.assertEqual(written["sketch"]["constraints"][0]["value"], 2.0)
        sk.relations = []
        features.sketch_feature(sk, 1)
        self.assertEqual(sk.params, [])

    def test_contour_filter_retains_circle_dimension_references_as_construction(self):
        sk = sketch({1: (0, 0), 2: (10, 0)}, lines=[(1, 2)], circles=[(1, 0.002)])
        sk.curve_of = {("line", 1): "l1", ("arc", 7): "c1"}
        sk.dims = [("D7", "sgCircleDim", 0.004, [("sgArcHandle", 7)])]
        selected = features.select_sketch_loops(sk, [["l1"]])
        written = features.sketch_feature(selected, 1)
        self.assertEqual([p["name"] for p in selected.params], ["S_D7"])
        self.assertEqual(selected.construction_circles, {0})
        self.assertTrue(written["sketch"]["curves"][1]["construction"])

    def test_line_distance_requires_two_parallel_lines_with_matching_separation(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 3), 4: (10, 3)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 2): "l1", ("line", 1): "l2"}
        sk.dims = [("D1", "sgLLDist", 0.003, [("sgLineHandle", 2), ("sgLineHandle", 1)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D1"])
        self.assertEqual([c["type"] for c in written["sketch"]["constraints"]], ["parallel", "point_line_distance"])
        sk.dims[0] = ("D1", "sgLLDist", 0.004, sk.dims[0][3])
        features.sketch_feature(sk, 1)
        self.assertEqual(sk.params, [])
        sk.dims[0] = ("D1", "sgLLDist", 0.003, [("sgLineHandle", 2)])
        features.sketch_feature(sk, 1)
        self.assertEqual(sk.params, [])

    def test_contour_filter_retains_line_dimension_references_as_construction(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 3), 4: (10, 3)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 2): "l1", ("line", 1): "l2"}
        sk.dims = [("D1", "sgLLDist", 0.003, [("sgLineHandle", 2), ("sgLineHandle", 1)])]
        selected = features.select_sketch_loops(sk, [["l1"]])
        features.sketch_feature(selected, 1)
        self.assertEqual([p["name"] for p in selected.params], ["S_D1"])
        self.assertEqual(selected.construction, {1})
        self.assertEqual(len(selected.lines), 2)

    def test_angle_dimension_uses_two_distinct_lines_with_exact_direction_change(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 0), 4: (10 * math.cos(math.pi / 6), 10 * math.sin(math.pi / 6))},
                    lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 1): "l1", ("line", 0): "l2"}
        sk.dims = [("D1", "sgAnglDim", math.pi / 6,
                    [("sgLineHandle", 1), ("sgLineHandle", 0), ("sgLineHandle", 0)])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "angle")
        self.assertEqual(sk.params, [{"name": "S_D1", "expr": "30.0 deg", "model": True, "unit": "deg"}])
        sk.dims[0] = ("D1", "sgAnglDim", math.pi / 6 + 1e-6, sk.dims[0][3])
        features.sketch_feature(sk, 1)
        self.assertEqual(sk.params, [])

    def test_relation_uses_only_a_unique_resolving_point_reading(self):
        sk = sketch({8: (0, 0), 9: (0, 0)})
        sk.relations = [(9, [[("point", 8), ("point", 9)]])]
        written = features.sketch_feature(sk, 1)
        self.assertEqual(written["sketch"]["constraints"][0]["type"], "coincident")
        self.assertEqual(sk.relations_skipped, 0)

    def test_reference_line_recovers_from_two_incidence_points(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 3), 4: (10, 3), 5: (20, 0)}, lines=[(1, 2)])
        sk.curve_of = {("line", 1): "l1"}
        sk.relations = [(9, [[("point", 2), ("line", 9)], [("point", 3), ("line", 9)]])]
        sk.dims = [("D1", "sgLLDist", 0.003, [("sgLineHandle", 1), ("sgLineHandle", 9)])]
        features._recover_dimension_lines(sk)
        self.assertEqual(sk.curve_of, {("line", 1): "l1", ("line", 9): "l2"})
        self.assertEqual(sk.lines, [(1, 2), (3, 4)])
        self.assertEqual(sk.construction, {1})
        features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D1"])

    def test_reference_line_recovers_from_orientation_and_intersection(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (5, -1), 4: (5, 1), 5: (5, 4)}, lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
        sk.relations = [(4, [[("line", 9)]]), (13, [[("point", 4), ("line", 9), ("line", 2)]])]
        sk.dims = [("D1", "sgLLDist", 0.004, [("sgLineHandle", 1), ("sgLineHandle", 9)])]
        features._recover_dimension_lines(sk)
        self.assertEqual(sk.curve_of[("line", 9)], "l3")
        self.assertIn(5, sk.lines[-1])
        self.assertEqual([sk.points[pid][1] for pid in sk.lines[-1]], [0.004, 0.004])
        self.assertEqual(sk.construction, {2})

    def test_intersection_reference_requires_incidence_on_the_other_line(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (5, -1), 4: (5, 1), 5: (6, 4), 6: (7, 4)},
                    lines=[(1, 2), (3, 4)])
        sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
        sk.relations = [(4, [[("line", 9)]]), (13, [[("point", 5), ("line", 9), ("line", 2)]])]
        sk.dims = [("D1", "sgLLDist", 0.004, [("sgLineHandle", 1), ("sgLineHandle", 9)])]
        features._recover_dimension_lines(sk)
        self.assertNotIn(("line", 9), sk.curve_of)
        self.assertEqual(len(sk.lines), 2)

    def test_two_unresolved_reference_lines_recover_jointly(self):
        sk = sketch({1: (0, 0), 2: (10, 0), 3: (0, 3), 4: (10, 3)})
        sk.relations = [(9, [[("point", 0), ("line", 10)], [("point", 1), ("line", 10)],
                             [("point", 2), ("line", 20)], [("point", 3), ("line", 20)]])]
        sk.dims = [("D1", "sgLLDist", 0.003, [("sgLineHandle", 10), ("sgLineHandle", 20)])]
        features._recover_dimension_lines(sk)
        self.assertEqual(sk.lines, [(1, 2), (3, 4)])
        self.assertEqual(sk.construction, {0, 1})
        self.assertEqual(sk.curve_of, {("line", 10): "l1", ("line", 20): "l2"})
        features.sketch_feature(sk, 1)
        self.assertEqual([p["name"] for p in sk.params], ["S_D1"])

    def test_reference_line_rejects_multiple_dimension_valid_readings(self):
        sk = sketch({1: (0, 1.5), 2: (10, 1.5), 3: (0, 0), 4: (10, 0), 5: (0, 3), 6: (10, 3)},
                    lines=[(1, 2)])
        sk.point_order = [1, 2, 5, 6, 3, 4]
        sk.curve_of = {("line", 1): "l1"}
        sk.relations = [(9, [[("point", 2), ("line", 9)], [("point", 3), ("line", 9)]])]
        sk.dims = [("D1", "sgLLDist", 0.0015, [("sgLineHandle", 1), ("sgLineHandle", 9)])]
        features._recover_dimension_lines(sk)
        self.assertEqual(sk.curve_of, {("line", 1): "l1"})
        self.assertEqual(sk.lines, [(1, 2)])
        self.assertEqual(sk.construction, set())

    def test_relation_intersections_can_define_a_construction_circle(self):
        sk = sketch({1: (0, 0), 2: (3, 4), 3: (3, -4), 4: (6, 0), 6: (3, 0)},
                    circles=[(1, 0.005), (4, 0.005)])
        sk.curve_of = {("arc", 1): "c1", ("arc", 2): "c2"}
        sk.relations = [(13, [[("arc", 7), ("arc", 1), ("point", 1)], [("arc", 7), ("arc", 2), ("point", 2)]])]
        sk.dims = [("D7", "sgCircleDim", 0.008, [("sgArcHandle", 7)])]
        sk.diameter_names = {"D7"}
        features._recover_dimension_circles(sk)
        self.assertEqual(sk.circles[-1], (6, 0.004))
        self.assertEqual(sk.curve_of[("arc", 7)], "c3")
        self.assertEqual(sk.construction_circles, {2})

    def test_radius_recovery_requires_raw_value_and_curve_agreement(self):
        raw = parameter_record("D5", 0.024) + parameter_record("D5", 0.008) + handle(0x80C9, 8)
        sk = features.Sketch("S", 0)
        sk.end = len(raw)
        sk.points = {1: (0.0, 0.0), 2: (0.008, 0.0)}
        sk.arcs = [(2, 2, 1)]
        sk.curve_of = {("arc", 8): "a1"}
        sk.dims = [("D8", "sgSkOffsetDim", 0.010, [])]
        kw = '<Sketch id="1" Name="S"><Dimension Name="D5">R8</Dimension><Dimension Name="D8">10</Dimension></Sketch>'
        features._recover_radius_dimensions(raw, {0x80C9: "sgArcHandle"}, sk, kw, [("D5", "R8"), ("D8", "10")])
        self.assertEqual(sk.dims[-1], ("D5", "sgCircleDim", 0.008, [("sgArcHandle", 8)]))
        sk.dims[1] = ("D5", "sgPntPntDist", 0.021, [])
        features._recover_radius_dimensions(raw, {0x80C9: "sgArcHandle"}, sk, kw, [("D5", "R8"), ("D8", "10")])
        self.assertEqual(sk.dims[-1], ("D5", "sgCircleDim", 0.008, [("sgArcHandle", 8)]))
        sk.arcs = [(2, 2, 2)]
        sk.dims = sk.dims[:1]
        features._recover_radius_dimensions(raw, {0x80C9: "sgArcHandle"}, sk, kw, [("D5", "R8"), ("D8", "10")])
        self.assertEqual(len(sk.dims), 1)


class ExtrudeEndTypeTests(unittest.TestCase):
    def test_through_all_both_ways_is_symmetric(self):
        f = features.Feature("boss", "Boss1", 0, features.BOSS)
        f.end_type = 9
        f.through_all = True
        f.mid_plane = True
        written = features.extrude_feature(f, 2, 1, "positive", "new_body", [])
        self.assertEqual(written["extent"], {"convention": "total_distance", "direction": "symmetric", "distance": "0", "through_all": True})


    def test_offset_from_surface_uses_the_saved_offset(self):
        f = features.Feature("boss", "Boss1", 0, features.BOSS)
        f.end_type = 5
        f.depth_mm = 12.7
        written = features.extrude_feature(f, 2, 1, "positive", "join", [], [0.0, 0.0, 0.0])
        self.assertEqual(written["extent"]["distance"], "12.7")
        self.assertEqual(written["extent"]["to"], [0.0, 0.0, 0.0])

    def test_offset_from_surface_waits_for_a_face_choice(self):
        sk = sketch({1: (0, 0), 2: (10, 0)}, lines=[(1, 2)])
        sketch_feature = features.Feature("sketch", "S", 0, features.SKETCH, sketch=sk)
        boss = features.Feature("boss", "Boss1", 1, features.BOSS, profile="S")
        boss.end_type = 5
        boss.depth_mm = 12.7
        written = features.design("case", [sketch_feature, boss], {})
        self.assertEqual(written["pending"], "Boss1")


class FeatureClassTests(unittest.TestCase):
    def test_edge_radius_object_requires_the_saved_fillet_type(self):
        self.assertTrue(features._is_fillet_class("edgeRadiusObject_c", "Fillet"))
        self.assertFalse(features._is_fillet_class("edgeRadiusObject_c", None))
        self.assertFalse(features._is_fillet_class("edgeRadiusObject_c", "Chamfer"))
        self.assertTrue(features._is_fillet_class("Fillet_c", None))


class RealPartTests(unittest.TestCase):
    def read(self, path):
        if not os.path.isfile(path):
            self.skipTest("sample part not on this PC")
        from sw2sc.swfile import SwFile
        return features.read(SwFile(path))

    def test_mid_plane_end_spec_is_read_and_written_symmetrically(self):
        f = self.read(os.path.join(SLIPPAD, "shaft_3x55mm.SLDPRT"))
        boss = next(x for x in f if x.kind == "boss")
        self.assertTrue(getattr(boss, "mid_plane", False))
        d = features.design("t", f, {boss.name: ("positive", None)})
        extent = next(x for x in d["features"] if x["type"] == "extrude")["extent"]
        self.assertEqual(extent["direction"], "symmetric")
        self.assertEqual(extent["distance"], "Boss_Extrude1_D1")

    def test_2015_part_with_arcs(self):
        f = self.read(os.path.join(DOCS, "Part K.SLDPRT"))
        sk, ex = f[0].sketch, f[1]
        self.assertEqual((len(sk.lines) - len(sk.construction), len(sk.arcs)), (8, 8))
        self.assertEqual(len(sk.construction), 2)   # the centre rectangle's diagonals
        self.assertEqual(ex.kind, "boss")
        self.assertAlmostEqual(ex.depth_mm, 20.0)
        self.assertEqual(len(features.profile_loops(sk)), 1)  # the ring: outline with a hole

    def test_pre_2015_part_on_the_top_plane(self):
        f = self.read(os.path.join(SLIPPAD, "PCB_v1.SLDPRT"))
        sk = f[0].sketch
        self.assertEqual(len(sk.lines) - len(sk.construction), 4)
        normals = [p[0][2] for p in sk.planes]
        self.assertIn((0.0, -1.0, 0.0), [tuple(round(c, 9) + 0.0 for c in n) for n in normals])
        self.assertAlmostEqual(f[1].depth_mm, 1.0)

    def test_sketch_dimensions_and_relations(self):
        f = self.read(os.path.join(DOCS, "Part K.SLDPRT"))
        d = features.design("t", f, {})
        cons = d["features"][0]["sketch"]["constraints"]
        kinds = [c["type"] for c in cons]
        for k in ("radius", "horizontal", "vertical", "tangent", "equal", "point_on_curve"):
            self.assertIn(k, kinds)
        self.assertEqual(kinds.count("tangent"), 16)         # every corner arc meets its lines, both loops
        # the rectangle is centred: the origin (point 0) on both construction diagonals
        on = [c for c in cons if c["type"] == "point_on_curve" and c["p"] == 0]
        self.assertEqual(len(on), 2)
        # the outer loop is the inner one offset by D4, all the way round
        off = [c for c in cons if c.get("param") == "Sketch2_D4"]
        self.assertEqual(len(off), 4)
        self.assertEqual(kinds.count("concentric"), 4)
        names = {p["name"]: float(p["expr"]) for p in d["params"]}
        self.assertEqual(names["Sketch2_D3"], 3.0)
        self.assertEqual(names["Sketch2_D1"], 50.0)
        self.assertEqual(names["Sketch2_D2"], 150.0)
        self.assertEqual(names["Boss_Extrude1_D1"], 20.0)
        self.assertEqual(names["Sketch2_D4"], 3.0)

    def test_offset_becomes_a_solidcraft_offset(self):
        path = os.path.join(DOCS, "Part K.SLDPRT")
        if not os.path.isfile(path):
            self.skipTest("sample part not on this PC")
        from sw2sc import solidcraft, verify
        if not verify.find_cli():
            self.skipTest("solidcraft-cli not found")
        d, _rep = solidcraft.convert(path)
        sk = next(f for f in d["features"] if f["type"] == "sketch")["sketch"]
        self.assertEqual(len(sk.get("offsets", [])), 1)            # one offset, as in SolidWorks
        dims = [c for c in sk["constraints"] if c["type"] == "offset_distance"]
        self.assertEqual([c["param"] for c in dims], ["Sketch2_D4"])
        loop = next(f for f in d["features"] if f["type"] == "extrude")["profiles"]["loops"][0]
        self.assertTrue(set(loop) <= set(sk["offsets"][0]["outputs"]))

    def test_unconverted_features_keep_their_place(self):
        f = self.read(os.path.join(DOCS, "Part B.SLDPRT"))
        self.assertEqual([x.kind for x in f][:3], ["sketch", "boss", "tbd"])
        self.assertEqual(f[2].name, "Cavity1")


class HoleNameTests(unittest.TestCase):
    def test_hole_wizard_names_give_the_diameter_in_english_and_german(self):
        self.assertEqual(features._hole_from_name("M6 Tapped Hole1"), 5.0)
        self.assertEqual(features._hole_from_name("M6 Gewindebohrung1"), 5.0)
        self.assertEqual(features._hole_from_name("M10 Gewindebohrung2"), 8.5)
        self.assertEqual(features._hole_from_name("M8 Clearance Hole1"), 9.0)
        self.assertEqual(features._hole_from_name("M8 Durchgangsbohrung1"), 9.0)
        self.assertIsNone(features._hole_from_name("Bohrung1"))


if __name__ == "__main__":
    unittest.main()


def test_face_moves_draft_and_offset():
    """A draft's faces, neutral plane and pull, and a move face's faces and side, found from where
    the faces end up in the part's own solid."""
    import math
    from sw2sc import verify
    from sw2sc.features import Feature
    t = math.radians(5)
    # a 20 x 20 x 10 box; its +x face drafted 5° about z = 0, pull +z
    faces = [{"plane_normal": [1.0, 0.0, 0.0], "point": [20.0, 10.0, 5.0]},
             {"plane_normal": [0.0, -1.0, 0.0], "point": [10.0, 0.0, 5.0]},
             {"plane_normal": [0.0, 0.0, 1.0], "point": [10.0, 10.0, 10.0]}]
    f = Feature("draft", "Draft1", 0, "moDraft_c", draft_deg=5.0)
    f.final_planes = [((math.cos(t), 0.0, math.sin(t)), (20.0, 10.0, 0.0)), ((0.0, -1.0, 0.0), (0.0, 0.0, 0.0))]
    got = verify.face_moves(f, faces, [0, 0, 0], [20, 20, 10])
    assert got[0] == ([[20.0, 10.0, 5.0]], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0])
    # the -y face moved 2 out
    g = Feature("moveface", "Move Face1", 0, "moMoveFace_c", move_mm=2.0)
    g.final_planes = [((0.0, -1.0, 0.0), (0.0, -2.0, 0.0)), ((1.0, 0.0, 0.0), (20.0, 0.0, 0.0))]
    got = verify.face_moves(g, faces, [0, 0, 0], [20, 20, 10])
    assert got[0] == ([[10.0, 0.0, 5.0]], 1)


def test_plane_record_flag_then_bare_minus_one():
    """A face plane reference with a 01 flag in its zero run and the id -1 straight after it
    (no FF block): read as a plane on a face."""
    from sw2sc.features import _plane_record
    b = b"\x16\x81" + b"\x83\x80\x02\x00" + bytes(29) + b"\x01" + bytes(11) + b"\xff" * 4 + b"\x00\x8d"
    assert _plane_record(b, 0, False) == (0xFFFFFFFF, len(b) - 2)


def _v2015_file(streams):
    """A minimal 2015+ container holding the given streams, as sw2sc's SwFile reads it: a run of
    records, each a per-file 4-byte tag, the 14 00 06 00 08 00 marker, u32 kind, u32 checksum,
    u32 packed size, u32 raw size, u32 name length, the name with each byte's nibbles swapped,
    then raw DEFLATE data."""
    import struct
    import zlib
    tag = b"\x11\x22\x33\x44"
    mark = b"\x14\x00\x06\x00\x08\x00"
    out = bytearray()
    for name, blob in streams.items():
        co = zlib.compressobj(9, zlib.DEFLATED, -15)
        data = co.compress(blob) + co.flush()
        nm = bytes(((b << 4) | (b >> 4)) & 0xFF for b in name.encode("latin-1"))
        out += tag + mark + struct.pack("<IIIII", 0, 0, len(data), len(blob), len(nm)) + nm + data
    return bytes(out)


def test_mo_boss_c_is_a_boss_not_a_tbd():
    """ampoule.SLDPRT (a GitHub-issue part) carries its last feature, a boss extrude, under its
    own class moBoss_c rather than moExtrusion_c, while KeyWords names the same record
    <Extrusion Name="Extrusion2"> with a D1 of 10: it decodes as that boss at that depth, not as
    a TBD (issue #3)."""
    import struct
    import tempfile
    from sw2sc.swfile import SwFile
    # the record stream: a start number, then moBoss_c brought in as a new class, then the
    # record's own data: a node tag, FF FE FF, the name's length and its UTF-16 name
    s = (struct.pack("<I", 100) + b"\x00\x00" + b"\xff\xff" + struct.pack("<H", 1) +
         struct.pack("<H", 8) + b"moBoss_c" + b"\x00\x81" + b"\xff\xfe\xff" +
         bytes([len("Extrusion2")]) + "Extrusion2".encode("utf-16le") +
         bytes(8) + struct.pack("<H", 68))  # the zero/flag bytes and id a real record carries
    kw = (b'<FeatureSet><Extrusion id="68" Name="Extrusion2">'
          b'<Dimension Name="D1">10</Dimension></Extrusion></FeatureSet>')
    fd, path = tempfile.mkstemp(suffix=".SLDPRT")
    with os.fdopen(fd, "wb") as fh:
        fh.write(_v2015_file({"Contents/Config-0-ResolvedFeatures": s, "swXmlContents/KeyWords": kw}))
    try:
        feats = features.read(SwFile(path))
    finally:
        os.unlink(path)
    assert feats is not None and len(feats) == 1
    assert feats[0].name == "Extrusion2"
    # the boss branch ran: it took the depth from KeyWords' D1 (the tbd fallback reads none) and
    # set the profile it then couldn't find, because this stream holds no sketch record
    assert feats[0].depth_mm == 10.0
    assert feats[0].reason == "the sketch it uses wasn't found"


def test_the_issue_part_decodes_its_mo_boss():
    """The part GitHub issue #3 was filed against, read end to end: its last feature, a boss
    extrude stored as moBoss_c, decodes as that boss at its KeyWords depth. Skipped where the
    file isn't on this PC (it came from the issue's attachment, not the corpus)."""
    from sw2sc.swfile import SwFile
    path = os.environ.get("SW2SC_AMPOULE", "samples/ampoule.SLDPRT")
    if not os.path.isfile(path):
        raise unittest.SkipTest("ampoule.SLDPRT not on this PC (issue attachment, not corpus)")
    feats = features.read(SwFile(path))
    assert feats is not None
    f = next(x for x in feats if x.name == "Extrusion2")
    assert f.kind == "boss"
    assert f.depth_mm is not None and abs(f.depth_mm - 10.0) < 1e-6
    # its two length parameters carry opposing signed depth echoes: the both-ways signal the file
    # states, which the rebuild's symmetric extent turns into the pins' y +/-10 mm (measured)
    assert f.both_ways
    sides = {nm: (sg, mm) for nm, sg, mm in f.depth_sides_mm}
    assert set(sides) == {"D1", "D2"}
    assert sides["D1"][0] == 1 and sides["D2"][0] == -1
    assert all(abs(mm - 10.0) < 1e-9 for _, mm in sides.values())
    design = features.design("case", feats, {})
    for item in design["features"]:
        if item["type"] == "sketch":
            ids = [c["id"] for c in item["sketch"]["curves"]]
            assert len(ids) == len(set(ids))
    assert design["features"][-2]["plane"]["plane"]["y_dir"] == [0, 0, 1]
    assert design["features"][-1]["extent"]["direction"] == "symmetric"
    assert next(p["expr"] for p in design["params"] if p["name"] == "Extrusion2_D1") == "20.0"


# --- both-ways extrude detection (ampoule's Extrusion2: D1 +10 mm, D2 -10 mm, no end spec) -----
def _length_record(name, value, echo=None, pad_to=623):
    """Bytes of a moLengthParameter_c record the production parsers read back, laid out as the
    file lays them out: the value double where _param_value finds it, then the padding a real
    feature-depth record carries up to `pad_to` bytes, with the record's signed depth echo at
    data+89 where ampoule's sit (echo None: the record keeps no signed copy, as most do)."""
    import struct
    enc = name.encode("utf-16le")
    head = (b"\x00\x00" + b"\x81\xff" + b"\xff\xfe\xff" + bytes([len(name)]) + enc +
            bytes(8) + b"\xff" * 4 + bytes(4) + b"\x00\x00" + struct.pack("<d", value))
    body = bytearray(head + bytes(max(0, pad_to - len(head))))
    if echo is not None and 91 + 8 <= pad_to:
        struct.pack_into("<d", body, 91, echo)   # data+89: the record's own tag takes 2 bytes
    return bytes(body)


def _depth_sides_case(*specs):
    """A feature record slot followed by the length records given as (name, value, echo[, pad_to])
    specs, as _depth_sides reads them."""
    from sw2sc import archive
    b = b"\x00" * 4
    recs = [archive.Record(offset=0, number=0, cls="moExtrusion_c", new_class=False)]
    for i, spec in enumerate(specs):
        recs.append(archive.Record(offset=len(b), number=i + 1, cls="moLengthParameter_c", new_class=False))
        b += _length_record(spec[0], spec[1], spec[2], *(spec[3:]))
    return b, recs, 0, len(b)


def test_opposing_signed_depths_are_the_both_ways_signal():
    # ampoule's Extrusion2 as the file stores it: D1 +0.01 m, D2 -0.01 m (metres in the records)
    b, recs, k, end = _depth_sides_case(("D1", 0.01, 0.01), ("D2", 0.01, -0.01))
    assert features._depth_sides(b, recs, k, end) == [("D1", 1, 10.0), ("D2", -1, 10.0)]


def test_blind_second_direction_from_issue_6():
    from sw2sc.swfile import SwFile
    path = os.environ.get("SW2SC_T06", "samples/t06.SLDPRT")
    if not os.path.isfile(path):
        raise unittest.SkipTest("T06 issue attachment not on this PC")
    feats = features.read(SwFile(path))
    boss = next(f for f in feats if f.kind == "boss")
    assert boss.end_type == 0 and boss.both_ways
    assert boss.depth_sides_mm == [("D1", 1, 10.0), ("D2", -1, 4.0)]
    design = features.design("case", feats, {})
    extent = design["features"][-1]["extent"]
    assert extent["direction"] == "positive"
    params = {p["name"]: p["expr"] for p in design["params"]}
    assert params[extent["distance"]] == "10.0"
    assert params[extent["distance2"]] == "4.0"


def test_unequal_both_ways_preserve_second_distance():
    boss = features.Feature("boss", "B", 1, features.BOSS, depth_mm=10.0, both_ways=True,
                            depth_sides_mm=[("D1", 1, 10.0), ("D2", -1, 4.0)])
    for direction in ("positive", "negative"):
        extent = features.extrude_feature(boss, 2, 1, direction, "new_body")["extent"]
        assert extent["distance2"] == "4.0"
    assert "distance2" not in features.extrude_feature(boss, 2, 1, "symmetric", "new_body")["extent"]


def test_equal_values_without_signed_echoes_are_not_the_signal():
    # the value-equality guess fired here; the file says nothing about direction (a thin
    # extrude's D5 wall can equal its D1 depth, and no record keeps a signed copy)
    b, recs, k, end = _depth_sides_case(("D1", 0.00175, None), ("D5", 0.00175, None))
    assert features._depth_sides(b, recs, k, end) == []


def test_echoes_of_the_same_sign_are_one_direction():
    b, recs, k, end = _depth_sides_case(("D3", 0.00635, -0.00635), ("D4", 0.00035, -0.00035))
    assert features._depth_sides(b, recs, k, end) == []


def test_a_single_length_is_not_a_signal():
    b, recs, k, end = _depth_sides_case(("D1", 0.015, -0.015))
    assert features._depth_sides(b, recs, k, end) == []


def test_an_echo_of_another_magnitude_is_not_a_depth():
    b, recs, k, end = _depth_sides_case(("D1", 0.01, 0.02), ("D2", 0.01, -0.02))
    assert features._depth_sides(b, recs, k, end) == []


def test_small_records_are_sketch_dimensions_not_depths():
    # 71-byte dimension records are a sketch's, not a feature depth's: the size gate stops them
    b, recs, k, end = _depth_sides_case(("D1", 0.044, None, 73), ("D2", 0.044, None, 73))
    assert features._depth_sides(b, recs, k, end) == []


def test_lengths_out_of_range_do_not_count():
    # a zero and a 200 m record are not depths: neither side is read
    b, recs, k, end = _depth_sides_case(("D0", 0.0, 0.0), ("D1", 200.0, -200.0))
    assert features._depth_sides(b, recs, k, end) == []


def test_one_name_counts_once():
    # the readings are told apart by name: two records under one name are a single reading
    b, recs, k, end = _depth_sides_case(("D1", 0.01, 0.01), ("D1", 0.01, -0.01))
    assert features._depth_sides(b, recs, k, end) == []   # the first record's sign stands alone


def test_recovered_line_can_end_at_implicit_origin():
    for line in [(2, 0), (0, 2)]:
        sk = sketch({2: (5, 0)}, lines=[line])
        sk.construction.add(0)
        written = features.sketch_feature(sk, 1)["sketch"]
        assert sk.points[0] == (0.0, 0.0)
        assert sk.point_order == [2]
        assert len(written["points"]) == 2
        assert written["points"][0]["fixed"]
        assert 0 in (written["curves"][0]["a"], written["curves"][0]["b"])


def test_horizontal_relation_tolerance_is_in_metres():
    for rise_mm, accepted in [(0.04, True), (0.06, False), (4.0, False)]:
        sk = sketch({1: (0, 0), 2: (5, rise_mm)}, lines=[(1, 2)])
        sk.curve_of = {("line", 1): "l1"}
        sk.relations = [(4, [[("line", 1)]])]
        cons = features.sketch_feature(sk, 1)["sketch"]["constraints"]
        assert bool(cons) == accepted


def test_origin_distance_ignores_coincident_points():
    for a, b in [(5, 6), (6, 5)]:
        sk = sketch({a: (0, 0), b: (0, 0), 2: (5, 0)}, circles=[(2, 0.002)])
        sk.curve_of = {("arc", 7): "c1"}
        sk.dims = [("D8", "sgPntPntDist", 0.005, [("sgArcHandle", 7), ("sgLineHandle", 0)])]
        c = features.sketch_feature(sk, 1)["sketch"]["constraints"][0]
        assert c["type"] == "distance" and c["p"] == 0 and c["q"] != 0


def test_default_boss_preserves_signed_depths_and_explicit_choices():
    sk = sketch({2: (5, 0)}, circles=[(2, 0.002)])
    profile = features.Feature("sketch", "S", 0, features.SKETCH, sketch=sk)
    boss = features.Feature("boss", "B", 1, features.BOSS, profile="S", depth_mm=10.0,
                            both_ways=True, depth_sides_mm=[("D1", 1, 10.0), ("D2", -1, 10.0)])
    for choices, direction, length in [({}, "symmetric", "20.0"), ({"B": ("negative", "new_body")}, "negative", "10.0")]:
        d = features.design("case", [profile, boss], choices)
        assert d["features"][-1]["extent"]["direction"] == direction
        assert d["params"][0]["expr"] == length


def test_doubled_span_is_for_both_ways_bosses_only():
    from sw2sc import verify
    boss = features.Feature("boss", "B", 1, features.BOSS, depth_mm=10.0)
    boss.both_ways = True
    boss.depth_sides_mm = [("D1", 1, 10.0), ("D2", -1, 10.0)]
    assert verify._both_ways_spans(boss) == {"symmetric": 20.0}   # the total, reached each way
    unequal = features.Feature("boss", "B", 1, features.BOSS, depth_mm=10.0)
    unequal.both_ways = True
    unequal.depth_sides_mm = [("D1", 1, 10.0), ("D2", -1, 4.0)]
    assert verify._both_ways_spans(unequal) is None   # a symmetric extent cannot place unequal sides
    cut = features.Feature("cut", "C", 2, features.CUT, depth_mm=10.0)
    cut.both_ways = True
    cut.depth_sides_mm = [("D1", 1, 10.0), ("D2", -1, 10.0)]
    assert verify._both_ways_spans(cut) is None                   # cuts keep the flag, unsearched
    boss.through_all = True
    assert verify._both_ways_spans(boss) is None
    boss.both_ways, boss.through_all = False, False
    assert verify._both_ways_spans(boss) is None
    boss.both_ways = True
    boss.depth_sides_mm = []
    assert verify._both_ways_spans(boss) is None                  # the flag without decoded sides
