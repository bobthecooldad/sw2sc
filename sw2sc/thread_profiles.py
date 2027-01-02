"""A full-length internal thread whose source profile extends past a blind bore.

The source profile is swept from the mouth by the bore depth. Its leading edge
therefore reaches past the bore floor. SolidCraft's thread stops at that floor.
An extended bore and a joined core leave the same swept groove below it.
"""

import math


def _dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def _cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def profile(feats, thread):
    """Read the immediately following profile and recognize the basic 60 degree form."""
    if thread.kind != "thread" or 'length' in thread.thread:
        return None
    pitch = thread.thread.get('pitch', 0)
    if not pitch or pitch <= 0:
        return None
    i = next((i for i, f in enumerate(feats) if f is thread), None)
    if i is None or i + 2 >= len(feats) or feats[i + 1].kind != 'plane' or feats[i + 2].kind != 'sketch':
        return None
    sk = feats[i + 2].sketch
    if not sk or not sk.planes or sk.arcs or sk.circles or sk.splines or sk.ellipses or sk.conics:
        return None
    lines = [line for j, line in enumerate(sk.lines) if j not in sk.construction]
    if len(lines) != 4 or any(p not in sk.points for line in lines for p in line):
        return None
    pts = sorted(set((round(sk.points[p][0] * 1000, 8), round(sk.points[p][1] * 1000, 8))
                     for line in lines for p in line))
    depth, width = 5 * math.sqrt(3) * pitch / 16, 0.75 * pitch
    expected = [(0, 0), (0, width), (depth, 5 * pitch / 16), (depth, 7 * pitch / 16)]
    tol = max(1e-6, pitch * 1e-6)
    if len(pts) != 4 or any(math.dist(a, b) > tol for a, b in zip(pts, expected)):
        return None
    # Require the four actual edges of the trapezoid, not just its corners.
    edges = {frozenset((pts.index(tuple(round(v * 1000, 8) for v in sk.points[p])) for p in line)) for line in lines}
    if edges != {frozenset(e) for e in ((0, 1), (0, 2), (1, 3), (2, 3))}:
        return None
    (x, y, _n), origin = sk.planes[0][:2]
    return {'x': x, 'inward': y, 'origin': [v * 1000 for v in origin], 'pitch': pitch, 'width': width, 'depth': depth}


def prefix_end(feats, end):
    """Keep a thread's following source profile when evaluating its prefix."""
    return end + 2 if end and end <= len(feats) and profile(feats, feats[end - 1]) else end


def apply(feats, out, nid):
    """Apply a selected candidate only when its source bore and profile agree."""
    for thread in (f for f in feats if f.kind == 'thread'):
        ti = next((i for i, g in enumerate(out) if g.get('name') == thread.name and g.get('type') == 'thread'), None)
        hand = out[ti].pop('_source_profile_hand', None) if ti is not None else None
        if hand not in ('right', 'left'):
            continue
        form = profile(feats, thread)
        if not form or ti is None:
            continue
        cut = next((g for g in reversed(out[:ti]) if g.get('type') not in ('sketch', 'construction_plane')), None)
        if not cut or cut.get('type') != 'extrude' or cut.get('operation') != 'cut':
            continue
        ext = cut.get('extent', {})
        if set(ext) != {'convention', 'direction', 'distance'} or ext['direction'] not in ('positive', 'negative'):
            continue
        sk = next((g for g in out[:ti] if g.get('id') == cut.get('sketch') and g.get('type') == 'sketch'), None)
        if not sk or sk.get('plane', {}).get('type') != 'custom':
            continue
        plane = sk['plane']['plane']
        curves = sk['sketch']['curves']
        if len(curves) != 1 or curves[0].get('type') != 'circle' or curves[0].get('construction'):
            continue
        circle = curves[0]
        if cut.get('profiles') != {'type': 'curves', 'loops': [[circle.get('id')]]}:
            continue
        points = sk['sketch']['points']
        ci = circle.get('c')
        if not isinstance(ci, int) or not 0 <= ci < len(points) or math.hypot(*points[ci]['pos']) > 1e-7:
            continue
        normal = _cross(plane['x_dir'], plane['y_dir'])
        inward = [v * (1 if ext['direction'] == 'positive' else -1) for v in normal]
        radial = [a - b for a, b in zip(form['origin'], plane['origin'])]
        radius = circle['r']
        tol = max(1e-5, form['pitch'] * 1e-5)
        if abs(2 * radius - thread.thread.get('diameter', 0)) > tol:
            continue
        if radius <= 0 or abs(math.sqrt(_dot(radial, radial)) - radius) > tol or abs(_dot(radial, inward)) > tol:
            continue
        radial = [v / radius for v in radial]
        if _dot(radial, form['x']) < 1 - 1e-7 or _dot(inward, form['inward']) < 1 - 1e-7:
            continue
        source_cut = next((f for f in feats if f.name == cut['name'] and f.kind == 'cut'), None)
        if source_cut is None or not source_cut.depth_mm or source_cut.depth_mm <= 0 or source_cut.mid_plane \
                or source_cut.both_ways or source_cut.through_all or source_cut.thin_mm \
                or any(source_cut.draft_deg_sides or ()):
            continue
        # A circle can be rotated about its center without changing its profile.
        # This carries the source's start angle into SolidCraft's face frame.
        x = _cross(radial, normal)
        plane['x_dir'], plane['y_dir'] = x, _cross(normal, x)
        pitch, width, depth = form['pitch'], form['width'], form['depth']
        major = 2 * (radius + depth)
        original = ext['distance']
        # The native groove section reaches 0.1 pitch into the hole. Its axial
        # reach beyond the crest is that distance divided by sqrt(3).
        extension = width + 0.1 * pitch / math.sqrt(3)
        ext['distance'] = f'({original}) + {extension:.12f}'
        g = out[ti]
        g['face'] = [a + b * source_cut.depth_mm / 2 for a, b in zip(form['origin'], inward)]
        g['from'] = [a + b * 0.001 for a, b in zip(form['origin'], inward)]
        g.update(designation=f'Custom {major:.6f}x{pitch:.6f}x60', series='custom', hand=hand, start_on_face=True,
                 offset=f'{width / 2:.12f}', extent='length', length=original, face_as_drawn=True)
        core_name = thread.name + ' Core'
        core_sketch = {'id': nid, 'name': core_name + ' Sketch', 'type': 'sketch', 'suppressed': False,
                       'plane': {'type': 'offset', 'base': {'type': 'custom', 'plane': dict(plane)},
                                 'distance': ('-' if ext['direction'] == 'negative' else '') + f'({original})'},
                       'sketch': sk['sketch']}
        core = {'id': nid + 1, 'name': core_name, 'type': 'extrude', 'suppressed': False,
                'sketch': nid, 'operation': 'join', 'profiles': {'type': 'curves', 'loops': [[circle['id']]]},
                'extent': {'convention': 'total_distance', 'direction': ext['direction'],
                           'distance': f'{extension + pitch / 8:.12f}'}}
        out[ti + 1:ti + 1] = [core_sketch, core]
        nid += 2
    return nid
