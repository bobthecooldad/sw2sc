"""Synthetic source and copy selection for pattern and mirror searches."""
import json
import pathlib
import tempfile
import unittest

from sw2sc import design
from sw2sc import features, verify


def feature(kind, name, sources=()):
    return features.Feature(kind, name, 0, kind, sources=list(sources))


class PatternSearchAlignmentTests(unittest.TestCase):
    def test_body_mirror_precedes_feature_guesses(self):
        built = [feature("boss", "base"), feature("cut", "cut")]
        body = features.Feature("mirror", "mirror", 0, "moMirrorSolid_c")
        patterned = features.Feature("mirror", "mirror", 0, "moMirrorPattern_c")
        body_targets = verify._mirror_targets(body, built)
        feature_targets = verify._mirror_targets(patterned, built)
        self.assertEqual(body_targets[0], "body")
        self.assertEqual(feature_targets[0], ("cut",))
        self.assertIn(("cut",), body_targets)
        self.assertIn("body", feature_targets)

    def test_body_mirror_matches_independent_solid(self):
        cli = verify.find_cli()
        if not cli:
            self.skipTest("solidcraft-cli not found")

        def rectangle(name, bounds, z, fid, kind):
            x, y, xx, yy = bounds
            sketch = features.Sketch(name + "Sketch", 0)
            sketch.points = {1: (x / 1000, y / 1000), 2: (xx / 1000, y / 1000),
                             3: (xx / 1000, yy / 1000), 4: (x / 1000, yy / 1000)}
            sketch.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
            sketch.add_plane((features.FRONT, (0, 0, z / 1000)), "test")
            return [features.Feature("sketch", sketch.name, 0, features.SKETCH, sketch=sketch, fid=fid - 1),
                    features.Feature(kind, name, 1, features.BOSS if kind == "boss" else features.CUT,
                                     profile=sketch.name, depth_mm=4, fid=fid)]

        base = rectangle("Base", (0, 0, 10, 6), 0, 10, "boss")
        cut = rectangle("Cut", (2, 2, 4, 4), 4, 20, "cut")
        mirror = features.Feature("mirror", "Mirror", 2, "moMirrorSolid_c", fid=30)
        plane = {"origin": [0, 0, 0], "x_dir": [0, 1, 0], "y_dir": [0, 0, 1]}
        choices = {"Cut": ("negative", "cut")}
        actual = design.design("Actual", base + cut + [mirror], choices,
                               fillets={"mirror:Mirror": (plane, "body")})
        reference = design.design("Reference", rectangle("Base", (-10, 0, 10, 6), 0, 10, "boss") + cut +
                                  rectangle("Other", (-4, 2, -2, 4), 4, 40, "cut"),
                                  dict(choices, Other=("negative", "cut")))
        wrong_plane = dict(plane, origin=[2, 0, 0])
        wrong = design.design("Wrong", base + cut + [mirror], choices,
                              fillets={"mirror:Mirror": (wrong_plane, "body")})
        with tempfile.TemporaryDirectory() as folder:
            paths = [pathlib.Path(folder) / (n + ".solidcraft") for n in ("actual", "reference", "wrong")]
            for path, doc in zip(paths, (actual, reference, wrong)):
                path.write_text(json.dumps(doc), encoding="utf-8")
            self.assertEqual(verify.shape_evidence(cli, str(paths[1]), str(paths[0])), "boolean_match")
            self.assertNotEqual(verify.shape_evidence(cli, str(paths[1]), str(paths[2])), "boolean_match")

    def test_recorded_sources_are_first_only_when_present_in_prefix(self):
        built = [feature("boss", "base"), feature("cut", "first"), feature("cut", "second")]
        pattern = feature("pattern", "repeat", ["first"])
        self.assertEqual(verify._pattern_targets(pattern, built)[0], ("first",))
        self.assertEqual(verify._mirror_targets(pattern, built)[0], ("first",))
        pattern.sources = ["missing"]
        self.assertIsNone(verify._record_sources(pattern, built))
        self.assertNotIn(("missing",), verify._pattern_targets(pattern, built))

    def test_pattern_can_include_a_mirrors_sources(self):
        built = [feature("boss", "base"), feature("cut", "cut"),
                 feature("mirror", "mirrored", ["cut"])]
        pattern = feature("pattern", "repeat", ["mirrored"])
        targets = verify._pattern_targets(pattern, built)
        self.assertEqual(targets[:2], [("cut", "mirrored"), ("mirrored",)])
        self.assertEqual(verify._mirror_targets(pattern, built)[0], ("mirrored",))

    def test_a_pattern_of_a_pattern_repeats_the_original_too(self):
        built = [feature("boss", "base"), feature("hole", "hole"), feature("pattern", "row", ["hole"]),
                 feature("cut", "other"), feature("pattern", "grid", ["row"])]
        targets = verify._pattern_targets(feature("pattern", "last", ["grid"]), built)
        self.assertEqual(targets[:2], [("hole", "row", "grid"), ("grid",)])
        targets = verify._mirror_targets(feature("mirror", "last", ["row"]), built)
        self.assertEqual(targets[:2], [("row",), ("hole", "row")])

    def test_copy_addresses_use_pattern_format_and_respect_counts(self):
        pats = [{"type": "rectangular"}]
        spec = {"kind": "linear", "count1": 4, "count2": 2,
                "skip": [[0, 0], [1, -1], [3, 1], [4, 0], [2, 2], ["1", 0]]}
        self.assertEqual(verify._pattern_variants(pats, spec)[0]["skip"],
                         [[[0, 1, 0]], [[0, 3, 1]]])
        self.assertNotIn("skip", pats[0])
        spec = {"kind": "circular", "count1": 3, "skip": [[2, -1], [3, 0]]}
        variants = verify._pattern_variants([{"type": "circular"}], spec)
        self.assertEqual(variants[0]["skip"], [[[0, 2, 0]]])
        self.assertNotIn("skip", variants[1])


def test_straight_pattern_uses_only_the_nonconstruction_line():
    import struct
    sk = features.Sketch("Path", 0)
    sk.points = {1: (0, 0), 2: (1, 0), 3: (0, 0), 4: (0, 1), 5: (1, 1)}
    sk.lines = [(1, 2), (3, 4)]
    sk.construction.add(0)
    sk.arcs = [(2, 4, 5)]
    sk.construction_arcs.add(0)
    sk.planes = [((((1, 0, 0), (0, 1, 0), (0, 0, 1))), (0, 0, 0), "synthetic")]
    path = features.Feature("sketch", "Path", 0, features.SKETCH, sketch=sk, fid=42)
    ref = struct.pack("<HI", 0x80cb, 2) + bytes(39) + struct.pack("<I", 42)
    assert features._straight_pattern_path(ref, 0, len(ref), [path]) == "Path"
    assert features.straight_pattern_directions(sk) == [[0., 1., 0.], [0., -1., 0.]]
    sk.construction.add(1)
    assert features._straight_pattern_path(ref, 0, len(ref), [path]) is None
    assert features.straight_pattern_directions(sk) == []
    sk.construction.remove(1)
    sk.construction_arcs.clear()
    assert features._straight_pattern_path(ref, 0, len(ref), [path]) is None
    assert features.straight_pattern_directions(sk) == []


if __name__ == "__main__":
    unittest.main()
