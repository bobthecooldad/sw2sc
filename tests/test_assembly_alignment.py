"""Synthetic assembly tree and placement tests."""

import math
import unittest
from unittest.mock import patch

from sw2sc import model, solidcraft


IDENTITY = [1., 0., 0., 0.,
            0., 1., 0., 0.,
            0., 0., 1., 0.,
            0., 0., 0., 1.]


class AssemblyAlignmentTests(unittest.TestCase):
    def test_root_selection_uses_document_order(self):
        self.assertIsNone(model.parse_tree("<root/>"))
        models = ('<swModel id="child"/>'
                  '<swModel id="first"><swReference swModelRef="child"/></swModel>'
                  '<swModel id="second"/>')
        self.assertEqual(model.parse_tree(f"<root>{models}</root>").root, "first")
        configs = ('<swConfiguration swModelRef="missing" swMostRecentConfiguration="YES"/>'
                   '<swConfiguration swModelRef="first"/>'
                   '<swConfiguration swModelRef="second"/>')
        self.assertEqual(model.parse_tree(f"<root>{models}{configs}</root>").root, "first")
        recent = '<swConfiguration swModelRef="second" swMostRecentConfiguration="YES"/>'
        self.assertEqual(model.parse_tree(f"<root>{models}{configs}{recent}</root>").root, "second")
        cycle = ('<swModel id="a"><swReference swModelRef="b"/></swModel>'
                 '<swModel id="b"><swReference swModelRef="a"/></swModel>')
        self.assertEqual(model.parse_tree(f"<root>{cycle}</root>").root, "a")
        self.assertEqual(model.parse_tree("<root><swModel id='a'/><swModel id='b'/>"
                                          "<swConfiguration swModelRef = 'b'/></root>").root, "b")

    def test_invalid_instance_numbers_and_transforms_do_not_abort(self):
        xml = ('<root><swModel id="root">'
               '<swReference swModelRef="child" swReferenceNumber="bad" swTransform="1 bad"/>'
               '<swReference swModelRef="child" swReferenceNumber="9223372036854775808"/>'
               '<swReference swModelRef="child" swReferenceNumber="-12"/>'
               '</swModel><swModel id="child"/></root>')
        refs = model.parse_tree(xml).models["root"].refs
        self.assertEqual([r.number for r in refs], [0, 0, -12])
        self.assertIsNone(solidcraft._matrix(refs[0].transform))
        self.assertIsNotNone(solidcraft._matrix(refs[1].transform))
        self.assertEqual(model._instance_number("1_2"), 0)
        self.assertIsNone(model._transform_values(" ".join(["1_0"] * 16)))

    def test_placement_rejects_reflections_scales_and_nonfinite_values(self):
        for idx, value in ((0, 2.), (10, -1.), (3, math.nan), (12, math.inf), (14, 1e7)):
            t = IDENTITY.copy()
            t[idx] = value
            self.assertIsNone(solidcraft._matrix(t), (idx, value))
        self.assertIsNone(solidcraft._matrix([1.]))
        t = IDENTITY.copy()
        t[0], t[1], t[4], t[5] = 0., 1.000001, -1., 0.
        t[12:15] = [0.1, -0.2, 0.3]
        m = solidcraft._matrix(t)
        self.assertEqual(m, [[0., 1., 0., 0.], [-1., 0., 0., 0.], [0., 0., 1., 0.],
                             [100., -200., 300., 1.]])

    def test_nested_occurrences_are_not_grounded_and_invalid_ones_are_skipped(self):
        xml = ('<root><swModel id="root">'
               '<swReference swName="sub" swModelRef="sub" swReferenceNumber="1"/>'
               '<swReference swName="bad" swModelRef="bad" swTransform="bad"/>'
               '</swModel><swModel id="sub">'
               '<swReference swName="part" swModelRef="part" swReferenceNumber="2"/>'
               '</swModel><swModel id="part"/><swModel id="bad"/></root>')
        tree = model.parse_tree(xml)
        doc = model.SwDocument("root.SLDASM", "test", "ASSEMBLY", "root", None, [], None,
                               {}, [], tree, [])

        class EmptyIndex:
            def find(self, *_args):
                return None

        with patch.object(model, "load", return_value=doc):
            design, report = solidcraft.convert(doc.path, with_geometry=False, index=EmptyIndex())
        self.assertEqual([o["grounded"] for o in design["occurrences"]], [True, False])
        self.assertEqual([o["name"] for o in design["occurrences"]], ["sub:1", "part:2"])
        self.assertEqual(len(design["components"]), 2)
        self.assertTrue(any("invalid transform" in warning for warning in report.warnings))


if __name__ == "__main__":
    unittest.main()
