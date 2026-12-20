"""Synthetic source and copy selection for pattern and mirror searches."""
import unittest

from sw2sc import features, verify


def feature(kind, name, sources=()):
    return features.Feature(kind, name, 0, kind, sources=list(sources))


class PatternSearchAlignmentTests(unittest.TestCase):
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
