import pytest
import struct
import unittest
from unittest import mock

from sw2sc import features, fillets, verify


def box_edges():
    """A 4-sided extrude (feature 2, sketch curves l1..l4, l1 meeting l2, l2 l3, l3 l4, l4 l1):
    its edges as SolidCraft names them."""
    names = []
    for a, b in (("l1", "l2"), ("l2", "l3"), ("l3", "l4"), ("l4", "l1")):
        names.append(f"F2:side:{a}|F2:side:{b}")
    for c in ("l1", "l2", "l3", "l4"):
        names += [f"F2:side:{c}|F2:top", f"F2:side:{c}|F2:start"]
    return [(fillets._faces(n), [0.0, 0.0, 0.0], n) for n in names]


class SolverTests(unittest.TestCase):
    def test_mapped_endpoint_faces_distinguish_sides_of_the_same_feature(self):
        from types import SimpleNamespace
        side = lambda fid, v: ("side", fid, v)
        end = lambda fid, v: ("end", fid, v)
        f = SimpleNamespace(edges=[(side(10, 1), end(10, 1))],
                            edge_ends=[(side(20, 1), side(30, 1))])
        base = (("side", 2, "l1"), ("end", 2, "top"))
        side1 = (("side", 4, "l1"), ("end", 2, "top"))
        side2 = (("side", 4, "l2"), ("end", 2, "top"))
        side3 = (("side", 6, "l1"), ("end", 2, "top"))
        edges = [(base, [5, 0, 0], "other"), (base, [25, 0, 0], "matching"),
                 (side2, [0, 1, 0], "other_start"), (side3, [10, 1, 0], "other_end"),
                 (side1, [20, 1, 0], "matching_end"), (side3, [30, 1, 0], "matching_start")]
        records = [{"name": n, "start": a, "end": b} for n, a, b in (
            ("other", [0, 0, 0], [10, 0, 0]), ("matching", [30, 0, 0], [20, 0, 0]),
            ("other_start", [0, 0, 0], [0, 2, 0]), ("other_end", [10, 0, 0], [10, 2, 0]),
            ("matching_end", [20, 0, 0], [20, 2, 0]), ("matching_start", [30, 0, 0], [30, 2, 0]))]
        mapping = {side(20, 1): ("side", 4, "l1"), side(30, 1): ("side", 6, "l1")}
        solutions = [([([0, 0, 0], n)], [mapping]) for n in ("other", "matching")]
        ranked = fillets._rank_by_edge_ends(solutions, f, {10: 2, 20: 4, 30: 6}, edges, records)
        self.assertEqual([s[0][0][1] for s in ranked], ["matching", "other"])

    def test_distinct_edges_precede_a_collapsed_endpoint_match(self):
        from types import SimpleNamespace
        side = lambda fid, v: ("side", fid, v)
        end = lambda fid, v: ("end", fid, v)
        f = SimpleNamespace(edges=[(side(10, 1), end(10, 1)), (side(10, 2), end(10, 1))],
                            edge_ends=[(side(20, 1), side(30, 1))] * 2)
        base = (("side", 2, "l1"), ("end", 2, "top"))
        cut1 = (("side", 4, "l1"), ("end", 2, "top"))
        cut2 = (("side", 6, "l1"), ("end", 2, "top"))
        edges = [(base, [5, 0, 10], "left"), (base, [20, 0, 10], "middle"),
                 (cut1, [10, 1, 10], "cut1a"), (cut1, [15, 1, 10], "cut1b"),
                 (cut2, [25, 1, 10], "cut2a")]
        records = [{"name": n, "start": a, "end": b} for n, a, b in (
            ("left", [0, 0, 10], [10, 0, 10]), ("middle", [25, 0, 10], [15, 0, 10]),
            ("cut1a", [10, 0, 10], [10, 2, 10]), ("cut1b", [15, 0, 10], [15, 2, 10]),
            ("cut2a", [25, 0, 10], [25, 2, 10]))]
        collapsed = ([([0, 0, 0], "middle"), ([0, 0, 0], "middle")], [])
        distinct = ([([0, 0, 0], "left"), ([0, 0, 0], "middle")], [])
        ranked = fillets._rank_by_edge_ends([collapsed, distinct], f, {10: 2, 20: 4, 30: 6}, edges, records)
        self.assertEqual(ranked, [distinct, collapsed])

    def test_endpoint_faces_rank_split_edges_before_other_pieces(self):
        import json
        import os
        import tempfile
        from sw2sc import verify
        from tests.test_features import sketch

        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")

        def rectangle(name, bounds, z, fid, kind):
            x0, y0, x1, y1 = bounds
            sk = sketch({1: (x0, y0), 2: (x1, y0), 3: (x1, y1), 4: (x0, y1)},
                        lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
            sk.planes = []
            sk.add_plane((features.FRONT, (0, 0, z/1000)), "test")
            sk.name = name + "Sketch"
            return [features.Feature("sketch", sk.name, 0, features.SKETCH, sketch=sk, fid=fid-1),
                    features.Feature(kind, name, 1, features.BOSS if kind == "boss" else features.CUT,
                                     profile=sk.name, depth_mm=10, fid=fid)]

        fs = (rectangle("Base", (0, 0, 40, 10), 0, 10, "boss") +
              rectangle("Cut1", (10, -2, 15, 5), 10, 20, "cut") +
              rectangle("Cut2", (25, -2, 30, 5), 10, 30, "cut"))
        choices = {"Cut1": ("negative", "cut"), "Cut2": ("negative", "cut")}
        prefix = features.design("Split", fs, choices)
        known = [{("side", 10, 1): ("side", 2, "l1")}]
        with tempfile.TemporaryDirectory() as tmp:
            edges = fillets.body_edges(prefix, cli, tmp)
            target = next((mid, name) for _fc, mid, name in edges if mid == [20, 0, 10])
            wrong = next((mid, name) for _fc, mid, name in edges if mid == [5, 0, 10])
            for kind, cls in (("fillet", features.FILLET), ("chamfer", features.CHAMFER)):
                with self.subTest(kind=kind):
                    f = features.Feature(kind, "Round", 0, cls, radius_mm=1, chamfer_deg=45, fid=40)
                    f.edges = [(("side", 10, 1), ("end", 10, 1))]
                    f.edge_ends = [(("side", 20, 1), ("side", 30, 1))]
                    candidates = fillets.candidates(prefix, f, fs, cli, tmp, known)
                    self.assertEqual(candidates[0][0][0][1], target[1])
                    self.assertIn(wrong[1], [name for picks, _maps in candidates for _mid, name in picks])
                    paths = [os.path.join(tmp, f"{n}.solidcraft") for n in ("ranked", "reference", "wrong")]
                    for path, pick in zip(paths, (candidates[0][0][0], target, wrong)):
                        d = features.design("Split", fs+[f], choices, None, True, {"Round": [pick]})
                        with open(path, "w", encoding="utf-8") as fh:
                            json.dump(d, fh)
                    self.assertTrue(verify.same_shape(cli, paths[1], paths[0]))
                    self.assertFalse(verify.same_shape(cli, paths[1], paths[2]))

    def test_merged_side_overlap_is_bounded_and_has_positive_length(self):
        def overlaps(a, b):
            return fillets._sweep_overlap(a, b, [30, 0, 0], [10, 0, 0], [0, 0, 1], [0, 1, 0], 0, 10)
        self.assertTrue(overlaps([0, 0, 10], [40, 0, 10]))
        self.assertTrue(overlaps([40, 0, 10], [0, 0, 10]))
        self.assertFalse(overlaps([0, 0, 10], [30, 0, 10]))
        self.assertFalse(overlaps([0, 1, 10], [40, 1, 10]))
        self.assertFalse(overlaps([30, 0, 11], [40, 0, 11]))
        self.assertTrue(overlaps([35, 0, -5], [35, 0, 15]))
        edge = {"start": [0, 0, 10], "end": [40, 0, 10], "mid": [20, 0, 10], "length": 40}
        self.assertIsNotNone(fillets._straight_edge(edge))
        self.assertIsNone(fillets._straight_edge(dict(edge, length=41)))
        self.assertIsNone(fillets._straight_edge(dict(edge, length=float("nan"))))

    def test_merged_cap_overlap_clips_to_convex_polygon(self):
        polygon = [[30, 0, 10], [40, 0, 10], [40, 10, 10], [30, 10, 10]]
        def overlaps(a, b, poly=polygon):
            return fillets._cap_overlap(a, b, poly, [0, 0, 1], [30, 0, 10])
        self.assertTrue(overlaps([0, 0, 10], [40, 0, 10]))
        self.assertTrue(overlaps([40, 0, 10], [0, 0, 10], polygon[::-1]))
        self.assertFalse(overlaps([0, 0, 10], [30, 0, 10]))
        self.assertFalse(overlaps([0, 11, 10], [40, 11, 10]))
        self.assertFalse(overlaps([30, 0, 11], [40, 0, 11]))
        self.assertTrue(overlaps([35, -5, 10], [35, 15, 10]))

    def test_joined_pad_edge_uses_bounded_source_faces(self):
        import json
        import os
        import tempfile
        from sw2sc import verify
        from tests.test_features import sketch

        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")

        def pads(spans):
            fs = []
            for i, (x, width) in enumerate(spans):
                s = sketch({1: (x, 0), 2: (x+width, 0), 3: (x+width, 10), 4: (x, 10)},
                           lines=[(1, 2), (2, 3), (3, 4), (4, 1)])
                s.name = f"Sketch{i+1}"
                fs.extend([features.Feature("sketch", s.name, 2*i, features.SKETCH, sketch=s, fid=10+2*i),
                           features.Feature("boss", f"Pad{i+1}", 2*i+1, features.BOSS,
                                            profile=s.name, depth_mm=10, fid=11+2*i)])
            return fs

        fs = pads([(0, 20), (20, 10), (30, 10)])
        prefix = features.design("Joined", fs, {})
        with tempfile.TemporaryDirectory() as tmp:
            records = []
            edges = fillets.body_edges(prefix, cli, tmp, [], records)
            faces = fillets.body_faces(prefix, cli, tmp)
            aliases = fillets._merged_face_edges(prefix, fs, edges, faces, {fs[-1].fid}, records)
            # The host names the entire straight edge after the first pad. Its
            # midpoint lies outside the last pad, but its last 10 mm overlap it.
            last = next(g for g in prefix["features"] if g["name"] == fs[-1].name)
            last_id = last["id"]
            selected = next((mid, name) for pair, mid, name in aliases
                            if ("side", last_id, "l1") in pair and ("end", last_id, "top") in pair)
            self.assertEqual(selected[0], [20, 0, 10])
            solutions = fillets.solve([(("side", fs[-1].fid, 1), ("end", fs[-1].fid, 1))],
                                      aliases + edges, {fs[-1].fid: last_id},
                                      {last_id: ["l1", "l2", "l3", "l4"]})
            self.assertIn(selected[1], [name for picks, _maps in solutions for _mid, name in picks])

            round_feature = features.Feature("fillet", "Round", 6, features.FILLET, radius_mm=2, fid=17)
            joined = features.design("Joined", fs+[round_feature], {}, None, True, {"Round": [selected]})
            ref_fs = pads([(0, 40)])
            ref_prefix = features.design("Reference", ref_fs, {})
            ref_edges = fillets.body_edges(ref_prefix, cli, tmp)
            ref_edge = next((mid, name) for pair, mid, name in ref_edges
                            if ("side", 2, "l1") in pair and ("end", 2, "top") in pair)
            reference = features.design("Reference", ref_fs+[round_feature], {}, None, True, {"Round": [ref_edge]})
            paths = [os.path.join(tmp, name) for name in ("joined.solidcraft", "reference.solidcraft")]
            for path, design in zip(paths, (joined, reference)):
                with open(path, "w", encoding="utf-8") as fh:
                    json.dump(design, fh)
            self.assertTrue(verify.same_shape(cli, paths[1], paths[0]))

    def test_merged_cap_requires_a_bounded_convex_loop_and_overlapping_edge(self):
        from types import SimpleNamespace
        design = {"features": [
            {"id": 2, "name": "First", "type": "extrude"},
            {"id": 3, "name": "Profile", "type": "sketch", "plane": {"type": "custom", "plane": {
                "origin": [10, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}},
             "sketch": {"points": [{"pos": p} for p in ([0, 0], [10, 0], [10, 10], [0, 10])],
                        "curves": [{"id": f"l{i+1}", "type": "line", "a": i, "b": (i+1)%4} for i in range(4)]}},
            {"id": 4, "name": "Pad", "type": "extrude", "operation": "join", "sketch": 3,
             "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]},
             "extent": {"convention": "total_distance", "direction": "positive", "distance": "10"}}]}
        feats = [SimpleNamespace(fid=40, name="Pad", kind="boss")]
        old, side = ("end", 2, "top"), ("side", 4, "l2")
        sc = [((old, side), [20, 5, 10], "edge")]
        face = {"name": "F2:top", "plane_normal": [0, 0, 1], "point": [5, 5, 10]}
        records = [{"name": "edge", "start": [20, 0, 10], "end": [20, 10, 10], "mid": [20, 5, 10], "length": 10}]
        aliases = fillets._merged_face_edges(design, feats, sc, [face], {40}, records)
        self.assertIn(((('end', 4, 'top'), side), [20, 5, 10], 'edge'), aliases)
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [face], {40},
                                                   [dict(records[0], start=[20, 10, 10], end=[20, 11, 10],
                                                         mid=[20, 10.5, 10], length=1)]), [])
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [face], {40},
                                                   [dict(records[0], length=12)]), [])
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [dict(face, point=[5, 5, 11])], {40}, records), [])
        design['features'][2]['profiles']['loops'].append(['l1', 'l2', 'l3', 'l4'])
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [face], {40}, records), [])

    def test_merged_side_requires_a_coplanar_face_and_bounded_sweep(self):
        from types import SimpleNamespace
        design = {"features": [
            {"id": 3, "name": "Profile", "type": "sketch",
             "plane": {"type": "custom", "plane": {"origin": [0, 0, 10], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}},
             "sketch": {"points": [{"pos": [10, 0]}, {"pos": [30, 0]}],
                        "curves": [{"id": "l1", "type": "line", "a": 0, "b": 1}]}},
            {"id": 4, "name": "Pad", "type": "extrude", "operation": "join", "sketch": 3,
             "profiles": {"type": "curves", "loops": [["l1"]]},
             "extent": {"convention": "total_distance", "direction": "positive", "distance": "Pad_D1"}}],
            "params": [{"name": "Pad_D1", "expr": "5"}]}
        feats = [SimpleNamespace(fid=40, name="Pad", kind="boss")]
        face = {"name": "F2:side:l1", "plane_normal": [0, -1, 0], "point": [10, 0, 5]}
        old, top = ("side", 2, "l1"), ("end", 4, "top")
        sc = [((old, top), [20, 0, 15], "merged"),
              ((old, top), [40, 0, 15], "outside"),
              ((old, top), [20, 0, 16], "above")]
        aliases = fillets._merged_face_edges(design, feats, sc, [face], {40})
        self.assertEqual(aliases, [((("side", 4, "l1"), top), [20, 0, 15], "merged")])
        found = fillets.solve([(("side", 40, 7), ("end", 40, 1))], aliases,
                              {40: 4}, {4: ["l1"]})
        self.assertEqual(found[0][0][0][1], "merged")
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [dict(face, point=[10, 1, 5])], {40}), [])
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [face], set()), [])
        design["features"][1]["profiles"]["loops"] = [["other"]]
        self.assertEqual(fillets._merged_face_edges(design, feats, sc, [face], {40}), [])

    def test_names_parse(self):
        self.assertEqual(fillets._faces("F2:side:l8#[F2:side:l25,F2:side:l7]|F2:start"),
                         (("side", 2, "l8"), ("end", 2, "start")))
        self.assertEqual(fillets._faces("F2:top|F3:blend(F2:side:l1|F2:side:l4)"),
                         (("end", 2, "top"), ("blend", 3, "F2:side:l1|F2:side:l4")))

    def test_corner_and_its_top_edge_share_an_entity(self):
        # SolidWorks: the corner between entities 7 and 8, and the top edge along entity 8
        sw = [(("side", 50, 7), ("side", 50, 8)), (("end", 50, 1), ("side", 50, 8))]
        sols = fillets.solve(sw, box_edges(), {50: 2}, {2: ["l1", "l2", "l3", "l4"]})
        self.assertTrue(sols)
        for edges, amaps in sols:
            corner, top = edges[0][1], edges[1][1]
            side = top.split("|")[0]                 # the top edge's side is one of the corner's
            self.assertIn(side, corner)

    def test_swapped_entities_both_kept(self):
        # one corner: entities 7/8 can be l1/l2 or l2/l1; a later fillet may need either
        sw = [(("side", 50, 7), ("side", 50, 8))]
        sols = fillets.solve(sw, box_edges(), {50: 2}, {2: ["l1", "l2", "l3", "l4"]})
        corner = [s for s in sols if s[0][0][1] == "F2:side:l1|F2:side:l2"][0]
        self.assertEqual(len(corner[1]), 2)

    def test_a_start_that_found_nothing_stands_for_those_that_differ_elsewhere(self):
        side = lambda fid, n: ("side", fid, n)
        face = lambda c: ("side", 2, c)
        solve = lambda known: fillets.solve([(side(50, 7), side(50, 8))], box_edges(), {50: 2},
                                            {2: ["l1", "l2", "l3", "l4"]}, known)
        apart = {side(50, 7): face("l1"), side(50, 8): face("l3")}      # two faces that don't meet
        elsewhere = {side(60, 1): ("side", 9, "l1")}
        self.assertEqual(solve([apart, {**apart, **elsewhere}]), [])
        # one that differs in a face the edge asks for is searched, and keeps all it had bound
        good = {side(50, 7): face("l1"), side(50, 8): face("l2"), **elsewhere}
        self.assertEqual(solve([apart, {**apart, **elsewhere}, good]), solve([good]))
        self.assertEqual(solve([good])[0][1], [good])
        # so is one where only another entity on one of the edge's faces differs
        held = {side(50, 7): face("l1"), side(50, 9): face("l2"), side(50, 10): face("l4")}
        free = {side(50, 7): face("l1"), side(50, 9): face("l2")}
        self.assertEqual(solve([held]), [])
        self.assertEqual(solve([held, free]), solve([free]))
        self.assertTrue(solve([free]))

    def test_the_edge_search_stops_when_the_time_is_up(self):
        side = lambda fid, n: ("side", fid, n)
        faces = [f"l{i}" for i in range(1, 10)]     # nine faces that all meet but for one pair short
        edges = [((side(2, a), side(2, b)), [0, 0, 0], f"F2:side:{a}|F2:side:{b}")
                 for i, a in enumerate(faces) for b in faces[i + 1:]]
        asked = [(side(50, i), side(50, i + 1)) for i in range(12)]     # twelve entities, nine faces
        looks = []

        def past(after):
            looks.append(1)
            return len(looks) > after
        solve = lambda: fillets.solve(asked, edges, {50: 2}, {2: faces})
        with mock.patch.object(verify, "past_deadline", lambda: past(0)):
            self.assertEqual(solve(), [])
        self.assertEqual(len(looks), 1)
        looks.clear()
        with mock.patch.object(verify, "past_deadline", lambda: past(5)):
            self.assertEqual(solve(), [])
        self.assertEqual(len(looks), 6)     # it doesn't go on after the clock said so

    def test_an_edge_that_can_be_none_ends_the_search_at_once(self):
        side = lambda fid, n: ("side", fid, n)
        sw = [(side(50, 7), side(50, 8)), (side(99, 1), side(50, 7))]       # feature 99 isn't built
        args = (sw, box_edges(), {50: 2}, {2: ["l1", "l2", "l3", "l4"]})
        with mock.patch.object(fillets.re, "finditer", side_effect=AssertionError("it went on")):
            self.assertEqual(fillets.solve(*args), [])
        self.assertTrue(fillets.solve(*args, max_skip=1))

    def test_impossible_selection_finds_nothing(self):
        # three side faces can't all meet the same entity's face on a 4-sided box... twice over
        sw = [(("side", 50, 7), ("side", 50, 8)), (("side", 50, 8), ("side", 50, 9)),
              (("side", 50, 9), ("side", 50, 7))]
        self.assertEqual(fillets.solve(sw, box_edges(), {50: 2}, {2: ["l1", "l2", "l3", "l4"]}), [])

    def test_missing_edges_are_only_omitted_in_partial_search(self):
        side = lambda n: ("side", 50, n)
        sw = [(side(7), side(8)), (("end", 50, 1), side(8)),
              (("side", 99, 1), ("side", 99, 2)), (("side", 99, 3), ("side", 99, 4))]
        args = (sw, box_edges(), {50: 2}, {2: ["l1", "l2", "l3", "l4"]})
        self.assertEqual(fillets.solve(*args), [])
        self.assertEqual(fillets.solve(*args, max_skip=1), [])
        partial = fillets.solve(*args, max_skip=2)
        self.assertTrue(partial)
        self.assertTrue(all(len(edges) == 2 for edges, _maps in partial))
        self.assertTrue(fillets._partial_solutions(*args, None, {}, [], box_edges()))
        self.assertEqual(fillets._partial_solutions(sw[:2], *args[1:], None, {}, [], box_edges()), [])

    def test_edge_group_allows_wide_reference_spacing(self):
        b = bytearray(300)
        b[10:18] = features._GROUP_HEAD
        raw = [(1, 2, 3, 4, o) for o in (40, 84, 128, 178)]
        self.assertEqual(features._edge_groups(b, raw, 0, len(b)), raw)

    def test_edge_group_skips_a_header_shaped_reference_prefix(self):
        b = bytearray(300)
        b[10:18] = features._GROUP_HEAD
        b[100:108] = features._GROUP_HEAD
        raw = [(1, 2, 3, 4, o) for o in (130, 174, 218, 262)]
        self.assertEqual(features._edge_groups(b, [(9, 9, 9, 9, 12)] + raw, 0, len(b)), raw)


class FilletWriterTests(unittest.TestCase):
    def test_only_the_file_selected_edges_are_blended(self):
        feats = [features.Feature("fillet", "Fillet1", 0, features.FILLET, radius_mm=0.15)]
        picked = {"Fillet1": [([0, 0, 0], "edge")]}
        design = features.design("Part", feats, {}, None, True, picked)
        self.assertIs(design["features"][-1]["tangent_chain"], False)


class RecordTests(unittest.TestCase):
    @staticmethod
    def ref(feature, value, tail=0):
        return b"\x01\x80\0\0\x02\x80\0\0" + struct.pack("<IIII", feature, 0, value, tail)

    def test_variable_fillet_requires_complete_numbered_face_groups(self):
        ref = self.ref
        data = ref(20, 1) + ref(8, 3) + ref(8, 4) + ref(20, 2) + ref(8, 5) + ref(9, 1)
        groups = features._variable_edge_refs(data, [], 0, len(data), 20, {8, 9, 20}, 2)
        self.assertEqual([(n, a[1:], b[1:]) for n, a, b in groups],
                         [(1, (8, 3), (8, 4)), (2, (8, 5), (9, 1))])
        self.assertEqual(features._variable_edge_refs(data, [], 0, len(data) - 1, 20, {8, 9, 20}, 2), [])
        duplicate = ref(20, 1) + ref(8, 3) + ref(8, 4) + ref(20, 1) + ref(8, 5) + ref(9, 1)
        self.assertEqual(features._variable_edge_refs(duplicate, [], 0, len(duplicate), 20, {8, 9, 20}, 2), [])

    def test_radius_points_require_matching_value_and_repeated_position(self):
        name, radius = "R1", 0.8
        tag = b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
        record = bytearray(101)
        record[8:12] = b"\xff" * 4
        record[16:22] = b"\xff\xfe\xff\0\0\0"
        struct.pack_into("<d", record, 22, radius / 1000)
        for at in (53, 77):
            struct.pack_into("<3d", record, at, 0.01, 0.02, 0.03)
        data = tag + record
        self.assertEqual(features._variable_radius_points(data, 0, len(data), [(name, radius)]),
                         [(name, (0.01, 0.02, 0.03))])
        record[77] ^= 1
        data = tag + record
        self.assertEqual(features._variable_radius_points(data, 0, len(data), [(name, radius)]), [])

    def test_radius_object_requires_a_saved_fillet_type(self):
        self.assertTrue(features._is_fillet_class(features.FILLET, None))
        self.assertTrue(features._is_fillet_class("edgeRadiusObject_c", "Fillet"))
        self.assertFalse(features._is_fillet_class("edgeRadiusObject_c", "Chamfer"))


if __name__ == "__main__":
    unittest.main()


def test_a_plates_holes_and_slots_are_matched_with_their_like(monkeypatch):
    """A plate's outline, its slots and its holes, all rounded at once: the holes are found among
    the closed curves and the slots among the outlines of four, not tried on the plate's outline first."""
    from sw2sc import fillets, verify
    loops = [list(range(1, 11)), [11, 12, 13, 14], [15, 16, 17, 18], [19], [20], [21]]
    asked, ends, body = [], [], []
    side = lambda v: ("side", 50, v)  # noqa: E731
    for v, name in ((0, "top"), (1, "bottom")):
        for ring in reversed(loops):   # (the holes come first in SolidWorks' list, last in the body's)
            for i, s in enumerate(ring):
                asked.append((("end", 50, v), side(s)))
                ends.append((side(ring[i - 1]), side(ring[(i + 1) % len(ring)])))
        body += [((("end", 2, name), ("side", 2, f"l{s}")), [0, 0, 0], f"F2:{name}|F2:side:l{s}") for s in range(1, 22)]
    both = body + [((("side", 2, f"l{s}"), ("side", 2, f"l{ring[(i + 1) % len(ring)]}")), [0, 0, 0], f"F2:side:l{s}|F2:side:l{i}+")
                   for ring in loops if len(ring) > 1 for i, s in enumerate(ring)]
    looks = []
    monkeypatch.setattr(verify, "past_deadline", lambda: looks.append(1) or len(looks) > 40)
    found = fillets.solve(asked, body, {50: 2}, {2: [f"l{k}" for k in range(1, 22)]}, ends=ends, all_edges=both)
    assert found and len(found[0][0]) == 42


def test_a_round_on_copied_faces_is_offered_their_edges(monkeypatch):
    """A round can name the faces a mirror or pattern copied, each a side of that mirror or pattern."""
    from sw2sc import fillets
    from sw2sc.features import Feature
    pair = fillets._faces
    assert pair("F4:start|F8:side:l4#[F2:top]@F9.1#[F4:top]") == (("end", 4, "start"), ("side", 9, "F8:side:l4#[F2:top]@1"))
    assert pair("F8:start@F9.2|F31:point:p1:bore:side:1@F8.1@F9.2~2")[1] == ("side", 9, "F31:point:p1:bore:side:1@F8.1@2")
    # (a face beside a copied one is its own)
    assert pair("F4:start#[F13:side:c2@F15.1]|F4:side:l1")[0] == ("end", 4, "start")
    names = ["F4:top|F4:side:l1", "F4:top|F8:side:l1@F9.1", "F4:top|F8:side:l2@F9.1", "F8:side:l1@F9.1|F8:side:l2@F9.1", "F8:side:l1@F9.1|F8:side:l3@F9.1"]
    edges = [(pair(n), [0, 0, 0], n) for n in names]
    monkeypatch.setattr(fillets, "body_edges", lambda _p, _c, _t, raw, _r: raw.extend((e[1], e[2]) for e in edges) or edges)
    monkeypatch.setattr(fillets, "body_faces", lambda *_a: [])
    monkeypatch.setattr(fillets, "_smooth_pairs", lambda _p: set())
    def feat(kind, name, fid):
        f = Feature(kind, name, 0, "")
        f.fid = fid
        return f
    round_, cap = feat("fillet", "Fillet1", 70), ("end", 40, 1)
    copy, own = ("side", 50, 33333), ("side", 45, 1)     # (one number for every face copied)
    round_.edges = [(copy, copy), (own, copy), (cap, copy)]
    round_.edge_ends = [(cap, cap), (cap, cap), (copy, copy)]
    prefix = {"features": [{"id": 4, "name": "Boss", "type": "extrude"}, {"id": 8, "name": "Cut", "type": "extrude"},
                           {"id": 9, "name": "Mirror", "type": "mirror", "features": [8]}]}
    found = fillets.candidates(prefix, round_, [feat("boss", "Boss", 40), feat("cut", "Cut", 45), feat("mirror", "Mirror", 50)], None, None)
    assert sorted(sorted(n for _m, n in s[0]) for s in found) == [[names[1], *names[3:]], [names[2], *names[3:]]]


def test_an_edge_in_two_pieces_can_be_one_whole_edge():
    """SolidWorks has a rim in two pieces between the same faces where SolidCraft has it whole."""
    from sw2sc import fillets
    cap, side = ("end", 50, 1), ("side", 50, 3)
    rim = lambda n: ((("end", 2, "top"), ("side", 2, "l1")), [n, 0, 0], f"F2:side:l1|F2:top~{n}")  # noqa: E731
    solve = lambda body: [[n for _m, n in s[0]] for s in fillets.solve([(cap, side), (side, cap)], body, {50: 2}, {2: ["l1"]})]  # noqa: E731
    assert solve([rim(1)]) == [["F2:side:l1|F2:top~1"] * 2]
    assert solve([rim(1), rim(2)])[0] == ["F2:side:l1|F2:top~1", "F2:side:l1|F2:top~2"]     # both where there are two


def test_a_round_is_searched_again_without_the_earlier_faces(monkeypatch):
    """What earlier rounds took the faces for, and what the sketch draws smooth, are given up where
    they leave no edge for this one."""
    from sw2sc import fillets
    from sw2sc.features import Feature
    names = ["F4:side:l1|F4:side:l2", "F4:side:l2|F4:side:l3"]
    edges = [(fillets._faces(n), [0, 0, 0], n) for n in names]
    monkeypatch.setattr(fillets, "body_edges", lambda _p, _c, _t, raw, _r: raw.extend((e[1], e[2]) for e in edges) or edges)
    boss, round_ = Feature("boss", "Boss", 0, ""), Feature("fillet", "Fillet1", 1, "")
    boss.fid, round_.fid = 40, 70
    sides = [("side", 40, v) for v in range(3)]
    round_.edges = [(sides[0], sides[1])]
    prefix = {"features": [{"id": 3, "type": "sketch", "name": "S", "sketch": {"curves": [{"id": f"l{k}"} for k in (1, 2, 3)]}},
                           {"id": 4, "name": "Boss", "type": "extrude", "sketch": 3}]}
    wrong = [{sides[0]: ("side", 4, "l1"), sides[1]: ("side", 4, "l3")}]
    found = lambda known=None: {n for s in fillets.candidates(prefix, round_, [boss], None, None, known) for _m, n in s[0]}  # noqa: E731
    monkeypatch.setattr(fillets, "_smooth_pairs", lambda _p: {(4, frozenset(("l1", "l2")))})
    assert found() == {names[1]}
    assert found(wrong) == {names[1]}
    monkeypatch.setattr(fillets, "_smooth_pairs", lambda _p: {(4, frozenset(p)) for p in (("l1", "l2"), ("l2", "l3"))})
    assert found() == set(names)


@pytest.mark.parametrize("at, size, caps", [(20, 10, 1), (2, 5, 0)])
def test_a_pad_of_two_outlines_has_a_cap_on_each(at, size, caps):
    """A pad of two outlines side by side has two bounded caps; one within the other is a hole."""
    from types import SimpleNamespace
    from sw2sc import fillets
    points = [{"pos": p} for x, s in ((0, 10), (at, size)) for p in ([x, x / 10], [x + s, x / 10], [x + s, x / 10 + s], [x, x / 10 + s])]
    curves = [{"id": f"l{i + 1}", "type": "line", "a": i, "b": i // 4 * 4 + (i + 1) % 4} for i in range(8)]
    design = {"features": [
        {"id": 2, "name": "First", "type": "extrude"},
        {"id": 3, "name": "Profile", "type": "sketch", "sketch": {"points": points, "curves": curves},
         "plane": {"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}},
        {"id": 4, "name": "Pad", "type": "extrude", "operation": "join", "sketch": 3,
         "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"], ["l5", "l6", "l7", "l8"]]},
         "extent": {"convention": "total_distance", "direction": "positive", "distance": "10"}}]}
    sc = [((("end", 2, "top"), ("side", 4, "l2")), [10, 5, 10], "edge")]
    records = [{"name": "edge", "start": [10, 0, 10], "end": [10, 10, 10], "mid": [10, 5, 10], "length": 10}]
    face = {"name": "F2:top", "plane_normal": [0, 0, 1], "point": [5, 5, 10]}
    assert len(fillets._merged_face_edges(design, [SimpleNamespace(fid=40, name="Pad", kind="boss")], sc, [face], {40}, records)) == caps
