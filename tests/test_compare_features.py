import unittest

from plugin.tools.compare_features import diff


class FeatureComparisonTests(unittest.TestCase):
    def test_curve_map_order_does_not_change_comparison(self):
        a = {"sketch": {"curve_of": [["arc", 1, "a1"], ["line", 0, "l1"]]}}
        b = {"sketch": {"curve_of": [["line", 0, "l1"], ["arc", 1, "a1"]]}}
        self.assertIsNone(diff(a, b))
        b["sketch"]["curve_of"][0][2] = "l2"
        self.assertIsNotNone(diff(a, b))
