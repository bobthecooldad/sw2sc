from sw2sc.features import Feature
from sw2sc.rounded_boss import replace, section_plan


def sample():
    boss = Feature('boss', 'Boss', 0, '', depth_mm=1., fid=7)
    fillet = Feature('fillet', 'Round', 1, '', radius_mm=1.75, edges=[(('end', 7, 1), ('side', 7, 1))])
    sketch = {'id': 1, 'type': 'sketch', 'plane': {'type': 'custom', 'plane': {
        'origin': [0, 0, 0], 'x_dir': [1, 0, 0], 'y_dir': [0, 1, 0]}}, 'sketch': {
        'points': [{'id': 'p1', 'pos': [2, 3]}], 'curves': [{'id': 'c1', 'type': 'circle', 'c': 0, 'r': 1.6}],
        'constraints': [{'type': 'diameter', 'c': 0, 'param': 'D', 'value': 3.2}]}}
    ext = {'id': 2, 'name': 'Boss', 'type': 'extrude', 'operation': 'join', 'sketch': 1,
           'extent': {'convention': 'total_distance', 'direction': 'positive', 'distance': '1'},
           'profiles': {'type': 'curves', 'loops': [['c1']]}}
    return boss, fillet, sketch, ext


def test_source_dimensions_drive_a_terminal_round():
    boss, fillet, sketch, ext = sample()
    out = [sketch, ext]
    assert replace(out, 3, boss, fillet) == 4
    assert out[1]['plane']['type'] == 'through_point'
    assert out[1]['sketch']['links'][0]['source']['point'] == 'p1'
    assert {c.get('param') for c in out[1]['sketch']['constraints']} >= {'D_radius', 'Boss_D1', 'Round_D1'}
    assert out[2]['axis']['curve'] == 'l4'
    fillet.edges = [(('end', 7, 0), ('side', 7, 1))]
    assert section_plan(boss, fillet, ext, sketch) is None
    fillet.edges = [(('end', 7, 1), ('side', 7, 1))]
    fillet.radius_mm = .5
    assert section_plan(boss, fillet, ext, sketch) is None
    fillet.radius_mm = 1.75
    ext['extent']['distance'] = '2'
    assert section_plan(boss, fillet, ext, sketch) is None


def test_equal_circles_share_the_dimension_but_overlapping_circles_are_rejected():
    boss, fillet, sketch, ext = sample()
    s = sketch['sketch']
    s['points'].append({'id': 'p2', 'pos': [8, 3]})
    s['curves'].append({'id': 'c2', 'type': 'circle', 'c': 1, 'r': 1.6})
    s['constraints'].append({'type': 'equal', 'a': 0, 'b': 1})
    ext['profiles']['loops'].append(['c2'])
    fillet.edges.append((('end', 7, 1), ('side', 7, 2)))
    assert [p[1] for p in section_plan(boss, fillet, ext, sketch)] == ['D', 'D']
    s['points'][1]['pos'] = [3, 3]
    assert section_plan(boss, fillet, ext, sketch) is None
