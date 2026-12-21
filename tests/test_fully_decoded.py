"""verify.fully_decoded: an import-only part is decoded (its tree rebuilds from the imported
bodies alone); an import without its body still blocks."""
import os
import sys
import types
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from sw2sc import verify  # noqa: E402


def feat(kind=None, name=None, **kw):
    kw.setdefault("kind", kind)
    return types.SimpleNamespace(name=name or kind, **kw)


def sketch(name="Sketch1", planes=("p",), problems=()):
    return feat("sketch", name=name, sketch=types.SimpleNamespace(planes=list(planes), problems=list(problems)))


class FullyDecodedTests(unittest.TestCase):
    def test_import_only_part_is_decoded(self):
        self.assertTrue(verify.fully_decoded([feat("import", name="a.step-solid1", import_body=b"x"), sketch()]))

    def test_import_without_body_blocks(self):
        self.assertFalse(verify.fully_decoded([feat("import", name="a", import_body=None)]))

    def test_import_plus_sketch_is_still_import_only(self):
        # a sketch alongside imports doesn't add solid geometry: the imports are the whole part
        self.assertTrue(verify.fully_decoded([feat("import", import_body=b"x"), sketch()]))
        self.assertTrue(verify.fully_decoded([feat("import", import_body=b"x"), sketch(), feat("boss")]))

    def test_unresolved_features_block_even_after_a_solid(self):
        self.assertFalse(verify.fully_decoded([feat(kind="tbd", name="hole")]))
        self.assertFalse(verify.fully_decoded([feat("boss"), feat(kind="tbd", name="hole")]))
        self.assertFalse(verify.fully_decoded([feat("boss"), sketch(problems=("sketch text: unknown outline", "missing arc"))]))

    def test_only_documented_non_solid_features_can_be_absorbed(self):
        self.assertTrue(verify.fully_decoded([feat("boss"), feat("absorbed", reason="reference plane")]))
        self.assertFalse(verify.fully_decoded([feat("boss"), feat("plane", reason="placement unresolved")]))


if __name__ == "__main__":
    unittest.main()


class DegenerateSolidTests(unittest.TestCase):
    """Bodies imported as open faces: the kernel answers volume 0/-0. Then area and box say it
    all -- when neither side has a volume (the 14 TX2/Pedestal/Bearing/J120S parts)."""

    @staticmethod
    def ev(volume, area=100.0, lo=(0, 0, 0), hi=(1, 1, 1)):
        return {"volume": volume, "area": area, "lo": list(lo), "hi": list(hi), "errors": [], "com": None, "bodies": []}

    def test_two_volumeless_bodies_match_on_area_and_box(self):
        self.assertTrue(verify.same(self.ev(-0.0), self.ev(-0.0)))

    def test_one_volumeless_against_a_solid_is_a_miss(self):
        self.assertFalse(verify.same(self.ev(-0.0), self.ev(500.0)))
        self.assertFalse(verify.same(self.ev(500.0), self.ev(-0.0)))

    def test_volumed_bodies_still_compare_volumes(self):
        self.assertTrue(verify.same(self.ev(500.0), self.ev(500.0001)))
        self.assertFalse(verify.same(self.ev(500.0), self.ev(510.0)))
