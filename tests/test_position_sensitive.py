"""Geometry checks distinguish congruent cuts at different locations."""
import unittest

from sw2sc import verify


class PositionSensitiveTests(unittest.TestCase):
    def test_equal_totals_at_different_centres_do_not_match(self):
        a = {"volume": 24000., "area": 7000., "lo": [0., 0., 0.], "hi": [60., 40., 10.],
             "errors": [], "com": [30., 20., 5.], "bodies": ["body"]}
        b = dict(a, com=[30., 20., 5.7])
        self.assertTrue(verify.same(a, a))
        self.assertFalse(verify.same(a, b))

    def test_missing_centres_defer_but_known_aggregate_centres_are_checked(self):
        a = {"volume": 24000., "area": 7000., "lo": [0., 0., 0.], "hi": [60., 40., 10.],
             "errors": [], "com": None, "bodies": ["body"]}
        self.assertTrue(verify.same(a, a))
        a.update(com=[0., 0., 0.], bodies=["one", "two"])
        self.assertFalse(verify.same(a, dict(a, com=[10., 0., 0.])))


    def test_search_keys_preserve_position(self):
        a = {"volume": 100., "area": 50., "lo": [0., 0., 0.], "hi": [10., 10., 10.], "com": [5., 5., 4.]}
        self.assertNotEqual(verify.geometry_key(a), verify.geometry_key(dict(a, com=[5., 5., 6.])))

if __name__ == "__main__":
    unittest.main()
