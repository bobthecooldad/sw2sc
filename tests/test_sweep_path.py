import unittest

from sw2sc import features
from sw2sc.design import _sweep_path_curves


class SweepPathTests(unittest.TestCase):
    def test_single_full_circle_is_written_as_a_closed_path(self):
        path = features.Sketch("Path", 0)
        path.points = {1: (0.0, 0.0), 2: (0.02, 0.0)}
        path.circles = [(1, 0.01), (2, 0.005)]
        path.construction_circles = {1}
        self.assertEqual(_sweep_path_curves(path), ["c1"])

    def test_circle_is_not_inferred_from_mixed_or_invalid_geometry(self):
        path = features.Sketch("Path", 0)
        path.points = {1: (0.0, 0.0), 2: (0.01, 0.0)}
        path.circles = [(1, 0.01)]
        path.lines = [(1, 2)]
        self.assertEqual(_sweep_path_curves(path), ["l1"])
        path.lines = []
        path.circles.append((2, 0.02))
        self.assertEqual(_sweep_path_curves(path), [])
        path.circles = [(3, 0.01)]
        self.assertEqual(_sweep_path_curves(path), [])
        path.circles = [(1, float("nan"))]
        self.assertEqual(_sweep_path_curves(path), [])

    def test_design_keeps_the_circle_as_a_path_reference(self):
        path = features.Sketch("Path", 0)
        path.add_plane((features.FRONT, (0.0, 0.0, 0.0)), "test")
        path.points = {1: (0.0, 0.0)}
        path.circles = [(1, 0.01)]
        section = features.Sketch("Section", 1)
        section.add_plane(((((1, 0, 0), (0, 0, 1), (0, -1, 0))), (0.01, 0.0, 0.0)), "test")
        section.points = {1: (-0.001, -0.001), 2: (0.001, -0.001),
                          3: (0.001, 0.001), 4: (-0.001, 0.001)}
        section.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
        tree = [features.Feature("sketch", "Path", 0, features.SKETCH, sketch=path),
                features.Feature("sketch", "Section", 1, features.SKETCH, sketch=section),
                features.Feature("sweep", "Sweep", 2, "moSweep_c", profile="Section", path="Path")]
        model = features.design("Synthetic", tree, {}, None, False)
        sweep = next(f for f in model["features"] if f["type"] == "sweep")
        self.assertEqual(sweep["path"], ["c1"])
        self.assertEqual(sweep["path_sketch"], model["features"][0]["id"])


if __name__ == "__main__":
    unittest.main()
