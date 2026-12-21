"""Sheet record layouts built from synthetic dimensions and face references."""
import struct
import unittest

from sw2sc import features, sheetread


def keyword(name, dims):
    body = "".join(f'<Dimension Name="{k}">{v}</Dimension>' for k, v in dims)
    return f'<Keywords><Feature Name="{name}">{body}</Feature></Keywords>'


def read(cls, dims=(), out=(), sketch=None, data=b"", tags=None):
    return sheetread.read(cls, "feature", 0, len(data), data, [None],
                          keyword("feature", dims), list(out), sketch, tags)


class SheetReadTests(unittest.TestCase):
    def test_edge_record_range_includes_its_profile_and_bends(self):
        def record(cls, offset):
            return (0, type("Record", (), {"cls": cls, "offset": offset})(), cls)
        named = [record("moEdgeFlange_c", 0), record("moProfileFeature_c", 10),
                 record("moOneBend_c", 20), record("moProfileFeature_c", 30),
                 record("moExtrusion_c", 40)]
        self.assertEqual(sheetread.edge_stop(named, 0, 50), 30)
        self.assertEqual(sheetread.edge_stop(named[:3], 0, 50), 50)

    def test_own_dimensions_do_not_bleed_from_empty_feature(self):
        kw = ('<Keywords><Feature Name="empty"/><Feature Name="other">'
              '<Dimension Name="D1">12</Dimension></Feature></Keywords>')
        self.assertEqual(sheetread.own_dims(kw, "empty"), [])
        self.assertEqual(sheetread.own_dims(kw, "other"), [("D1", "12")])

    def test_rule_and_body_settings_are_kept_separately_when_different(self):
        rule = read("moTemplateSheetMetal_c", [("Thickness", "2"), ("D1", "R3"), ("D2", "0.42")])
        self.assertEqual(rule.kind, "sheetrule")
        self.assertEqual(rule.rule, {"thickness": 2., "bend_radius": 3., "k_factor": 0.42})
        body = read("moSheetMetal_c", [("D1", "2.5"), ("D2", "R4")], [rule])
        self.assertEqual(body.kind, "absorbed")
        self.assertEqual(rule.alt_thin_mm, 2.)
        self.assertEqual(rule.rule, {"thickness": 2.5, "bend_radius": 4., "k_factor": 0.42})
        missing = read("moTemplateSheetMetal_c", [("Thickness", "2")])
        self.assertEqual(missing.kind, "tbd")
        self.assertIsNone(missing.rule)
        old = read("moSheetMetal_c", [("D1", "2"), ("D2", "R3")])
        self.assertEqual((old.kind, old.thin_mm, old.radius_mm), ("sheetrule", 2., 3.))

    def test_base_profile_can_be_closed_without_a_depth(self):
        sk = features.Feature("sketch", "profile", 0, "moProfileFeature_c")
        base = read("moSMBaseFlange_c", sketch=sk)
        self.assertEqual((base.kind, base.profile, base.depth_mm), ("sheetbase", "profile", None))
        tab = read("moSMBaseFlange_c", [("D1", "8")], [base], sk)
        self.assertEqual((tab.kind, tab.depth_mm), ("sheettab", 8.))
        blocked = read("moSMBaseFlange_c", out=[features.Feature("boss", "solid", 0, "boss")], sketch=sk)
        self.assertEqual(blocked.kind, "tbd")

    def test_edge_reads_only_named_face_pair(self):
        def face(tag, fid, value):
            return struct.pack("<HHHHIIII", tag, 0, 0x8009, 0, fid, 0, value, 0)

        data = face(0x8001, 42, 1) + face(0x8002, 42, 2)
        sheet = features.Feature("sheetedge", "sheet", 0, "moEdgeFlange_c", fid=42)
        tags = {0x8001: "moThinOffsetSurfIdRep_c", 0x8002: "moThinClosingSurfIdRep_c"}
        edge = read("moEdgeFlange_c", [("D2", "90°"), ("D7", "10")], [sheet], data=data, tags=tags)
        self.assertEqual(edge.kind, "sheetedge")
        self.assertEqual(edge.edges, [(("side", 42, 1), ("end", 42, 2))])
        self.assertEqual(edge.hole["edge_at"], "closing")
        self.assertEqual(edge.depth_mm, 10.)
        self.assertEqual(edge.angle_deg, 90.)
        self.assertEqual(read("moEdgeFlange_c", [("D2", "90°"), ("D7", "10")]).kind, "tbd")

    def test_fold_corner_and_thicken_require_supported_evidence(self):
        sk = features.Sketch("line", 0)
        sk.lines = [(1, 2)]
        profile = features.Feature("sketch", "line", 0, "moProfileFeature_c", sketch=sk)
        fold = read("moSM3dBend_c", [("D1", "45°"), ("D2", "R2")], sketch=profile)
        self.assertEqual((fold.kind, fold.profile, fold.angle_deg, fold.radius_mm), ("sheetfold", "line", 45., 2.))
        sk.construction.add(0)
        self.assertEqual(read("moSM3dBend_c", [("D1", "45°")], sketch=profile).kind, "tbd")
        corner = read("moBreakCornerFeat_c", [("D1", "2")])
        self.assertEqual((corner.kind, corner.radius_mm, corner.chamfer_deg), ("sheetcorner", 2., 45))
        self.assertEqual(read("moThicken_c", [("D1", "3")]).kind, "tbd")
        self.assertEqual(read("moThicken_c").kind, "thicken")
        self.assertEqual(read("moSolidToSheetMetal_c").kind, "tbd")

    def test_finalize_adds_face_plane_turns_and_absorbs_edge_profiles(self):
        sk = features.Sketch("profile", 0)
        axes = ((1., 0., 0.), (0., 1., 0.), (0., 0., 1.))
        sk.add_plane((axes, (0., 0., 0.)), "face it is on")
        f = features.Feature("sketch", "profile", 0, "moProfileFeature_c", sketch=sk)
        base = features.Feature("sheetbase", "base", 0, "moSMBaseFlange_c")
        sheetread.finalize([base, f])
        self.assertEqual(len(sk.planes), 2)
        self.assertEqual(sk.planes[1][0][0], (-1., -0., -0.))
        edge = features.Feature("sheetedge", "edge", 0, "moEdgeFlange_c")
        sheetread.finalize([base, edge, f])
        self.assertEqual(f.kind, "absorbed")


if __name__ == "__main__":
    unittest.main()
