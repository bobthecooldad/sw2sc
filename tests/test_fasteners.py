import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from sw2sc import fasteners as f  # noqa: E402


class FastenerTableTests(unittest.TestCase):
    def check(self, text, family, size, length=None, fit=f.SAME):
        got = f.convert(text)
        self.assertIsInstance(got, f.Match, f"{text}: {got}")
        self.assertEqual((got.family, got.size, got.length, got.fit), (family, size, length, fit), text)

    def test_toolbox_designations(self):
        self.check("ISO 4762 M8 x 45 - 28N", "socket_head_cap_screw", "M8", 45)
        self.check("Washer ISO 7089 - 10", "washer", "M10")
        self.check("ISO 7040-M12-N", "hex_nut", "M12", fit=f.SUBSTITUTE)
        self.check("ISO 7045 - M3 x 25 - Z - 25S", "pan_head_screw", "M3", 25)
        self.check("DIN 7984 - M3 x 6 --- 4.5N", "socket_head_cap_screw", "M3", 6, f.SUBSTITUTE)
        self.check("ISO 7380 - M8 x 30 - 30N", "button_head_cap_screw", "M8", 30)
        self.check("Nut Style 1 Insert - DIN EN ISO 7040 - M4 - N", "hex_nut", "M4", fit=f.SUBSTITUTE)
        self.check("WASHER - DIN 125-1 - B 21", "washer", "M20", fit=f.NEAR)
        self.check("HEX NUT - ANSI B 18.2.4.1 M - M20 X 2.5", "hex_nut", "M20", fit=f.NEAR)
        self.check("SCREW - ANSI B18.3.1M X M12 X 1.75 X 50", "socket_head_cap_screw", "M12", 50, f.NEAR)

    def test_gb_and_years(self):
        self.check("GB/T 70.1-2000 M8 x 45", "socket_head_cap_screw", "M8", 45)
        self.check("GB_T 5783-2016 M10x30 --- N", "hex_bolt", "M10", 30)
        self.check("GB/T 97.1-2002 - 10", "washer", "M10")
        self.check("ISO 4762:2004 M5 x 12", "socket_head_cap_screw", "M5", 12)

    def test_inch_parts_by_file(self):
        m = f.convert("SHCS 0.25-20x0.75-HX-N", "socket head cap screw_ai.sldprt")
        self.assertEqual((m.family, m.size, m.length), ("socket_head_cap_screw_inch", "1/4-20 UNC", 19.05))
        m = f.convert("HNUT 0.3750-16-D-N", "hex nut_ai.sldprt")
        self.assertEqual((m.family, m.size, m.length), ("hex_nut_inch", "3/8-16 UNC", None))
        self.assertIsInstance(f.convert("HBOLT 0.5000-13x2-N", "heavy hex bolt_ai.sldprt"), f.Gap)

    def test_din_flats(self):
        iso = [-9.238, -8, 0, 9.238, 8, 8.4]
        din = [-9.815, -8.5, -8, 9.815, 8.5, 0]
        self.assertIsNone(f.placement("hex_nut", iso, din))
        self.assertIsNotNone(f.placement("hex_nut", iso, din, f.NEAR))

    def test_fine_threads(self):
        self.check("ISO 4762 M10 x 1.25 x 30", "socket_head_cap_screw", "M10x1.25", 30)
        self.check("ISO 4032 - M8 x 1", "hex_nut", "M8x1")
        self.assertIsInstance(f.convert("ISO 7380 M10 x 1.25 x 30"), f.Gap)

    def test_gaps(self):
        for text in ("Circlip DIN 472 - 13 x 1", "ISO 4762 M18 x 40", "ISO 4762 M1.6 x 4"):
            self.assertIsInstance(f.convert(text), f.Gap, text)
        self.assertIsNone(f.convert("Bracket M8 side"))
        self.assertEqual(f.size_gaps()["ISO 7045"], [])
        self.assertIn("M18", f.size_gaps()["ISO 4032"])

    def test_table_names_real_families(self):
        for family, _, _ in f.STANDARDS.values():
            self.assertIn(family, f.LIBRARY)

    def test_inch(self):
        self.assertEqual(f.inch_size("socket_head_cap_screw_inch", 0.25, 20), "1/4-20 UNC")
        self.assertEqual(f.inch_size("socket_head_cap_screw_inch", 0.190, 32), "#10-32 UNF")
        self.assertIsNone(f.inch_size("hex_cap_screw_inch", 0.19, 32))


class PlacementTests(unittest.TestCase):
    def moved(self, m, p):
        return [sum(m[c][r] * p[c] for c in range(3)) + m[3][r] for r in range(3)]

    def test_screw_head_goes_to_the_low_end(self):
        # M3 x 12: SolidCraft's head is above z = 0, the saved box runs along x
        m = f.placement("socket_head_cap_screw", [-2.75, -2.75, -12, 2.75, 2.75, 3], [0, -2.75, -2.75, 15, 2.75, 2.75])
        self.assertEqual(self.moved(m, (0, 0, 3))[0], 0)    # top of the head
        self.assertEqual(self.moved(m, (0, 0, -12))[0], 15)  # tip

    def test_wrong_size_is_refused(self):
        self.assertIsNone(f.placement("socket_head_cap_screw", [-2.75, -2.75, -12, 2.75, 2.75, 3], [0, -2.75, -2.75, 11, 2.75, 2.75]))

    def test_washer_and_nut(self):
        m = f.placement("washer", [-5, -5, 0, 5, 5, 1], [-1, -5, -5, 0, 5, 5])
        ends = sorted(self.moved(m, (0, 0, z))[0] for z in (0, 1))
        self.assertEqual(ends, [-1, 0])
        m = f.placement("hex_nut", [-13.856, -12, 0, 13.856, 12, 14.8], [-12, -13.856, -15.9, 12, 13.856, 0])
        self.assertIsNotNone(m)


if __name__ == "__main__":
    unittest.main()
