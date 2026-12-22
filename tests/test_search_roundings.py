"""The closing fillets and chamfers are searched once for each solid the features before them make."""
import copy
import unittest
from unittest import mock

from sw2sc import features, fillets, verify


def feature(kind, name, **own):
    f = features.Feature(kind, name, 0, "")
    for k, v in own.items():
        setattr(f, k, v)
    return f


class KeyTests(unittest.TestCase):
    design = {"features": [
        {"id": 1, "name": "Sketch1", "type": "sketch", "plane": "XY", "sketch": {"points": [{"pos": [0.0, 1.0]}], "curves": [{"id": "l1"}]}},
        {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new", "extent": {"direction": "positive"}},
        {"id": 4, "name": "Cut", "type": "extrude", "sketch": 1, "operation": "cut", "extent": {"direction": "positive"}}]}
    edges = [{"edges": [{"name": "F2:side:l1|F2:top", "mid": [1.0, 2.0, 3.0]}]}]

    def key(self, change=lambda d, e: None, vol=5.0):
        d, e = copy.deepcopy(self.design), copy.deepcopy(self.edges)
        change(d, e)
        return verify._roundings_key(d, e, vol)

    def test_only_how_a_cut_was_made_is_left_out(self):
        same = self.key()
        self.assertEqual(self.key(lambda d, e: d["features"][2].update(extent={"direction": "symmetric"})), same)
        self.assertEqual(self.key(lambda d, e: e[0]["edges"][0].update(mid=[1.0 + 1e-9, 2.0, 3.0])), same)
        for change in (lambda d, e: d["features"][1].update(extent={"direction": "negative"}),
                       lambda d, e: d["features"][0]["sketch"]["points"][0].update(pos=[0.0, 1.5]),
                       lambda d, e: d["features"][2].update(id=5),
                       lambda d, e: e[0]["edges"][0].update(mid=[1.0, 2.0, 3.1]),
                       lambda d, e: e[0]["edges"][0].update(name="F2:side:l1|F2:start"),
                       lambda d, e: e[0]["edges"].append({"name": "x"})):
            self.assertNotEqual(self.key(change), same)
        self.assertNotEqual(self.key(vol=5.1), same)


class SearchTests(unittest.TestCase):
    def test_a_solid_whose_roundings_failed_is_not_rounded_again(self):
        sk = features.Sketch("Sketch1", 0)
        sk.points = {0: (0.0, 0.0), 1: (0.01, 0.0), 2: (0.01, 0.01), 3: (0.0, 0.01)}
        sk.lines = [(0, 1), (1, 2), (2, 3), (3, 0)]
        sk.add_plane((features.FRONT, (0.0, 0.0, 0.0)), "test")
        feats = [feature("sketch", "Sketch1", sketch=sk), feature("boss", "Boss", profile="Sketch1", depth_mm=10.0, fid=11),
                 feature("fillet", "Fillet", radius_mm=1.0, fid=12), feature("chamfer", "Chamfer", radius_mm=1.0, chamfer_deg=45.0, fid=13)]
        solid = {"volume": 1000.0, "area": 600.0, "lo": [0, 0, 0], "hi": [10, 10, 10], "com": [5, 5, 5], "errors": [], "bodies": ["B"]}
        asked = []

        def candidates(_d, f, *_rest):
            asked.append(f.name)
            return [([([0, 0, 0], "F2:side:l1|F2:top")], [{}])] if f.name == "Fillet" else []

        def search(edges):
            progress = [-1]
            with mock.patch.object(fillets, "_edge_answers", return_value=edges), \
                    mock.patch.object(fillets, "candidates", side_effect=candidates), \
                    mock.patch.object(verify, "_evaluate_design", return_value=dict(solid)):
                self.assertEqual(list(verify._sequential("p", feats, {}, {"Sketch1": 0}, True, "cli", ".", dict(solid), progress)), [])
            return progress[0]

        verify._UNROUNDED.clear()
        self.addCleanup(verify._UNROUNDED.clear)
        with mock.patch.object(verify, "_deadline", [float("inf")]), \
                mock.patch.object(verify, "_shut", {"unclosed": set(), "closed": set(), "hopeless": None}):
            body = [{"edges": [{"name": "F2:side:l1|F2:top", "mid": [1.0, 2.0, 3.0]}]}]
            self.assertEqual(search(body), 3)
            first = list(asked)
            self.assertIn("Chamfer", first)
            self.assertEqual(search(body), 3)          # (as far as the first time, for the planes to skip)
            self.assertEqual(asked, first)
            body[0]["edges"][0]["mid"] = [1.0, 2.0, 4.0]
            self.assertEqual(search(body), 3)          # another solid
            self.assertGreater(len(asked), len(first))


if __name__ == "__main__":
    unittest.main()
