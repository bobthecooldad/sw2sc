import copy
import unittest

from sw2sc.design import param_name
from sw2sc.features import Feature
from sw2sc.shell_cylinder import shell_cylinder


def example():
    def feature(kind, name, fid, **kwargs):
        return Feature(kind, name, 0, "", fid=fid, **kwargs)

    boss = feature("boss", "Boss", 10, depth_mm=8)
    fillet = feature("fillet", "Round", 20, radius_mm=1,
                     edges=[(("side", 10, 1), ("end", 10, 0)),
                            (("end", 10, 1), ("side", 10, 1))])
    cut = feature("cut", "Cut", 30, depth_mm=1)
    shell = feature("shell", "Shell", 40, thin_mm=1, mirror_face=("end", 30, 1))
    feats = [boss, fillet, cut, shell]
    plane = {"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}

    def sketch(n, name, radius):
        return {"id": n, "name": name, "type": "sketch", "plane": copy.deepcopy(plane),
                "sketch": {"points": [{"pos": [0, 0]}],
                           "curves": [{"id": "c1", "type": "circle", "c": 0, "r": radius}],
                           "constraints": [{"type": "diameter", "c": 0, "param": name + "_D1"}]}}

    def extrude(n, name, sk, op):
        return {"id": n, "name": name, "type": "extrude", "sketch": sk, "operation": op,
                "profiles": {"type": "curves", "loops": [["c1"]]},
                "extent": {"convention": "total_distance", "direction": "positive", "distance": name + "_D1"}}

    out = [sketch(1, "Profile", 10), extrude(2, "Boss", 1, "new_body"),
           {"id": 3, "name": "Round", "type": "fillet", "radius": "Round_D1", "edges": [[10, 0, 0], [10, 0, 8]]},
           sketch(4, "Opening", 4), extrude(5, "Cut", 4, "cut")]
    return feats, out, shell


class CylindricalShell(unittest.TestCase):
    def test_exact_offset_is_linked_to_source_dimensions(self):
        feats, out, shell = example()
        original = copy.deepcopy(out)
        sk, cut, params = shell_cylinder(feats, out, shell, 6, param_name)
        self.assertEqual(out, original)
        self.assertEqual(sk["sketch"]["curves"][0]["r"], 9)
        self.assertEqual(cut["extent"]["start_offset"], "Shell_D1")
        self.assertEqual(cut["extent"]["distance"], "Boss_D1 - 2 * Shell_D1")
        self.assertEqual(params[1]["expr"], "Profile_D1 / 2 - Shell_D1")

    def test_only_a_complete_coaxial_equal_radius_sequence_is_accepted(self):
        for change in ("radius", "depth", "face", "offset", "edge", "dimension", "draft"):
            with self.subTest(change=change):
                feats, out, shell = example()
                if change == "radius":
                    feats[1].radius_mm = 2
                elif change == "depth":
                    feats[2].depth_mm = 2
                elif change == "face":
                    shell.mirror_face = ("end", 10, 1)
                elif change == "offset":
                    out[3]["plane"]["plane"]["origin"][0] = 1
                elif change == "edge":
                    out[2]["edges"][1][2] = 7
                elif change == "dimension":
                    out[0]["sketch"]["constraints"] = []
                elif change == "draft":
                    feats[0].draft_deg_sides = (2, None)
                self.assertIsNone(shell_cylinder(feats, out, shell, 6, param_name))


if __name__ == "__main__":
    unittest.main()
