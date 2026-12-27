"""Closed (ring) faces and edges of the saved solid: a full-ring fillet is built whole, runs
smoothly through its seam, and points are projected round a periodic surface's seam."""
import math
import unittest

from sw2sc import nurbs, parasolid, xtgeom

TAU = 2 * math.pi


def wavy(t):
    """A smooth closed curve whose curvature varies, also at t = 0."""
    r = 10 + 2 * math.sin(3 * t + 0.4)
    return (r * math.cos(t), r * math.sin(t), math.sin(2 * t + 1.0))


def off_wavy(p, t):
    """How far p is from the curve near its parameter t."""
    step = 0.02
    for _ in range(60):
        t, step = min(((math.dist(wavy(t + d), p), t + d) for d in (-step, 0, step)))[1], step * 0.7
    return math.dist(wavy(t), p)


def ring_loop(n, start=0.0):
    """A loop of one closed edge: a circle of radius 10 about z, whose vertex is at angle start."""
    v = xtgeom.Vertex((10 * math.cos(start), 10 * math.sin(start), 0.0))
    e = xtgeom.Edge(v, v, ("circle", (0, 0, 0), (0, 0, 1), (1, 0, 0), 10.0), True)
    spine = [(12 * math.cos(TAU * i / n), 12 * math.sin(TAU * i / n), 0.0) for i in range(n)]
    return xtgeom.Loop([(e, True)]), spine + spine[:1]


class RingCurves(unittest.TestCase):
    def test_a_closed_curve_is_as_good_at_its_seam_as_elsewhere(self):
        def worst(first):
            """The largest gap in the two spans either side of t = 0, the seam at point first."""
            pts = [wavy(TAU * (first + i) / 48) for i in range(48)]
            c = nurbs.interpolate_ring(pts + pts[:1])
            lo, hi = c.domain
            self.assertEqual(c(lo), c(hi))
            on = [(first / 48 + i / 960, c(lo + (hi - lo) * i / 960)) for i in range(961)]
            return max(off_wavy(p, TAU * t) for t, p in on if min(t % 1, -t % 1) < 2 / 48)
        self.assertLess(worst(0), 1.2 * worst(24))

    def test_cutting_a_ring_leaves_no_sliver_of_a_span(self):
        # points a hair from even put averaged knots a hair from them
        at = [TAU * i / 128 + 1e-8 * math.sin(5 * i) for i in range(128)]
        pts = [(math.cos(t), math.sin(t), 0.0) for t in at]
        c = nurbs.interpolate_ring(pts + pts[:1])
        legs = [math.dist(a, b) for a, b in zip(c.P, c.P[1:])]
        self.assertGreater(min(legs), 0.1 * max(legs))

    def test_a_ring_surface_is_smooth_through_its_seam(self):
        grid = [[(p[0], p[1], p[2] + 0.1 * j) for j in range(6)] for p in (wavy(TAU * i / 48) for i in range(48))]
        s = nurbs.interpolate_grid(grid + grid[:1], 3, ring=True)
        (u0, u1), (v0, v1) = s.domain
        for v in (v0, (v0 + v1) / 2, v1):
            (q0, a, _), (q1, b, _) = s.slopes(u0, v), s.slopes(u1, v)
            self.assertLess(math.dist(q0, q1), 1e-12)
            self.assertLess(math.dist(a, b), 1e-6 * math.hypot(*a))

    def test_a_loop_with_a_corner_at_its_start_keeps_it(self):
        pts = [(i / 8, 0.0, 0.0) for i in range(8)] + [(1.0 - i / 8, i / 8, 0.0) for i in range(9)] \
            + [(0.0, 1.0 - i / 8, 0.0) for i in range(1, 9)]
        c = xtgeom._interp(pts)
        a, b = c.P[1], c.P[-2]
        self.assertAlmostEqual(a[1], 0.0, delta=0.02)
        self.assertAlmostEqual(b[0], 0.0, delta=0.02)


class RingFaces(unittest.TestCase):
    def test_a_ring_is_seen_wherever_its_vertex_is(self):
        # nine samples of a closed edge leave an eighth of the ring unseen
        for start in (0.0, 0.3, TAU / 16, 3.0):
            lp, spine = ring_loop(64, start)
            self.assertTrue(xtgeom._runs_round(spine, [lp]), start)

    def test_a_loop_beside_the_ring_axis_does_not_run_round(self):
        _, spine = ring_loop(64)
        for at in ((12.0, 0.0, 0.0), (0.0, -12.0, 0.0)):
            v = xtgeom.Vertex((at[0] + 1.0, at[1], 0.0))
            e = xtgeom.Edge(v, v, ("circle", at, (0, 0, 1), (1, 0, 0), 1.0), True)
            self.assertFalse(xtgeom._runs_round(spine, [xtgeom.Loop([(e, True)])]))


class PeriodicFeet(unittest.TestCase):
    def tube(self):
        """A cylinder-like periodic surface: uniform cubic round it, linear along it."""
        n = 24
        ring = [(math.cos(TAU * i / n), math.sin(TAU * i / n)) for i in range(n)]
        grid = [[(x, y, 0.0), (x, y, 1.0)] for x, y in ring + ring[:3]]
        s = nurbs.Surface(3, 1, [i - 3.0 for i in range(n + 7)], [0.0, 0.0, 1.0, 1.0], grid)
        s.periodic = (True, False)
        return s.clamped()

    def test_clamping_keeps_the_surface(self):
        s = self.tube()
        self.assertEqual(s.U[:4], [0.0] * 4)
        self.assertEqual(s.U[-4:], [24.0] * 4)
        for i in range(49):
            # every point of the uniform cubic lies between its control points' circle and chord
            self.assertAlmostEqual(math.hypot(*s(i / 2, 0.5)[:2]), 0.9886, delta=0.001)

    def test_a_foot_beside_the_seam_goes_round_it(self):
        s = self.tube()
        b = xtgeom.Converter(parasolid.Partition("", "", {}, []))
        b._surf_eval[5] = (s, s.domain)
        seam = math.atan2(*reversed(s(0.0, 0.5)[:2]))
        for d in (-0.05, -1e-3, 0.0, 1e-3, 0.05):
            p = (1.2 * math.cos(seam + d), 1.2 * math.sin(seam + d), 0.5)
            q, nrm = b._foot_numeric(5, p)
            self.assertAlmostEqual(math.atan2(q[1], q[0]), seam + d, delta=2e-4)
            self.assertAlmostEqual(abs(nrm[0] * p[0] + nrm[1] * p[1]) / 1.2, 1.0, delta=1e-3)


class SurfaceSlopes(unittest.TestCase):
    def test_slopes_match_differences(self):
        g = [[(i + 0.1 * j * j, j + 0.2 * (i % 3), math.sin(i + 2 * j)) for j in range(5)] for i in range(6)]
        w = [[1 + 0.1 * ((i + 2 * j) % 4) for j in range(5)] for i in range(6)]
        for weights in (None, w):
            s = nurbs.Surface(3, 2, [0, 0, 0, 0, 0.3, 0.5, 1, 1, 1, 1], [0, 0, 0, 0.4, 0.7, 1, 1, 1], g, weights)
            h = 1e-6
            for u, v in ((0.1, 0.2), (0.45, 0.55), (0.9, 0.95)):
                q, su, sv = s.slopes(u, v)
                self.assertLess(math.dist(q, s(u, v)), 1e-12)
                for k in range(3):
                    self.assertAlmostEqual(su[k], (s(u + h, v)[k] - s(u - h, v)[k]) / (2 * h), delta=1e-6)
                    self.assertAlmostEqual(sv[k], (s(u, v + h)[k] - s(u, v - h)[k]) / (2 * h), delta=1e-6)


class ClosedEdges(unittest.TestCase):
    def test_a_coarse_closed_edge_is_put_on_its_curve(self):
        b = xtgeom.Converter(parasolid.Partition("", "", {}, []))
        b.on_intersection = lambda _n, q: tuple(x / math.hypot(*q) for x in q)
        pts = [(math.cos(TAU * i / 6), math.sin(TAU * i / 6), 0.0) for i in range(7)]
        c = b.snap_to(None, nurbs.interpolate(pts, 3), pts[0], pts[0])
        lo, hi = c.domain
        worst = max(abs(math.hypot(*c(lo + (hi - lo) * i / 1000)) - 1) for i in range(1001))
        self.assertLess(worst, 1e-6)

    def test_a_crossing_of_two_cylinders_lies_on_both_all_along(self):
        r, big = 0.002, 0.005       # one along z through one along x, fitted through n points

        def at(t):
            return r * math.cos(t), r * math.sin(t), math.sqrt(big ** 2 - (r * math.sin(t)) ** 2)
        b = xtgeom.Converter(parasolid.Partition("", "", {}, []))
        b.on_intersection = lambda _n, q: at(math.atan2(q[1], q[0]))
        for n in (24, 40, 48):
            c = b.snap_to(None, nurbs.interpolate([at(TAU * (i % n) / n) for i in range(n + 1)], 3), at(0), at(0))
            lo, hi = c.domain
            pts = [c(lo + (hi - lo) * i / 3001) for i in range(3002)]
            worst = max(max(abs(math.hypot(p[0], p[1]) - r), abs(math.hypot(p[1], p[2]) - big)) for p in pts)
            self.assertLess(worst, 2e-9, n)


class TouchingSurfaces(unittest.TestCase):
    """Two unit-ish cylinders along z that meet along a line at x = 1 at a small angle."""

    def converter(self, angle):
        def cylinder(i, centre):
            return parasolid.Node(51, "CYLINDER", i, {"pvec": centre, "axis": (0.0, 0.0, 1.0),
                                                      "x_axis": (1.0, 0.0, 0.0), "radius": 0.01})
        # the second turned about the shared line
        c = (0.01 - 0.01 * math.cos(angle), -0.01 * math.sin(angle), 0.0)
        return xtgeom.Converter(parasolid.Partition("", "", {1: cylinder(1, (0.0, 0.0, 0.0)), 2: cylinder(2, c)}, []))

    def test_a_point_of_a_grazing_line_stays_there(self):
        # 2e-10 m off one surface, which is as near as files store it
        q = (0.01 + 2e-10, 0.0, 0.003)
        b = self.converter(0.0005)
        self.assertGreater(math.dist(b.solve_two((0.01, 2e-6, 0.003), 1, 0.0, 2, 0.0, 12), (0.01, 2e-6, 0.003)), 1e-6)
        for q in (q, (0.01, 2e-6, 0.003)):
            self.assertLess(math.dist(b.meeting_point(q, 1, 2), q), 1e-9)

    def test_a_point_beside_a_crossing_line_goes_onto_it(self):
        b = self.converter(0.5)
        self.assertLess(math.dist(b.meeting_point((0.0101, 1e-4, 0.003), 1, 2), (0.01, 0.0, 0.003)), 1e-9)


if __name__ == "__main__":
    unittest.main()
