"""How check_shape tells two pictures apart."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "plugin" / "tools"))
import check_shape  # noqa: E402

try:
    from PIL import Image, ImageDraw
except ImportError:
    Image = None


def disc(box, outline):
    picture = Image.new("RGB", (80, 80), (225, 225, 225))
    ImageDraw.Draw(picture).ellipse(box, fill=(120, 120, 120), outline=outline)
    return picture


@unittest.skipIf(Image is None, "needs Pillow")
class Pictures(unittest.TestCase):
    def count(self, first, second):
        return check_shape.differing(first, second).histogram()[255]

    def test_an_outline_drawn_darker_in_one_is_no_difference(self):
        self.assertEqual(self.count(disc((20, 20, 60, 60), (30, 30, 30)), disc((20, 20, 60, 60), None)), 0)

    def test_an_outline_that_moved_is_one(self):
        first = disc((20, 20, 60, 60), (30, 30, 30))
        for box in ((18, 18, 62, 62), (22, 20, 62, 60)):
            self.assertGreater(self.count(first, disc(box, (30, 30, 30))), check_shape.SPECKS, box)

    def test_a_line_inside_the_outline_in_one_is_a_difference(self):
        second = disc((20, 20, 60, 60), None)
        ImageDraw.Draw(second).line((40, 25, 40, 55), fill=(30, 30, 30))
        self.assertGreater(self.count(disc((20, 20, 60, 60), None), second), check_shape.SPECKS)


if __name__ == "__main__":
    unittest.main()
