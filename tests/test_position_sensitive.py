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

    def test_next_spans_use_only_parallel_planes_and_keep_both_directions(self):
        from sw2sc.endrefs import next_spans
        from sw2sc.features import Feature, Sketch
        sk = Sketch("profile", 0)
        sk.add_plane((((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.01)), "test")
        profile = Feature("sketch", "profile", 0, "test", sketch=sk)
        cut = Feature("cut", "cut", 0, "test", profile="profile", end_type=2)
        faces = [{"plane_normal": [0, 0, 1], "point": [1, 2, 30]},
                 {"plane_normal": [0, 0, -1], "point": [0, 0, -5]},
                 {"plane_normal": [1, 0, 0], "point": [0, 0, 40]},
                 {"plane_normal": [0, 0, 1], "point": [0, 0, 30]}]
        self.assertEqual(next_spans(cut, [profile, cut], {}, faces),
                         [("negative", 15.), ("positive", 20.)])


if __name__ == "__main__":
    unittest.main()
