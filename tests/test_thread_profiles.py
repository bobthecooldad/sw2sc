import copy
import math
import unittest
from types import SimpleNamespace

from sw2sc import thread_profiles


def example():
    def feature(kind, name, **kwargs):
        return SimpleNamespace(kind=kind, name=name, **kwargs)

    pitch = 0.8
    d = 5 * math.sqrt(3) * pitch / 16
    sketch = SimpleNamespace(
        points={0: (0, 0), 1: (0, .75*pitch/1000),
                2: (d/1000, 5*pitch/16000), 3: (d/1000, 7*pitch/16000)},
        lines=[(0, 1), (0, 2), (1, 3), (2, 3)], construction=set(), arcs=[], circles=[], splines=[], ellipses=[], conics=[],
        planes=[(((-1, 0, 0), (0, 0, -1), (0, -1, 0)), (-.0025, 0, .015), '')])
    feats = [feature('cut', 'Cut', depth_mm=8, mid_plane=False, both_ways=False, through_all=False,
                     thin_mm=None, draft_deg_sides=()),
             feature('thread', 'Thread', thread={'diameter': 5, 'pitch': pitch}),
             feature('plane', 'Plane'), feature('sketch', 'Profile', sketch=sketch)]
    out = [{'id': 1, 'name': 'Bore', 'type': 'sketch',
            'plane': {'type': 'custom', 'plane': {'origin': [0, 0, 15], 'x_dir': [1, 0, 0], 'y_dir': [0, 1, 0]}},
            'sketch': {'points': [{'pos': [0, 0]}], 'curves': [{'id': 'c1', 'type': 'circle', 'c': 0, 'r': 2.5}]}},
           {'id': 2, 'name': 'Cut', 'type': 'extrude', 'sketch': 1, 'operation': 'cut',
            'profiles': {'type': 'curves', 'loops': [['c1']]},
            'extent': {'convention': 'total_distance', 'direction': 'negative', 'distance': 'Cut_D1'}},
           {'id': 3, 'name': 'Thread', 'type': 'thread', '_source_profile_hand': 'right'}]
    return feats, out


class ThreadProfiles(unittest.TestCase):
    def test_thread_prefix_keeps_the_source_profile(self):
        feats, _ = example()
        self.assertEqual(thread_profiles.prefix_end(feats, 1), 1)
        self.assertEqual(thread_profiles.prefix_end(feats, 2), 4)
        self.assertEqual(thread_profiles.prefix_end(feats, 3), 3)
        feats[-1].sketch.lines.pop()
        self.assertEqual(thread_profiles.prefix_end(feats, 2), 2)

    def test_source_profile_extends_bore_and_restores_its_core(self):
        feats, out = example()
        self.assertEqual(thread_profiles.apply(feats, out, 4), 6)
        self.assertEqual(out[0]['plane']['plane']['x_dir'], [0, 1, 0])
        self.assertEqual(out[1]['extent']['distance'], '(Cut_D1) + 0.646188021535')
        self.assertEqual(out[2]['designation'], 'Custom 5.866025x0.800000x60')
        self.assertEqual(out[2]['series'], 'custom')
        self.assertEqual(out[2]['length'], 'Cut_D1')
        self.assertEqual(out[2]['from'], [-2.5, 0, 14.999])
        self.assertEqual(out[3]['plane']['distance'], '-(Cut_D1)')
        self.assertEqual(out[4]['operation'], 'join')
        self.assertNotIn('_source_profile_hand', out[2])

    def test_requires_complete_matching_source(self):
        for change in ('profile', 'radius', 'axis', 'depth', 'through', 'draft', 'length', 'loop'):
            with self.subTest(change=change):
                feats, out = example()
                if change == 'profile': feats[-1].sketch.points[2] = (.0003, .00025)
                if change == 'radius': out[0]['sketch']['curves'][0]['r'] = 2.4
                if change == 'axis': out[0]['plane']['plane']['origin'][2] = 14
                if change == 'depth': feats[0].depth_mm = None
                if change == 'through': feats[0].through_all = True
                if change == 'draft': feats[0].draft_deg_sides = (1, None)
                if change == 'length': feats[1].thread['length'] = 8
                if change == 'loop': out[1]['profiles']['loops'] = [['c2']]
                before = copy.deepcopy(out)
                before[2].pop('_source_profile_hand')
                self.assertEqual(thread_profiles.apply(feats, out, 4), 4)
                self.assertEqual(out, before)


if __name__ == '__main__':
    unittest.main()
