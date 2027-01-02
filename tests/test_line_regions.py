from sw2sc.features import Sketch
from sw2sc.line_regions import apply_line_regions, line_regions


def divided_rectangle():
    sk = Sketch("Profile", 0)
    sk.points = {1: (0., 0.), 2: (4., 0.), 3: (4., 4.), 4: (0., 4.),
                 5: (2., 0.), 6: (2., 4.)}
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1), (5, 6)]
    return sk


def test_recorded_t_junctions_offer_bounded_unions_and_keep_source_targets():
    sk = divided_rectangle()
    splits, outlines = line_regions(sk)
    assert splits == [(0, [1, 5, 2]), (2, [3, 6, 4])]
    assert outlines == [["l6", "l7", "l2", "l8", "l9", "l4"],
                        ["l2", "l8", "l5", "l7"], ["l6", "l5", "l9", "l4"]]
    curves = [{"id": f"l{i+1}", "a": a, "b": b, "construction": False, "type": "line"}
              for i, (a, b) in enumerate(sk.lines)]
    dim = {"id": "k1", "type": "length", "l": 0, "param": "Width", "value": 4.}
    doc = {"sketch": {"curves": curves, "constraints": [dim.copy()], "counters": {"l": 5, "k": 1}}}
    apply_line_regions(doc, sk, splits)
    data = doc["sketch"]
    assert data["constraints"][0] == dim
    assert {(c["p"], c["c"]) for c in data["constraints"][1:]} == {(5, 0), (6, 2)}
    assert [c["id"] for c in data["curves"] if c["construction"]] == ["l1", "l3"]
    assert [(c["a"], c["b"]) for c in data["curves"][5:]] == [(1, 5), (5, 2), (3, 6), (6, 4)]
    assert data["counters"] == {"l": 9, "k": 3}
    assert sk.construction == set()


def test_unrecorded_crossings_overlaps_and_unsupported_sketches_are_rejected():
    sk = divided_rectangle()
    sk.lines.append((1, 3))
    assert line_regions(sk) is None
    sk = divided_rectangle()
    sk.lines.append((1, 5))
    assert line_regions(sk) is None
    sk = divided_rectangle()
    sk.points[7] = sk.points[5]
    sk.lines[-1] = (7, 6)
    sk.lines.append((5, 3))
    assert line_regions(sk) is None
    sk = divided_rectangle()
    sk.circles = [(1, 1.)]
    assert line_regions(sk) is None
    sk = divided_rectangle()
    sk.construction.add(4)
    assert line_regions(sk) is None


def test_open_branches_and_separate_lines_do_not_bound_regions():
    sk = divided_rectangle()
    sk.points.update({7: (2., -2.), 8: (8., 8.), 9: (10., 8.)})
    sk.lines.extend([(5, 7), (8, 9)])
    splits, outlines = line_regions(sk)
    assert splits == [(0, [1, 5, 2]), (2, [3, 6, 4])]
    assert len(outlines) == 3 and len(outlines[0]) == 6
    assert not any(c in ("l6", "l7") for outline in outlines for c in outline)
