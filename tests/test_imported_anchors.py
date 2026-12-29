from sw2sc.features import Feature, Sketch
from sw2sc.imported_anchors import candidates, link


def sample():
    sk = Sketch('Sketch', 0)
    sk.points.update({1: (.001, 0), 2: (0, .002), 3: (0, 0), 4: (0, .001), 5: (0, 0), 6: (.002, 0)})
    sk.point_flags.update({1: 2, 2: 1})
    sk.raw_point_ids = [1, 2]
    sk.record_circles = [(3, 4, True), (5, 6, True)]
    sk.record_lines = [(1, 2, False, True)]
    sk.relations = [(12, [[('point', 0)], [('point', 1), ('arc', 1)]])]
    imp = Feature('import', 'Body', 0, '', import_body=b'x')
    sketch = Feature('sketch', 'Sketch', 1, '', sketch=sk)
    step = ("#1=CARTESIAN_POINT('',(0.,0.,0.));\n#2=CARTESIAN_POINT('',(2.,0.,0.));\n"
            "#3=CARTESIAN_POINT('',(0.,1.,0.));\n#4=CARTESIAN_POINT('',(0.,3.,0.));\n"
            "#5=VERTEX_POINT('',#1);\n#6=VERTEX_POINT('',#2);\n#7=VERTEX_POINT('',#3);\n#8=VERTEX_POINT('',#4);\n"
            "#9=B_SPLINE_CURVE_WITH_KNOTS('',1,(#1,#2),.UNSPECIFIED.,.F.,.F.,(2,2),(0.,1.),.UNSPECIFIED.);\n"
            "#10=B_SPLINE_CURVE_WITH_KNOTS('',1,(#3,#4),.UNSPECIFIED.,.F.,.F.,(2,2),(0.,1.),.UNSPECIFIED.);\n"
            "#11=EDGE_CURVE('',#5,#6,#9,.T.);\n#12=EDGE_CURVE('',#7,#8,#10,.T.);\n#13=MANIFOLD_SOLID_BREP('',#14);")
    out = [{'type': 'import', 'name': 'Body', 'step': step}, {'type': 'sketch', 'name': 'Sketch',
           'plane': {'type': 'custom', 'plane': {'origin': [0, 0, 0], 'x_dir': [1, 0, 0], 'y_dir': [0, 1, 0]}},
           'sketch': {'points': [{'id': 'p1', 'pos': [1, 0], 'fixed': False},
                                 {'id': 'p2', 'pos': [0, 2], 'fixed': False}],
                      'curves': [], 'constraints': [], 'counters': {}}}]
    return out, [imp, sketch]


def test_references_follow_distinct_imported_edges():
    out, feats = sample()
    assert candidates(feats[1].sketch) == [(1, 2)]
    link(out, feats)
    assert out[1]['sketch']['links'][0]['source']['type'] == 'edge'
    assert out[1]['sketch']['links'][1]['source']['at'] == [0, 2, 0]
    assert out[1]['sketch']['constraints'][0]['type'] == 'point_along'
    assert not out[1]['sketch']['points'][0]['fixed']


def test_refuses_unproven_or_changed_references():
    out, feats = sample()
    out[0]['step'] = "#1=CARTESIAN_POINT('',(1.,0.,0.));\n#3=VERTEX_POINT('',#1);\n#5=MANIFOLD_SOLID_BREP('',#6);"
    link(out, feats)
    assert 'links' not in out[1]['sketch']
    out, feats = sample()
    feats[1].sketch.lines.append((1, 2))
    link(out, feats)
    assert 'links' not in out[1]['sketch']
    out, feats = sample()
    out.insert(1, {'type': 'extrude', 'name': 'Other'})
    link(out, feats)
    assert 'links' not in out[2]['sketch']
