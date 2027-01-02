"""An editable radial section for a circular boss whose top round reaches its base."""
import math


def section_plan(boss, fillet, extrude, sketch):
    """Return source-backed circles and their radius dimensions, or reject the selection."""
    h, r = boss.depth_mm, fillet.radius_mm
    if (boss.kind != 'boss' or fillet.kind != 'fillet' or boss.own_body or boss.both_ways or boss.through_all
            or boss.draft_deg_sides or boss.thin_mm or fillet.full_round or fillet.variable_radii_mm
            or not h or not r or not math.isfinite(h) or not math.isfinite(r) or not (0 < h < r) or extrude.get('type') != 'extrude'
            or extrude.get('operation') != 'join' or sketch.get('plane', {}).get('type') != 'custom'):
        return None
    ext = extrude.get('extent', {})
    if ext.get('direction') not in ('positive', 'negative') or any(k not in ('convention', 'direction', 'distance') for k in ext):
        return None
    try:
        distance = float(ext['distance'])
        if not math.isfinite(distance) or abs(distance - h) > 1e-7:
            return None
    except (KeyError, TypeError, ValueError):
        return None
    s = sketch['sketch']
    curves = s['curves']
    loops = extrude.get('profiles', {}).get('loops', [])
    if not 1 <= len(loops) <= 8 or any(len(loop) != 1 for loop in loops):
        return None
    ids = [loop[0] for loop in loops]
    drawn = [c for c in curves if not c.get('construction')]
    if len(set(ids)) != len(ids) or len(drawn) != len(ids) or any(c['type'] != 'circle' or c['id'] not in ids for c in drawn):
        return None
    ends = []
    for a, b in fillet.edges:
        end, side = (a, b) if a[0] == 'end' else (b, a)
        if end[0] != 'end' or side[0] != 'side' or end[1] != boss.fid or side[1] != boss.fid or end[2] != 1:
            return None
        ends.append(side[2])
    if sorted(ends) != list(range(1, len(ids) + 1)):
        return None
    cs = s['constraints']
    result = []
    for cid in ids:
        at = next(i for i, c in enumerate(curves) if c['id'] == cid)
        circle = curves[at]
        group = {at}
        while True:
            more = {c[k] for c in cs if c['type'] == 'equal' and (c['a'] in group or c['b'] in group)
                    for k in ('a', 'b')}
            if more <= group:
                break
            group |= more
        dims = [c for c in cs if c['type'] in ('radius', 'diameter') and c.get('c') in group
                and c.get('param') and not c.get('driven')]
        if len(dims) != 1:
            return None
        dim = dims[0]
        radius = circle['r']
        want = dim['value'] / (2 if dim['type'] == 'diameter' else 1)
        if not math.isfinite(radius) or abs(radius - want) > 1e-6 or radius <= math.sqrt(r*r - (r-h)**2):
            return None
        center = s['points'][circle['c']]['pos']
        if any(math.dist(center, s['points'][other['c']]['pos']) <= radius + other['r'] + 1e-7 for other, _, _ in result):
            return None
        result.append((circle, dim['param'], dim['type'] == 'diameter'))
    return result


def replace(out, nid, boss, fillet):
    """Replace the final extrude with revolved sections. Return the next id on success."""
    if not out or out[-1].get('type') != 'extrude' or out[-1].get('name') != boss.name:
        return None
    ext = out[-1]
    sketch = next((g for g in out if g.get('id') == ext.get('sketch') and g.get('type') == 'sketch'), None)
    if not sketch:
        return None
    plan = section_plan(boss, fillet, ext, sketch)
    if not plan:
        return None
    plane = sketch['plane']['plane']
    x, y = plane['x_dir'], plane['y_dir']
    normal = [x[1]*y[2]-x[2]*y[1], x[2]*y[0]-x[0]*y[2], x[0]*y[1]-x[1]*y[0]]
    if ext['extent']['direction'] == 'negative':
        normal = [-v for v in normal]
    from .design import param_name
    h, f = boss.depth_mm, fillet.radius_mm
    additions = []
    for i, (circle, dim, diameter) in enumerate(plan):
        center = sketch['sketch']['points'][circle['c']]
        u, v = center['pos']
        origin = [plane['origin'][k] + u*x[k] + v*y[k] for k in range(3)]
        r = circle['r']
        major = r - math.sqrt(f*f - (f-h)**2)
        coords = [(0,0), (0,0), (r,0), (major,h), (0,h), (major,h-f)]
        pts = [{'id': 'origin' if j == 0 else f'p{j}', 'pos': list(p), 'fixed': j in (0,1)} for j,p in enumerate(coords)]
        pts[1]['link'] = 'j1'
        curves = [{'id':'l1','type':'line','a':1,'b':2}, {'id':'a1','type':'arc','a':2,'b':3,'c':5},
                  {'id':'l2','type':'line','a':3,'b':4}, {'id':'l3','type':'line','a':4,'b':1},
                  {'id':'l4','type':'line','a':1,'b':4,'construction':True,'centerline':True}]
        cons = [{'type':'horizontal_points','p':1,'q':2}, {'type':'vertical_points','p':1,'q':4},
                {'type':'horizontal','l':2}, {'type':'vertical_points','p':3,'q':5},
                {'type':'radius','c':1,'param':param_name(fillet.name,'D1'),'value':f},
                {'type':'distance_x','p':1,'q':2,'param':dim + '_radius' if diameter else dim,'value':r},
                {'type':'distance_y','p':1,'q':4,'param':param_name(boss.name,'D1'),'value':h}]
        for j,c in enumerate(cons):
            c['id'] = f'k{j+1}'
        point = {'type':'sketch_point','sketch':sketch['id'],'point':center['id']}
        base = {'type':'custom','plane':{'origin':origin,'x_dir':x,'y_dir':normal}}
        sid = nid - 1 + 2*i
        additions.append({'id':sid,'name':f'{boss.name} section {i+1}','type':'sketch','suppressed':False,
            'plane':{'type':'through_point','base':base,'point':point},
            'sketch':{'points':pts,'curves':curves,'constraints':cons,'links':[{'id':'j1','kind':'project','source':point}],
                      'counters':{'a':1,'l':4,'c':0,'k':len(cons)}}})
        name = fillet.name if i == len(plan)-1 else f'{boss.name} round {i+1}'
        additions.append({'id':sid+1,'name':name,'type':'revolve','sketch':sid,'suppressed':False,'operation':'join',
            'profiles':{'type':'curves','loops':[['l1','a1','l2','l3']]},
            'axis':{'type':'sketch_line','curve':'l4'},'angle':'360','convention':'sketch_normal'})
    out.pop()
    out.extend(additions)
    return nid - 1 + 2*len(plan)
