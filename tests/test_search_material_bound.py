"""A build that already holds less material than the part is given up once only cuts are left."""
import unittest
from unittest import mock

from sw2sc import features, verify


def feature(kind, name="X", **extra):
    f = features.Feature(kind, name, 0, features.BOSS)
    for k, v in extra.items():
        setattr(f, k, v)
    return f


class MaterialBoundTests(unittest.TestCase):
    def test_kinds_that_only_take_away(self):
        self.assertTrue(verify._only_takes_away([]))
        self.assertTrue(verify._only_takes_away([feature(k) for k in ("sketch", "cut", "hole", "revcut", "shell")]))
        for kind in ("boss", "fillet", "chamfer", "pattern", "mirror", "scale", "draft"):
            self.assertFalse(verify._only_takes_away([feature("cut"), feature(kind)]), kind)
        self.assertFalse(verify._only_takes_away([feature("cut", alt_kind="boss")]))

    def reached(self, base_volume, last="revcut"):
        """The features built when the base has this volume and the part has 80."""
        sk = features.Sketch("Sketch1", 0)
        sk.points = {1: (.01, 0.), 2: (.02, 0.), 3: (.02, .01), 4: (.01, .01)}
        sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
        feats = [features.Feature("sketch", "Sketch1", 0, features.SKETCH, sketch=sk),
                 features.Feature("revolve", "Base", 1, features.REVOLVE, profile="Sketch1", angle_deg=90.0),
                 features.Feature(last, "Last", 2, features.REVCUT, profile="Sketch1", angle_deg=270.0)]
        seen = set()

        def evaluated(*args):
            seen.add(args[6])
            volume = base_volume if args[6] == "Base" else 80.0
            return {}, {"volume": volume, "area": volume, "errors": [], "lo": [0, 0, 0], "hi": [1, 1, 1]}

        part = {"volume": 80.0, "area": 80.0, "lo": [0, 0, 0], "hi": [1, 1, 1]}
        with mock.patch("sw2sc.verify._prefix", side_effect=evaluated):
            list(verify._sequential("Part", feats, {"Base": (0, 1), "Last": (1, -1)}, {"Sketch1": 0},
                                    True, "unused", "tmp", part))
        return seen

    def test_a_base_with_too_little_material_is_given_up(self):
        self.assertEqual(self.reached(70.0), {"Base"})

    def test_a_base_with_enough_material_goes_on(self):
        self.assertEqual(self.reached(100.0), {"Base", "Last"})

    def test_a_later_boss_may_still_add(self):
        self.assertEqual(self.reached(70.0, "revolve"), {"Base", "Last"})


if __name__ == "__main__":
    unittest.main()
