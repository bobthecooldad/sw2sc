import struct
import unittest

from sw2sc.features import _body_move


def zone(translation):
    rotation = (1., 0., 0., 0., 1., 0., 0., 0., 1.)
    return struct.pack('<9d', *rotation) + bytes(8) + struct.pack('<3d', *translation)


class BodyMoveGuardTests(unittest.TestCase):
    def test_skips_frame_and_nonfinite_candidates_before_move(self):
        data = zone((0., 0., 1.)) + b'\xff' * 16 + zone((float('nan'), 0., 0.))
        data += b'\xff' * 16 + zone((0.05, 0., 0.))
        self.assertEqual(_body_move(data, 0, len(data))[1], (0.05, 0., 0.))

    def test_preserves_a_single_valid_translation_at_one_metre(self):
        data = zone((0.1, 0.2, 1.))
        self.assertEqual(_body_move(data, 0, len(data))[1], (0.1, 0.2, 1.))

    def test_preserves_near_one_and_rejects_nonfinite(self):
        data = zone((0., 0., 1. + 1e-10))
        self.assertEqual(_body_move(data, 0, len(data))[1], (0., 0., 1. + 1e-10))
        invalid = zone((float('nan'), 0., 0.))
        self.assertIsNone(_body_move(invalid, 0, len(invalid)))
