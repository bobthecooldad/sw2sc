from sw2sc.fillets import _with_pieces


def test_a_circles_rim_in_pieces_is_picked_whole():
    names = ["F2:side:c5|F2:start~1", "F2:side:c5|F2:start~2", "F2:side:l1|F2:start~1",
             "F2:side:l1|F2:start~2", "F2:side:c6|F2:start~1"]
    edges = [([0.0, 0.0, 0.0], n) for n in names]
    got = [n for _m, n in _with_pieces([edges[1], edges[2]], edges)]
    # the circle's other half; not a line's other piece, nor another circle's
    assert got == ["F2:side:c5|F2:start~2", "F2:side:l1|F2:start~1", "F2:side:c5|F2:start~1"]
