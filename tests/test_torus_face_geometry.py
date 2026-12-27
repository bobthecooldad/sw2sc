from copy import deepcopy

from sw2sc import verify, xtgeom


def test_spindle_surface_is_exact_under_rotation_and_translation():
    center, axis, x = (2., -3., 4.), (0., 1., 0.), (1., 0., 0.)
    for major, minor in ((0.5, 1.), (1., 1.)):
        s = xtgeom.torus_surface(center, axis, x, major, minor)
        for u, v in ((0., 0.), (0.37, 1.24), (1.1, 2.7), (3.9, 3.2), (4., 4.)):
            p = xtgeom.sub(s(u, v), center)
            height = xtgeom.dot(p, axis)
            radius = (xtgeom.dot(p, p) - height * height) ** 0.5
            assert abs((radius - major) ** 2 + height ** 2 - minor ** 2) < 1e-12 or (
                abs((radius + major) ** 2 + height ** 2 - minor ** 2) < 1e-12)


def test_torus_axis_is_undirected_and_cone_axis_is_directed():
    torus = {"surface_type": "torus", "area": 20., "centroid": [2., 3., 4.], "exact": True,
             "torus": {"axis": [0., 1., 0.], "center": [2., 3., 4.], "major": 5., "minor": 1.}}
    reversed_axis = deepcopy(torus)
    reversed_axis["torus"]["axis"] = [0., -1., 0.]
    displaced = deepcopy(reversed_axis)
    displaced["torus"]["center"] = [2., 3.5, 4.]

    def close(a, b):
        return verify._geometry_close(verify._canonical_face(a), verify._canonical_face(b), "", 10.)

    assert close(torus, reversed_axis)
    assert not close(torus, displaced)
    cone = {"surface_type": "cone", "cone": {"axis": [0., 1., 0.], "apex": [0., 0., 0.], "half_angle_deg": 30.}}
    other_nappe = deepcopy(cone)
    other_nappe["cone"]["axis"] = [0., -1., 0.]
    assert not close(cone, other_nappe)


def test_plane_normal_orientation_ignores_tiny_leading_components():
    a = {"surface_type": "plane", "plane_normal": [-1.54e-11, 0.952424147199, -0.304775727104]}
    b = {"surface_type": "plane", "plane_normal": [0., 0.952424147199, -0.304775727104]}
    reversed_normal = {"surface_type": "plane", "plane_normal": [0., -0.952424147199, 0.304775727104]}
    tilted = {"surface_type": "plane", "plane_normal": [0., 0.952120, -0.305724]}

    def close(x, y):
        return verify._geometry_close(verify._canonical_face(x), verify._canonical_face(y), "", 1000.)

    assert close(a, b)
    assert close(a, reversed_normal)
    assert not close(a, tilted)
    assert not verify._geometry_close([0., 0., 0.], [0., 0., 0.], "plane_normal", 1000.)
    assert not verify._geometry_close([0., 0.], [0., 0.], "plane_normal", 1000.)


def test_cylinder_axis_projection_ignores_axis_direction_and_origin():
    a = {"surface_type": "cylinder", "cylinder": {"axis": [0., 1., 0.], "origin": [3., 4., 5.], "radius": 2.}}
    b = {"surface_type": "cylinder", "cylinder": {"axis": [0., -1., 0.], "origin": [3., -9., 5.], "radius": 2.}}
    assert verify._geometry_close(verify._canonical_face(a), verify._canonical_face(b), "", 100.)
    a["cylinder"]["axis"] = [0., 0., 0.]
    assert verify._canonical_face(a) is None
