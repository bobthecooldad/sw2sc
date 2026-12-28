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

    def test_front_camera_avoids_exact_axis_raster_degeneracy(self):
        import json
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from types import SimpleNamespace

        def render(args, **kwargs):
            Path(args[args.index("--out") + 1]).touch()
            return SimpleNamespace(returncode=0, stderr="")

        with TemporaryDirectory() as tmp, patch.object(check_shape.subprocess, "run", side_effect=render) as run:
            check_shape.draw("cli", Path(tmp) / "model", Path(tmp) / "image.png",
                             [0, 0, 0], [100, 20, 50], "front")
        args = run.call_args.args[0]
        camera = json.loads(args[args.index("--camera") + 1])
        self.assertGreater(camera["yaw"], 0)
        self.assertLessEqual(camera["yaw"], 1e-5)
        self.assertEqual(camera["pitch"], 0)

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
