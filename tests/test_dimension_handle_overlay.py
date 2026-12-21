from sw2sc import design, features


def test_repeated_dimension_handles_restore_original_curve_table():
    for original in (None, "l1"):
        sk = features.Sketch("S", 0)
        sk.points = {2: (0., 0.), 3: (.01, 0.)}
        sk.lines = [(2, 3)]
        sk.add_plane((features.FRONT, (0., 0., 0.)), "test")
        key = ("line", 9)
        if original is not None:
            sk.curve_of[key] = original
        sk.srec_geom[key] = (2, 3, None)
        handle = ("sgLineHandle", 9)
        sk.dims = [("D1", "sgLLDist", .01, [handle, handle])]
        design.sketch_feature(sk, 1)
        assert sk.curve_of.get(key) == original
        assert (key in sk.curve_of) == (original is not None)
