import unittest

from sw2sc import design, features


class CircularSweepTests(unittest.TestCase):
    def test_only_a_single_diameter_identifies_a_circular_profile(self):
        def record(dimensions):
            return '<Feature id="1" Name="Sweep" Type="Sweep">' + dimensions + '</Feature>'

        diameter = '<Dimension Name="D3">&lt;MOD-DIAM&gt;4</Dimension>'
        self.assertEqual(features._circular_profile(record(diameter), 'Sweep'), ('D3', '4'))
        self.assertIsNone(features._circular_profile(record(diameter + diameter), 'Sweep'))
        self.assertIsNone(features._circular_profile(record('<Dimension Name="D3">4</Dimension>'), 'Sweep'))
        self.assertIsNone(features._circular_profile(record(diameter), 'Other'))

    def test_profile_is_square_to_the_path_and_keeps_its_diameter(self):
        sk = features.Sketch('Path', 0)
        sk.points = {1: (0.0, 0.0), 2: (0.01, 0.0)}
        sk.lines = [(1, 2)]
        sk.add_plane((features.FRONT, (0.0, 0.0, 0.0)), 'test')
        path = features.Feature('sketch', 'Path', 0, 'sketch', sketch=sk)
        sweep = features.Feature('sweep', 'Sweep', 1, 'sweep', path='Path', circle_mm=4, circle_dim='D3')
        doc = design.design('test', [path, sweep], {}, {}, False)
        profile, feature = doc['features'][-2:]
        self.assertEqual(profile['sketch']['curves'][0]['r'], 2)
        self.assertEqual(profile['sketch']['constraints'][0]['param'], 'Sweep_D3')
        self.assertEqual(feature['path'], ['l1'])
        self.assertEqual(feature['path_sketch'], doc['features'][0]['id'])
        self.assertIn({'name': 'Sweep_D3', 'expr': '4', 'model': True, 'unit': 'mm'}, doc['params'])
        frame = profile['plane']['plane']
        self.assertAlmostEqual(sum(x*y for x,y in zip(frame['x_dir'], frame['y_dir'])), 0)
        self.assertIsNone(design._path_start_frame(features.Sketch('Empty', 0)))
