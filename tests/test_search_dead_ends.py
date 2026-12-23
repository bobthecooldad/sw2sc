"""The search goes on once from each solid the features before a step make."""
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
        {"id": 3, "name": "Sketch2", "type": "sketch", "plane": "XY", "sketch": {"points": [], "curves": []}},
        {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new", "extent": {"direction": "positive"}},
        {"id": 4, "name": "Cut", "type": "extrude", "sketch": 3, "operation": "cut", "extent": {"direction": "positive"}}]}
    edges = [{"edges": [{"name": "F2:side:l1|F2:top", "mid": [1.0, 2.0, 3.0]}]}]

    def key(self, change=lambda d, e: None):
        d, e = copy.deepcopy(self.design), copy.deepcopy(self.edges)
        change(d, e)
        return verify._solid_key(d, e)

    def test_only_how_a_cut_was_made_is_left_out(self):
        same = self.key()
        self.assertEqual(self.key(lambda d, e: d["features"][3].update(extent={"direction": "symmetric"})), same)
        self.assertEqual(self.key(lambda d, e: e[0]["edges"][0].update(mid=[1.0 + 1e-9, 2.0, 3.0])), same)
        self.assertEqual(self.key(lambda d, e: d["features"][1].update(plane="XZ")), same)
        for change in (lambda d, e: d["features"][0].update(plane="XZ"),
                       lambda d, e: d.update(params=[{"name": "Boss_D1", "expr": "5"}]),
                       lambda d, e: d["features"][2].update(extent={"direction": "negative"}),
                       lambda d, e: d["features"][0]["sketch"]["points"][0].update(pos=[0.0, 1.5]),
                       lambda d, e: d["features"][3].update(id=5),
                       lambda d, e: e[0]["edges"][0].update(mid=[1.0, 2.0, 3.1]),
                       lambda d, e: e[0]["edges"][0].update(name="F2:side:l1|F2:start"),
                       lambda d, e: e[0]["edges"].append({"name": "x"})):
            self.assertNotEqual(self.key(change), same)


class SearchTests(unittest.TestCase):
    def test_a_step_goes_by_all_but_how_the_cuts_before_it_were_made(self):
        order = [feature("boss", "Boss", profile="Sketch1"), feature("cut", "Cut", profile="Sketch2"), feature("cut", "Last", profile="Sketch3")]
        choices, picks, planes = {"Boss": ["positive", None], "Cut": ["positive", None]}, {"to:Cut": [0, 0, 1]}, {"Sketch2": 0, "Sketch3": 0}
        key = lambda i=2, c={}, p={}, pl={}, vol=5.0, o=order: verify._going_on_from(  # noqa: E731
            i, o, o, {**choices, **c}, {**picks, **p}, vol, {**planes, **pl})
        same = key()
        self.assertIsNotNone(same)
        for alike in (key(c={"Cut": ["symmetric", None]}), key(p={"to:Cut": [0, 0, 2]}), key(p={"start:Cut": 1}), key(pl={"Sketch2": 1})):
            self.assertEqual(alike, same)
        for other in (key(c={"Boss": ["negative", None]}), key(p={"to:Boss": 1}), key(p={"drop:Cut": ["l1"]}), key(p={"profile_lines:Sketch3": []}),
                      key(pl={"Sketch3": 1}), key(vol=5.1), key(p={"": [{("side", 1, 2): ("side", 2, "l1")}]}), key(i=1)):
            self.assertNotEqual(other, same)
        self.assertIsNone(key(i=0))
        self.assertIsNone(key(o=order + [feature("mirror", "Mirror")]))   # it repeats the cut as it was made

    def test_a_solid_that_led_nowhere_is_not_gone_on_from_again(self):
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

        verify._DEAD_ENDS.clear()
        self.addCleanup(verify._DEAD_ENDS.clear)
        with mock.patch.object(verify, "_deadline", [float("inf")]), \
                mock.patch.object(verify, "_shut", {"unclosed": set(), "by_curves": set(), "closed": set(), "hopeless": None}):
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
