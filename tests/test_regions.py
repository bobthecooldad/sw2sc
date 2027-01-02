"""The regions of a sketch an extrude takes, read from its own record."""
import copy
import struct
import unittest

from sw2sc import regions
from sw2sc.design import _sweep_path_curves
from sw2sc.features import Feature, Sketch
from sw2sc.sketchread import _arc_ends

LEFT, RIGHT = "moSegmRightTrimEdgeIdRep_c", "moSegmLeftTrimEdgeIdRep_c"    # the side the region is on
SKETCH, STAMP = 7, 0x5A000001
F03F = b"\xf0\x3f"


def head(number, own, styled=False):
    style = b"\xff" * 4 + b"\x05\x00\xff\xff" if styled else b"\xff" * 8
    return (struct.pack("<II", number, own) + b"\xff\xff\x01\x00\x01" + style + b"\x00\x00\x80\xbf" + bytes(16) +
            b"\x80\xbf\x00\x00" + F03F)


def point(own, x, y):
    return head(0, own) + b"\x1e\x00" + struct.pack("<dd", x, y) + bytes(12)


def curve(number, a, c, centre=None, sense=1, styled=False, flag=1):
    tail = (centre, 0xFFFE, 0, 0, 0, 0) if centre is not None else (0,) * 6
    return head(number, 100 + number, styled) + struct.pack("<HHH", a, c, flag) + bytes(10) + struct.pack("<i6H", sense, *tail) + bytes(8)


def declared(name):
    return b"\xff\xff\x01\x00" + struct.pack("<H", len(name)) + name.encode()


class Record:
    """Writes a region choice: each class is declared once, then given by its number."""
    def __init__(self):
        self.seen = {}

    def cls(self, name):
        if name in self.seen:
            return struct.pack("<H", self.seen[name])
        self.seen[name] = 0x8001 + len(self.seen)
        return declared(name)

    def ref(self, name, number):
        return (self.cls(name) + b"\0\0" + self.cls("moFR_c") + b"\0\0" + struct.pack("<II", SKETCH, STAMP) +
                (struct.pack("<II", number, 0) if number else bytes(6)))

    def choice(self, picked, listed=(), vertex=False):
        """picked: for each region its edges (before, after, own, class). listed: a region the sketch
        lists before it. vertex: each edge carries one."""
        out = b""
        if listed:
            out += struct.pack("<I", 100001) + self.regions([listed], False)
        return out + self.cls("moContourChooser_c") + struct.pack("<H", len(picked)) + self.regions(picked, vertex)

    def regions(self, picked, vertex):
        out = b""
        for edges in picked:
            out += self.cls("moOneContour_c") + struct.pack("<H", len(edges))
            for before, after, own, side in edges:
                out += (self.cls("moEdgeRef_c") + b"\x01" + bytes(7) + struct.pack("<I", 4) + b"\x03\x00\0\0" + bytes(4) + b"\x11" * 16 +
                        (self.cls("moVertexRef_c") + b"\xff" * 8 + b"\x22" * 30 + b"\x02" + bytes(11) if vertex else
                         # (a model edge can have a vertex that does not end as the others do)
                         self.cls("moVertexRef_c") + b"\xff" * 8 + b"\x22" * 30 if not (before or after or own) else b"\0\0") + self.ref("moFaceRep_c", 0) + self.ref(side, before) + self.ref(side, after) + self.ref(side, own))
        return out


def part(points, curves, picked, lines=(), arcs=(), circles=(), cut=0, outlines=(), **how):
    """(The stream, its features): a sketch with these records, and a boss that picks regions of it."""
    b = bytes(16) + b"".join(point(n + 1, *p) for n, p in enumerate(points)) + b"".join(curves)
    sk = Sketch("Sketch1", 16, end=len(b))
    sk.points = {n + 1: p for n, p in enumerate(points)}
    sk.lines, sk.arcs, sk.circles = list(lines), list(arcs), list(circles)
    f = Feature("sketch", "Sketch1", 16, "", sketch=sk)
    f.fid = SKETCH
    record = Record().choice(picked, **how)
    for n, numbers in enumerate(outlines):      # outlines picked by a curve, or by all of theirs
        numbers = numbers if isinstance(numbers, tuple) else (numbers,)
        record += (b"\x10\x90" + struct.pack(f"<H{len(numbers)}I", len(numbers), *numbers) + struct.pack("<HII", 1, n, 1) + b"\xff" * 12 +
                   struct.pack("<II", 5, 5))
    b += bytes(8) + (record[:-cut] if cut else record) + bytes(40)
    boss = Feature("boss", "Boss1", len(b), "", profile="Sketch1")
    return b + bytes(16), [f, boss]


def alone(own, side):
    return [(own, own, own, side)]


# two circles of radius 10 that cross, and the points on their rims
CROSSED = [(0.0, 0.0), (0.01, 0.0), (0.012, 0.0), (0.022, 0.0)]


def crossed(sense=1):
    return [curve(1, 1, 1, 0, sense), curve(2, 3, 3, 2, sense)]


class RegionTests(unittest.TestCase):
    def test_indexed_circle_edges_and_region_bounds(self):
        def circle(bad=False):
            r = Record()
            out = struct.pack("<H", 4)
            for index in range(4):
                out += r.cls("moEdgeRef_c")
                out += struct.pack("<III", 4, 2 if bad and index == 1 else index, 5)
                out += b"\x03\0\0\0" + bytes(4) + b"\x11" * 16
                out += r.cls("moVertexRef_c") + b"\x22" * 60
                out += r.ref("moFaceRep_c", 0)
                for _ in range(3):
                    out += r.ref(LEFT, 15)
            return r, out

        r, data = circle()
        p = len(data)
        data += b"\0\0\0\0\x01\0" + r.cls("moRegionBound_c") + struct.pack("<Idddd", 1, 1, 2, 3, 4)
        got = regions._contour(data, 0, {SKETCH}, None)
        self.assertEqual([x[:3] for x in got[0]], [(15, 15, 15)] * 4)
        self.assertEqual(regions._region_bound(data, p)[1], (1, 2, 3, 4))
        self.assertIsNone(regions._contour(circle(True)[1], 0, {SKETCH}, None))

    def test_corner_cells_use_their_recorded_bounds_and_straight_supports(self):
        sk = Sketch("S", 0)
        sk.points = {1: (0, 0), 2: (1, -1), 3: (1, 1), 4: (-1, 1), 5: (-1, -1)}
        sk.lines = [(2, 3), (4, 3), (2, 5), (4, 5)]
        sk.circles = [(1, 1)]
        sk.planes = [(((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 2), "test")]
        regions_read = [[("c1", "inside")], [("c1", "outside"), ("l1", "left"), ("?9", None)],
                        [("c1", "outside"), ("l3", "right"), ("?10", None)],
                        [("c1", "outside"), ("l4", "left"), ("l2", "right")]]
        q = 2 ** 0.5
        bounds = [(0, 0, 2, 2*q), (.5, .5, 2, q), (.5, -.5, 2, q), (-.5, .5, 2, q)]
        resolved = regions._round_corner_regions(sk, regions_read, bounds)
        self.assertEqual(resolved, [[("c1", "inside")], [("c1", "outside"), ("l1", "left"), ("l2", "right")],
                                    [("c1", "outside"), ("l1", "left"), ("l3", "right")],
                                    [("c1", "outside"), ("l4", "left"), ("l2", "right")]])
        bad = list(bounds)
        bad[2] = (.4, -.5, 2, q)
        self.assertIsNone(regions._round_corner_regions(sk, regions_read, bad))
        sk.construction.add(1)
        self.assertIsNone(regions._round_corner_regions(sk, regions_read, bounds))

    def read(self, *args, **kw):
        b, feats = part(*args, **kw)
        regions.read(b, feats)
        return feats[0].sketch, feats[1]

    def test_the_part_of_one_circle_outside_the_other(self):
        edges = [(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]
        sk, boss = self.read(CROSSED, crossed(), [edges], circles=[(1, 0.01), (3, 0.01)])
        self.assertEqual(boss.regions, [[("c1", "inside"), ("c2", "outside")]])
        self.assertEqual(regions.profiles(sk, boss.regions), {"type": "sided_curves", "loops": [
            [{"curve": "c1", "side": "inside"}, {"curve": "c2", "side": "outside"}]]})
        self.assertEqual(regions.profiles(sk, boss.regions, True), {"type": "curves", "loops": [["c1", "c2"]]})

    def test_a_clockwise_circle_has_its_inside_on_the_right(self):
        edges = [(2, 2, 1, RIGHT), (1, 1, 2, LEFT)]
        _sk, boss = self.read(CROSSED, crossed(-1), [edges], circles=[(1, 0.01), (3, 0.01)])
        self.assertEqual(boss.regions, [[("c1", "inside"), ("c2", "outside")]])

    def test_a_curve_no_record_draws_is_an_edge_of_the_body(self):
        _sk, boss = self.read(CROSSED, crossed(), [[(9, 9, 1, LEFT), (1, 1, 9, RIGHT)]], circles=[(1, 0.01), (3, 0.01)])
        self.assertEqual((boss.regions, bool(boss.regions_unread)), (None, True))
        self.assertEqual(boss.edge_regions[1], [[("c1", "inside"), ("?9", "right")]])

    def test_model_edges_between_two_pieces_of_a_curve_are_passed_over(self):
        # (a number of 0 is an edge of the model; one with no numbers at all has its own vertex)
        edges = [(2, 0, 1, LEFT), (0, 0, 0, LEFT), (0, 2, 1, LEFT), (1, 1, 2, RIGHT)]
        for start in range(4):
            _sk, boss = self.read(CROSSED, crossed(), [edges[start:] + edges[:start]], circles=[(1, 0.01), (3, 0.01)])
            self.assertEqual({frozenset(r) for r in boss.regions}, {frozenset([("c1", "inside"), ("c2", "outside")])})

    def test_a_model_edge_between_two_curves_is_not_read(self):
        edges = [(2, 0, 1, LEFT), (0, 0, 0, LEFT), (0, 1, 2, RIGHT)]
        _sk, boss = self.read(CROSSED, crossed(), [edges], circles=[(1, 0.01), (3, 0.01)])
        self.assertEqual((boss.regions, boss.regions_unread), (None, "region 1 of its record does not read"))

    def test_a_whole_loop_goes_by_its_curves(self):
        points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)]
        sk, boss = self.read(points, crossed(), [alone(2, LEFT)], circles=[(1, 0.01), (3, 0.01)])
        self.assertEqual(regions.profiles(sk, boss.regions), {"type": "curves", "loops": [["c2"]]})

    def test_a_curve_only_the_record_has_is_added(self):
        # half a disc: its arc is drawn clockwise in a line style of its own, and read as construction
        points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0)]
        curves = [curve(1, 1, 2), curve(2, 1, 2, 0, -1, styled=True, flag=0)]
        # along the line leftwards the lower half is on the left, and the arc runs 2 -> 1 anticlockwise
        edges = [(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]
        sk, boss = self.read(points, curves, [edges], lines=[(2, 3)])
        self.assertEqual(sk.arcs, [(2, 3, 1)])
        self.assertEqual(sk.arc_starts, {0: 3})
        self.assertEqual(_arc_ends(sk, 2, 3, 1, 0), (3, 2))
        self.assertEqual(boss.regions, [[("l1", "left"), ("a1", "inside")]])

    def test_a_list_of_outlines_can_pick_the_whole_sketch(self):
        points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)]
        for classes in ((declared("suObArray"), declared("moSketchChain_c")), (b"\x10\x91", b"\x12\x91")):
            for kind, picked, want in ((1, [], [[("c1", "inside")]]), (2, [], None), (2, [alone(2, LEFT)], [[("c2", "inside")]])):
                b, feats = part(points, crossed(), picked, circles=[(1, 0.01), (3, 0.01)], outlines=(1,))
                at = b.rindex(b"\x10\x90")
                head = struct.pack("<H", kind) + classes[0] + b"\x01\0" + classes[1]
                feats[1].offset += len(head) - 2
                regions.read(b[:at] + head + b[at + 2:], feats)
                self.assertEqual(feats[1].regions, want)

    def test_a_line_its_records_call_construction_is_construction(self):
        # a square with its diagonals: one is construction, the other is drawn over a real line
        points = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01)]
        curves = [curve(1, 0, 1), curve(2, 1, 2), curve(3, 2, 3), curve(4, 3, 0), curve(0, 2, 0, flag=0), curve(0, 1, 3, flag=0), curve(5, 3, 1)]
        sk, _boss = self.read(points, curves, [], lines=[(1, 2), (2, 3), (3, 4), (4, 1), (1, 3), (2, 4)])
        self.assertEqual(sk.construction, {4})

    def test_a_circle_only_an_arcs_record_has_is_that_arc(self):
        # two circles: one is a hole, the other was taken for a circle through a wrong point
        points = [(-0.004, 0.0), (0.004, 0.0), (0.0, 0.003), (0.05, 0.0), (0.052, 0.0)]
        b, feats = part(points, [curve(1, 0, 1), curve(2, 0, 1, 2), curve(3, 4, 4, 3)], [], lines=[(1, 2)], circles=[(3, 0.002), (4, 0.002)])
        sk = feats[0].sketch
        sk.curve_of = {("arc", 7): "c1", ("arc", 8): "c2"}
        regions.read(b, feats)
        self.assertEqual((sk.arcs, sk.circles), ([(1, 2, 3)], [(4, 0.002)]))
        self.assertEqual(sk.curve_of, {("arc", 7): "a1", ("arc", 8): "c1"})
        self.assertEqual(sk.numbered, {1: "l1", 2: "a1", 3: "c1"})

    def test_an_arc_between_two_centres_takes_the_one_its_record_has(self):
        # a chord with an arc; the handles left its centre open between (0, 3) and (0, -8)
        points = [(-0.004, 0.0), (0.004, 0.0), (0.0, 0.003)]
        b, feats = part(points, [curve(1, 0, 1), curve(2, 0, 1, 2)], [], lines=[(1, 2)], arcs=[(1, 2, 9)])
        sk = feats[0].sketch
        sk.points[9], sk.alt_centres = (0.0, -0.008), {0: (0.0, 0.008)}
        regions.read(b, feats)
        self.assertEqual((sk.arcs, sk.alt_centres), ([(1, 2, 3)], {}))
        self.assertEqual(sk.numbered, {1: "l1", 2: "a1"})

    def test_a_profile_has_its_curves_by_their_records_numbers(self):
        # a square and a circle; number 3 is on two records, and 5 is a line the handles did not give
        points = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01), (0.05, 0.0), (0.055, 0.0)]
        curves = [curve(17, 1, 2), curve(4, 0, 1), curve(3, 2, 3), curve(3, 3, 0), curve(5, 0, 2), curve(9, 5, 5, 4), curve(11, 1, 0)]
        sk, _boss = self.read(points, curves, [], lines=[(1, 2), (2, 3), (3, 4), (4, 1)], circles=[(5, 0.005)])
        self.assertEqual(sk.numbered, {17: "l2", 4: "l1", 9: "c1", 11: "l1"})
        self.assertEqual(len(sk.lines), 4)

    def test_what_does_not_read_leaves_the_feature_as_it_was(self):
        circles = [(1, 0.01), (3, 0.01)]
        for picked, cut in (([alone(9, LEFT)], 0), ([alone(1, LEFT)], 30), ([[(2, 2, 1, LEFT)]], 0)):
            sk, boss = self.read(CROSSED, crossed(), picked, circles=circles, cut=cut)
            self.assertIsNone(boss.regions)
            self.assertTrue(boss.regions_unread)
            self.assertEqual((sk.circles, sk.problems), (circles, []))

    def test_a_sweep_runs_along_the_chain_of_its_path_sketch(self):
        # an L whose sketch also holds a line from the origin; the chain names two of the three
        points = [(0.0, 0.0), (0.0, 0.02), (0.01, 0.0), (0.01, 0.01), (0.03, 0.01)]
        curves = [curve(1, 0, 1), curve(4, 2, 3), curve(6, 3, 4)]
        for chain, want in (([6, 4], ["l3", "l2"]), ([4, 1], []), ([4, 5], []), ([], [])):
            b, feats = part(points, curves, [], lines=[(1, 2), (3, 4), (4, 5)])
            feats[0].sketch.chain = chain
            feats[1].kind, feats[1].profile, feats[1].path = "sweep", None, "Sketch1"
            regions.read(b, feats)
            self.assertEqual(feats[0].sketch.chain_curves, want)
        feats[0].sketch.chain_curves = ["l3", "l2"]
        self.assertEqual(_sweep_path_curves(feats[0].sketch), ["l3", "l2"])

    def test_an_edge_with_a_vertex(self):
        edges = [(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]
        _sk, boss = self.read(CROSSED, crossed(), [edges], circles=[(1, 0.01), (3, 0.01)], vertex=True)
        self.assertEqual(boss.regions, [[("c1", "inside"), ("c2", "outside")]])

    def test_the_sketchs_own_list_of_regions_is_no_choice(self):
        circles = [(1, 0.01), (3, 0.01)]
        _sk, boss = self.read(CROSSED, crossed(), [], circles=circles, listed=alone(1, LEFT))
        self.assertEqual((boss.regions, boss.regions_unread), (None, ""))
        _sk, boss = self.read(CROSSED, crossed(), [alone(2, LEFT)], circles=circles, listed=alone(1, LEFT))
        self.assertEqual(boss.regions, [[("c2", "inside")]])

    def test_an_outline_and_its_hole_in_one_run(self):
        points = [(0.0, 0.0), (0.01, 0.0), (0.001, 0.0), (0.003, 0.0)]
        edges = [(None, None, 1, LEFT), (None, 1, 2, RIGHT), (None, None, 2, RIGHT), (None, 2, 1, LEFT)]
        _sk, boss = self.read(points, crossed(), [edges], circles=[(1, 0.01), (3, 0.002)])
        self.assertEqual(boss.regions, [[("c1", "inside")]])

    def test_an_outline_in_pieces_and_its_hole_in_one_run(self):
        points = [(0.0, 0.0), (0.01, 0.0), (0.001, 0.0), (0.003, 0.0)]
        edges = [(None, None, 1, LEFT), (1, 1, 1, LEFT), (None, 1, 2, RIGHT), (None, None, 2, RIGHT), (None, 2, 1, LEFT)]
        _sk, boss = self.read(points, crossed(), [edges], circles=[(1, 0.01), (3, 0.002)])
        self.assertEqual(boss.regions, [[("c1", "inside")]])

    # half a disc with a smaller one as its hole: a line and an arc each
    NESTED = dict(lines=[(3, 2), (6, 5)], arcs=[(2, 3, 1), (5, 6, 4)])

    def nested(self, edges, **how):
        points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0), (0.0, 0.004), (0.002, 0.004), (-0.002, 0.004)]
        curves = [curve(1, 2, 1), curve(2, 1, 2, 0), curve(3, 5, 4), curve(4, 4, 5, 3)]
        return self.read(points, curves, [edges], **self.NESTED, **how)[1]

    def test_an_outline_and_a_hole_of_several_curves_in_one_run(self):
        # (the way from one to the other leaves each partway along its line)
        boss = self.nested([(None, 2, 1, LEFT), (1, 1, 2, LEFT), (2, None, 1, LEFT), (None, 1, 3, RIGHT),
                            (None, 4, 3, RIGHT), (3, 3, 4, RIGHT), (4, None, 3, RIGHT), (None, 3, 1, LEFT)])
        self.assertEqual((boss.regions, boss.regions_unread), ([[("l1", "left"), ("a1", "inside")]], ""))

    def test_a_way_to_a_hole_from_where_two_curves_meet(self):
        boss = self.nested([(None, 2, 1, LEFT), (1, None, 2, LEFT), (None, 2, 4, RIGHT), (None, 3, 4, RIGHT),
                            (4, None, 3, RIGHT), (None, 3, 1, LEFT)])
        self.assertEqual((boss.regions, boss.regions_unread), ([[("l1", "left"), ("a1", "inside")]], ""))

    def test_an_outline_in_one_run_that_does_not_close_is_not_read(self):
        boss = self.nested([(None, 2, 1, LEFT), (1, 1, 2, LEFT), (2, None, 1, LEFT), (None, 1, 3, RIGHT),
                            (None, 4, 3, RIGHT), (3, 3, 4, RIGHT), (None, 3, 1, LEFT)])
        self.assertEqual((boss.regions, boss.regions_unread), (None, "a region's edges do not close"))

    def test_an_outline_without_its_last_piece(self):
        points = [(0.0, 0.0), (0.01, 0.0), (0.0, 0.01)]
        curves, lines = [curve(1, 0, 1), curve(2, 1, 2), curve(3, 2, 0)], [(1, 2), (2, 3), (3, 1)]
        for after in (None, 3):
            _sk, boss = self.read(points, curves, [[(3, 2, 1, LEFT), (1, after, 2, LEFT)]], lines=lines)
            self.assertEqual(boss.regions, [[("l1", "left"), ("l2", "left"), ("l3", None)]])
        _sk, boss = self.read(points, curves, [[(None, 2, 1, LEFT), (1, 3, 2, LEFT)]], lines=lines)
        self.assertEqual(boss.regions_unread, "a region's edges do not close")

    def test_a_hole_under_an_arc(self):
        # half a disc, with a hole above both ends of its arc
        points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0), (0.0, 0.005), (0.002, 0.005)]
        curves = [curve(1, 2, 1), curve(2, 1, 2, 0), curve(3, 4, 4, 3)]
        edges = [(2, 2, 1, LEFT), (1, 1, 2, LEFT), (3, 3, 3, RIGHT)]
        _sk, boss = self.read(points, curves, [edges], lines=[(3, 2)], arcs=[(2, 3, 1)], circles=[(4, 0.002)])
        self.assertEqual(boss.regions, [[("l1", "left"), ("a1", "inside")]])

    def test_the_two_halves_of_one_circle(self):
        # two arcs with the same ends and centre: their records say which is which
        points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0)]
        curves = [curve(1, 2, 1), curve(2, 1, 2, 0), curve(3, 2, 1, 0)]
        for number, side, want in ((2, LEFT, [("l1", "left"), ("a1", "inside")]), (3, RIGHT, [("l1", "right"), ("a2", "inside")])):
            edges = [(number, number, 1, side), (1, 1, number, LEFT)]
            sk, boss = self.read(points, curves, [edges], lines=[(3, 2)], arcs=[(2, 3, 1), (2, 3, 1)])
            self.assertEqual(boss.regions, [want])
            self.assertEqual(sk.arc_starts, {0: 2, 1: 3})

    def test_a_number_on_two_records_is_an_edge_to_look_for(self):
        _sk, boss = self.read(CROSSED, crossed() + [curve(2, 0, 2)], [[(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], circles=[(1, 0.01), (3, 0.01)])
        self.assertEqual(boss.edge_regions[1], [[("c1", "inside"), ("?2", "right")]])

    def test_a_sketch_read_again_has_the_construction_of_the_first(self):
        first, again = Sketch("Sketch1", 0), Sketch("Sketch1", 0)
        for sk in (first, again):
            sk.points, sk.lines = {1: (0.0, 0.0), 2: (0.01, 0.0), 3: (0.0, 0.01)}, [(1, 2), (2, 3), (3, 1)]
        first.construction, again.construction = {1, 2}, {1}
        self.assertEqual(regions._with_construction_of(again, first).construction, {1, 2})
        self.assertEqual(again.construction, {1})
        again.points[3] = (0.0, 0.02)
        self.assertIsNone(regions._with_construction_of(again, first))

    def test_a_copy_of_a_sketch_has_its_own_choice_after_the_boss(self):
        circles = [(1, 0.01), (3, 0.01)]
        for picked, outlines in (([alone(2, LEFT)], ()), ([], (2,))):
            b, (sketch, boss) = part(CROSSED, crossed(), picked, circles=circles, outlines=outlines)
            again = Feature("sketch", "Sketch1<2>", sketch.sketch.end + 4, "", sketch=copy.deepcopy(sketch.sketch))
            again.fid, boss.offset, boss.profile = SKETCH + 9, sketch.sketch.end + 2, "Sketch1<2>"
            regions.read(b, [sketch, again, boss])
            self.assertEqual(boss.regions, [[("c2", "inside")]])

    def test_outlines_picked_by_a_curve_go_with_the_regions(self):
        points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)]
        circles = [(1, 0.01), (3, 0.01)]
        c1, c2 = [("c1", "inside")], [("c2", "inside")]
        # (curve 9 is no longer in the sketch)
        for picked, outlines, want in (([alone(2, LEFT)], (1, 9), [c2, c1]), ([], (1,), [c1]), ([], (9,), None)):
            _sk, boss = self.read(points, crossed(), picked, circles=circles, outlines=outlines)
            self.assertEqual(boss.regions, want)
            self.assertEqual(bool(boss.regions_unread), want is None)

        # (all there is: no choice)
        _sk, boss = self.read(points, crossed(), [], circles=circles, outlines=(1, 2))
        self.assertEqual((boss.regions, boss.regions_unread), (None, ""))

    def test_an_outline_picked_by_all_its_curves(self):
        # two triangles; one is picked as a region, the other by its three curves
        points = [(0.0, 0.0), (0.01, 0.0), (0.0, 0.01), (0.02, 0.0), (0.03, 0.0), (0.02, 0.01)]
        curves = [curve(*x) for x in ((1, 0, 1), (2, 1, 2), (3, 2, 0), (4, 3, 4), (5, 4, 5), (6, 5, 3))]
        lines = [(1, 2), (2, 3), (3, 1), (4, 5), (5, 6), (6, 4)]
        ring = [(3, 2, 1, LEFT), (1, 3, 2, LEFT), (2, 1, 3, LEFT)]
        first, second = {"l1", "l2", "l3"}, {"l4", "l5", "l6"}
        # (where one of its curves is gone, it isn't known what is left)
        for picked, numbers, want in (([ring], (5, 4, 6), [first, second]), ([], (5, 4, 6), [second]), ([ring], (5, 4, 9), None)):
            _sk, boss = self.read(points, curves, picked, lines=lines, outlines=(numbers,))
            self.assertEqual(boss.regions and [{c for c, _side in r} for r in boss.regions], want)
            self.assertEqual(bool(boss.regions_unread), want is None)

    def test_a_circle_stored_twice_with_no_face_is_marked(self):
        circles = [(1, 0.01), (3, 0.01)]
        for numbers, want in (((0, 0), {1}), ((0, 2), set()), ((0,), set())):
            curves = [curve(1, 1, 1, 0)] + [curve(n, 3, 3, 2) for n in numbers]
            sk, _boss = self.read(CROSSED, curves, [], circles=circles)
            self.assertEqual(sk.twice_circles, want, numbers)

    def test_no_choice_is_no_region(self):
        b, feats = part(CROSSED, crossed(), [], circles=[(1, 0.01), (3, 0.01)])
        regions.read(b, feats)
        self.assertEqual((feats[1].regions, feats[1].regions_unread), (None, ""))


if __name__ == "__main__":
    unittest.main()
