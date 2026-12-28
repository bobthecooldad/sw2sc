import unittest

from sw2sc import xtgeom


class _Node:
    def __init__(self, name, **f):
        self.name, self.f = name, f


class _Model(dict):
    pass


def _spun(profile, **spun):
    surface = _Node("SPUN_SURF", profile=2, base=(0., 0., 0.), axis=(0., 0., 1.), x_axis=(1., 0., 0.), **spun)
    model = _Model({1: surface, 2: profile})
    brep = xtgeom.Converter.__new__(xtgeom.Converter)
    brep.p, brep._surf_eval = model, {}
    return brep.face_surface(1)


def _circle(centre, normal, x_axis, radius):
    return _Node("CIRCLE", centre=centre, normal=normal, x_axis=x_axis, radius=radius)


class SpunSurfaceTests(unittest.TestCase):
    def test_half_a_circle_about_the_axis_spins_into_an_exact_sphere(self):
        spec, _, approx = _spun(_circle((0., 0., 2.), (0., -1., 0.), (1., 0., 0.), 1.),
                                start_param=-1.5707963267948966, end_param=1.5707963267948966)
        assert not approx and spec[0] == "sphere" and spec[1] == (0., 0., 2.) and spec[4] == 1.


    def test_a_circle_clear_of_the_axis_spins_into_an_exact_torus(self):
        spec, _, approx = _spun(_circle((5., 0., 2.), (0., -1., 0.), (1., 0., 0.), 1.))
        assert not approx and spec[0] == "torus" and spec[4:] == (5., 1.)
        assert all(abs(a - b) < 1e-12 for a, b in zip(spec[1], (0., 0., 2.)))


if __name__ == "__main__":
    unittest.main()
