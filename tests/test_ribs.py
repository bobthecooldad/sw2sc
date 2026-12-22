"""Ribs read from their own records, and written as SolidCraft ribs."""
import json
import os
import struct
import tempfile
import unittest
import unittest.mock

from sw2sc import features, ribs, verify
from sw2sc.features import Feature, Sketch

FRONT = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.0), "test")
TURNED = (((-1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, -1.0)), (0.0, 0.0, 0.0), "test")


def record(sketch, t, ends, gap=23):
    """A made-up rib record: its name, sketch id, and D1 with its two ends (m)."""
    return (b"\xff\xfe\xff\x04" + "Rib1".encode("utf-16le") + bytes(163) + struct.pack("<I", sketch) + bytes(40) +
            b"\xff\xfe\xff\x02D\x001\x00" + bytes(7) + b"\x40\xff\xff\xff\xff" + bytes(4) + b"\xff\xfe\xff\x00\x00\x00" +
            struct.pack("<d", t) + bytes(gap) + struct.pack("<6d", *ends) + bytes(20))


def sketch(name, fid, points, lines, planes=(FRONT,)):
    sk = Sketch(name, 0)
    sk.points = {i + 1: p for i, p in enumerate(points)}
    sk.point_order = list(sk.points)
    sk.lines = list(lines)
    sk.planes = list(planes)
    f = Feature("sketch", name, 0, "test", sketch=sk)
    f.fid = fid
    return f


def profile(planes=(FRONT,)):
    return sketch("Sketch3", 7, [(0.0, 0.04), (0.04, 0.0), (0.04, -0.01)], [(2, 3), (1, 2)], planes)


def rib(ends, planes=(FRONT,), dims=("D1",), last=None, t=0.006, named=7, gap=23):
    b = record(named, t, ends, gap)
    prof, f = profile(planes), Feature("rib", "Rib1", 0, "moRib_c")
    ribs.read_rib(f, b, 0, len(b), [(d, "") for d in dims], [prof], prof if last else None)
    ribs.finish([prof, f])
    return f, prof


def across(lo, hi):
    return (0.02, 0.02, lo, 0.02, 0.02, hi)


class ReadTests(unittest.TestCase):
    def test_sketch_thickness_and_side(self):
        for lo, hi, side in ((-0.003, 0.003, 0), (0.0, 0.006, 1), (0.0, -0.006, -1)):
            f, prof = rib(across(lo, hi))
            self.assertEqual((f.kind, f.profile), ("rib", "Sketch3"))
            self.assertAlmostEqual(f.thin_mm, 6.0)
            self.assertEqual(ribs.wall_side(f.rib["sides"], f.thin_mm, FRONT, prof.sketch), ("across", side))
            self.assertTrue(prof.sketch.used)

    def test_the_plane_its_thickness_fits_goes_first(self):
        _f, prof = rib(across(-0.003, 0.003), planes=(TURNED, FRONT))
        self.assertEqual(prof.sketch.planes, [FRONT, TURNED])

    def test_a_wall_along_the_sketch_normal(self):
        d = 0.003 / 2 ** 0.5
        for a, c, side in ((-d, d, 0), (0, 2 * d, -1), (0, -2 * d, 1), (2 * d, 0, -1)):
            f, prof = rib((0.02 + a, 0.02 + a, 0, 0.02 + c, 0.02 + c, 0))
            self.assertEqual(ribs.wall_side(f.rib["sides"], f.thin_mm, FRONT, prof.sketch), ("along", side))

    def test_the_ends_in_files_saved_by_2016_or_earlier(self):
        f, _prof = rib(across(-0.003, 0.003), gap=21)
        self.assertEqual(f.rib["sides"], [[20.0, 20.0, -3.0], [20.0, 20.0, 3.0]])

    def test_a_rib_holding_its_own_sketch_reads_what_follows_it(self):
        # the rib's name, its sketch 24 bytes on with the curves it uses, then the rib's D1
        for gap, pick, kind in ((24, (2, 1), "rib"), (25, (2, 1), "tbd"), (24, (1, 4), "tbd")):
            head = b"\xff\xfe\xff\x04" + "Rib2".encode("utf-16le") + bytes(gap)
            f = Feature("rib", "Rib2", 0, "moRib_c")
            ribs.read_rib(f, head, 0, len(head), [("D1", "")], [], None)
            self.assertEqual((f.kind, f.reason), ("tbd", "rib: its thickness isn't read"))
            b = head + b"\x01\x00\x00\x00\xff\xff\xff\xff" + struct.pack("<2I", *pick) + \
                b"\x01\x00\x00\x00\x05\x00\x00\x00\xff\xfe\xff\x00" + record(0, 0.006, across(-0.003, 0.003))
            # a second line apart from the first
            prof = sketch("Sketch1<2>", 9, [(0.0, 0.04), (0.04, 0.0), (0.04, -0.01), (0.1, 0.1)], [(1, 2), (3, 4)])
            prof.offset = len(head)
            feats = [f, prof]
            ribs.finish(feats, b)
            self.assertEqual(f.kind, kind)
            if kind == "rib":
                self.assertEqual((feats, f.profile), ([prof, f], "Sketch1<2>"))
                self.assertAlmostEqual(f.thin_mm, 6.0)
                self.assertEqual(ribs.open_chain(prof.sketch), ["l1"])

    def test_separate_lines_are_one_wall_each(self):
        # three lines apart, all used or the two its sketch's record selects; the ends' middle on
        # the second line, then off it
        def selected(p, q):
            return b"\x01\x00\x00\x00\xff\xff\xff\xff" + struct.pack("<2I", p, q) + b"\x01\x00\x00\x00\x05\x00\x00\x00\xff\xfe\xff\x00"
        across_x = (((0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0)), (0.0, 0.0, 0.0), "test")
        for head, walls in ((bytes(60), ["l1", "l2", "l3"]), (selected(2, 1) + selected(3, 4), ["l1", "l2"])):
            for writes, x, kind, why in ((False, 0.02, "tbd", "aren't written yet"), (True, 0.02, "rib", ""),
                                         (True, 0.023, "tbd", "beside their lines")):
                b = head + record(7, 0.006, (x - 0.003, 0.02, 0.0, x + 0.003, 0.02, 0.0))
                prof = sketch("Sketch3", 7, [(0.01 * (i // 2 + 1), 0.04 * (i % 2)) for i in range(6)],
                              [(1, 2), (3, 4), (5, 6)], (across_x, FRONT))
                f = Feature("rib", "Rib1", len(head), "moRib_c")
                with unittest.mock.patch.object(ribs, "WRITES_WALLS", writes):
                    ribs.read_rib(f, b, len(head), len(b), [("D1", "")], [prof], None)
                self.assertEqual(f.rib_walls, walls)
                ribs.finish([prof, f], b)
                self.assertEqual(f.kind, kind)
                self.assertIn(why, f.reason)
                if kind == "rib":
                    self.assertEqual(prof.sketch.planes[0], FRONT)
        self.assertIsNone(ribs.separate_lines(profile().sketch, None))      # two that meet are a chain

    def test_what_it_cannot_write_says_why(self):
        for args, kw, why in ((across(-0.003, 0.003), {"dims": ("D1", "D2")}, "draft"),
                              (across(0.01, 0.016), {}, "plane"),
                              (across(-0.003, 0.003), {"named": 99}, "open chain"),
                              ((0.03, 0.02, 0, 0.036, 0.02, 0), {}, "plane")):
            f, _prof = rib(args, **kw)
            self.assertEqual(f.kind, "tbd")
            self.assertIn(why, f.reason)

    def test_the_sketch_before_it_where_the_record_names_none(self):
        f, _prof = rib(across(-0.003, 0.003), named=99, last=True)
        self.assertEqual((f.kind, f.profile), ("rib", "Sketch3"))
        self.assertTrue(f.rib_unnamed)
        # its thickness off the contour, then off the plane too
        for ends, kind in (((0.01, 0.01, -0.003, 0.01, 0.01, 0.003), "rib"), (across(0.01, 0.016), "tbd")):
            f, _prof = rib(ends, named=99, last=True)
            self.assertEqual(f.kind, kind)

    def test_ends_that_do_not_measure_the_thickness_are_not_used(self):
        f, _prof = rib(across(-0.003, 0.004))
        self.assertEqual((f.kind, f.rib), ("rib", {}))

    def test_open_chain_in_order(self):
        sk = profile().sketch
        self.assertEqual(ribs.open_chain(sk), ["l1", "l2"])
        sk.lines.append((3, 1))
        self.assertIsNone(ribs.open_chain(sk))      # closed
        sk.construction = {2}
        self.assertEqual(ribs.open_chain(sk), ["l1", "l2"])


def bracket(lo, hi, **extra):
    """A 10 mm base and a 70 mm upright, a rib between them on the sketch's plane y = 0."""
    side = (((1.0, 0.0, 0.0), (0.0, 0.0, 1.0), (0.0, -1.0, 0.0)), (0.0, 0.0, 0.0), "test")
    base = sketch("Sketch1", 5, [(-0.06, -0.01), (0.06, -0.01), (0.06, 0.0), (0.0, 0.0), (0.0, 0.06), (-0.06, 0.06)],
                  [(1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 1)], (side,))
    boss = Feature("boss", "Boss1", 0, "test", profile="Sketch1")
    boss.depth_mm, boss.mid_plane = 60.0, True
    prof = sketch("Sketch3", 7, [(0.0, 0.04), (0.04, 0.0)], [(1, 2)], (side,))
    f = Feature("rib", "Rib1", 0, "moRib_c", profile="Sketch3")
    f.thin_mm, f.rib = 6.0, {"sides": [[20.0, lo, 20.0], [20.0, hi, 20.0]]}
    return [base, boss, prof, f, *extra.get("more", ())]


class WriteTests(unittest.TestCase):
    choices = {"Boss1": ("symmetric", "new_body")}

    def write(self, feats, flip=False):
        return features.design("part", feats, self.choices, {}, True, {"rib:Rib1": (flip, True, None)})

    def test_the_rib_uses_its_own_sketch_and_a_thickness_parameter(self):
        d = self.write(bracket(-3.0, 3.0))
        g = next(g for g in d["features"] if g["type"] == "rib")
        self.assertEqual((g["thickness"], g["curves"]), ("Rib1_D1", ["l1"]))
        self.assertIn({"name": "Rib1_D1", "expr": "6.0", "model": True, "unit": "mm"}, d["params"])
        self.assertEqual(next(x["name"] for x in d["features"] if x["id"] == g["sketch"]), "Sketch3")

    def test_a_shared_sketch_stays_where_it_is(self):
        other = Feature("tbd", "Other", 0, "test", profile="Sketch3")
        d = self.write(bracket(0.0, 6.0, more=[other]))
        planes = {g["name"]: g["plane"]["type"] for g in d["features"] if g["type"] == "sketch"}
        self.assertEqual((planes["Sketch3"], planes["Rib1 profile"]), ("custom", "offset"))
        ids = [g["id"] for g in d["features"]]
        self.assertEqual(len(ids), len(set(ids)))

    def test_a_rib_without_separate_walls_is_not_a_web(self):
        g = next(g for g in self.write(bracket(-3.0, 3.0))["features"] if g["type"] == "rib")
        self.assertNotIn("web", g)

    @unittest.skipUnless(verify.find_cli(), "needs the SolidCraft command line tool")
    def test_separate_lines_are_one_wall_each(self):
        # two uprights 20 mm apart on the 10 mm base, drawn 30 mm above it on a level plane
        level = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.03), "test")
        feats = bracket(-3.0, 3.0)
        feats[2] = sketch("Sketch3", 7, [(0.01, -0.02), (0.01, 0.02), (0.03, -0.02), (0.03, 0.02)], [(1, 2), (3, 4)], (level,))
        # the rib from its record, which selects the first two of three lines
        prof = feats[2].sketch
        prof.points.update({5: (0.05, -0.02), 6: (0.05, 0.02)})
        prof.lines.append((5, 6))
        b = b"".join(b"\x01\x00\x00\x00\xff\xff\xff\xff" + struct.pack("<2I", *pq) + b"\x01\x00\x00\x00\x05\x00\x00\x00\xff\xfe\xff\x00"
                     for pq in ((2, 1), (3, 4)))
        start = len(b)
        b += record(7, 0.006, (0.007, 0.0, 0.03, 0.013, 0.0, 0.03))
        feats[3] = Feature("rib", "Rib1", start, "moRib_c")
        ribs.read_rib(feats[3], b, start, len(b), [("D1", "")], feats[2:3], None)
        ribs.finish(feats, b)
        self.assertEqual((feats[3].kind, feats[3].rib_walls), ("rib", ["l1", "l2"]), feats[3].reason)
        got = []
        for flip in (False, True):
            d = features.design("part", feats, self.choices, {}, True, {"rib:Rib1": (flip, False, None)})
            g = next(g for g in d["features"] if g["type"] == "rib")
            self.assertEqual((g["curves"], g["web"]), (["l1", "l2"], True))
            with tempfile.TemporaryDirectory() as tmp:
                path = os.path.join(tmp, "web.solidcraft")
                with open(path, "w", encoding="utf-8") as fh:
                    json.dump(d, fh)
                r = verify.evaluate(verify.find_cli(), path)
            if r and not r["errors"]:
                got.append(r["volume"])
        self.assertEqual(len(got), 1)       # they fill towards the base one way only
        self.assertAlmostEqual(got[0], 60 * (120 * 10 + 60 * 60) + 2 * 6 * 40 * 30, places=4)

    @unittest.skipUnless(verify.find_cli(), "needs the SolidCraft command line tool")
    def test_the_wall_lies_on_the_recorded_side_and_follows_its_thickness(self):
        for lo, hi in ((-3.0, 3.0), (0.0, 6.0), (-6.0, 0.0)):
            for t in (6.0, 10.0):
                with self.subTest(lo=lo, hi=hi, t=t), tempfile.TemporaryDirectory() as tmp:
                    feats = bracket(lo, hi)
                    got = []
                    for flip in (False, True):
                        d = self.write(feats, flip)
                        next(p for p in d["params"] if p["name"] == "Rib1_D1")["expr"] = repr(t)
                        path = os.path.join(tmp, f"{flip}.solidcraft")
                        with open(path, "w", encoding="utf-8") as fh:
                            json.dump(d, fh)
                        r = verify.evaluate(verify.find_cli(), path)
                        if r and not r["errors"]:
                            got.append((r, verify._body_faces(verify.find_cli(), d, tmp)))
                    self.assertEqual(len(got), 1)       # it fills towards the body one way only
                    r, faces = got[0]
                    self.assertAlmostEqual(r["volume"], 60 * (120 * 10 + 60 * 60) + 800 * t, places=4)
                    walls = sorted(round(f["point"][1], 6) for f in faces if f.get("plane_normal")
                                   and abs(f["plane_normal"][1]) > 0.999 and abs(f["point"][1]) < 29)
                    self.assertEqual(walls, [lo * t / 6, hi * t / 6])

    @unittest.skipUnless(verify.find_cli(), "needs the SolidCraft command line tool")
    def test_a_wall_beside_its_line_within_the_sketch_plane(self):
        # an upright wall on the 10 mm base (y = 0 to 60 in the sketch, z = 0 up), beside x = 20
        cli = verify.find_cli()
        for far in (26.0, 14.0):
            feats = bracket(0, 0)
            top = (((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)), (0.0, 0.0, 0.02), "test")
            feats[2] = sketch("Sketch3", 7, [(0.02, -0.01), (0.02, 0.01)], [(1, 2)], (top,))
            feats[3].rib = {"sides": [[20.0, 0.0, 20.0], [far, 0.0, 20.0]]}
            for t in (6.0, 10.0):
                with self.subTest(far=far, t=t), tempfile.TemporaryDirectory() as tmp:
                    built = 0
                    for flip in (False, True):
                        d = features.design("part", feats, self.choices, {}, True, {"rib:Rib1": (flip, False, None)})
                        next(p for p in d["params"] if p["name"] == "Rib1_D1")["expr"] = repr(t)
                        path = os.path.join(tmp, "a.solidcraft")
                        with open(path, "w", encoding="utf-8") as fh:
                            json.dump(d, fh)
                        r = verify.evaluate(cli, path)
                        if not r or r["errors"]:
                            continue
                        built += 1
                        walls = sorted(round(f["point"][0], 6) for f in verify._body_faces(cli, d, tmp)
                                       if f.get("plane_normal") and abs(f["plane_normal"][0]) > 0.999 and 1 < f["point"][0] < 59)
                        self.assertEqual(walls, sorted((20.0, 20.0 + (t if far > 20 else -t))))
                    self.assertTrue(built)


if __name__ == "__main__":
    unittest.main()
