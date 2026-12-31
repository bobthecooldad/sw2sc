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


if __name__ == "__main__":
    unittest.main()
