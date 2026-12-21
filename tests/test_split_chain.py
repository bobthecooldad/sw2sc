from sw2sc.features import Sketch, split_curve_chain, _split_whole_profile
from sw2sc.archive import Record


def sketch(points, lines):
    s = Sketch("Sketch", 0)
    s.points = dict(enumerate(points, 1))
    s.lines = lines
    return s


def test_open_chain_orders_all_lines_and_ignores_construction():
    s = sketch([(0, 0), (1, 0), (1, 1), (2, 1), (5, 5), (6, 6)],
               [(2, 3), (4, 3), (2, 1), (5, 6)])
    s.construction.add(3)
    assert split_curve_chain(s) == ["l2", "l1", "l3"]
    s.arcs = [(1, 2, 3)]
    assert split_curve_chain(s) == []
    s.construction_arcs.add(0)
    assert split_curve_chain(s) == ["l2", "l1", "l3"]
    s.circles = [(1, 1)]
    assert split_curve_chain(s) == []
    s.construction_circles.add(0)
    assert split_curve_chain(s) == ["l2", "l1", "l3"]


def test_open_chain_rejects_incomplete_or_ambiguous_geometry():
    cases = [
        ([(0, 0), (1, 0), (1, 1), (0, 1)], [(1, 2), (2, 3), (3, 4), (4, 1)]),
        ([(0, 0), (1, 0), (2, 0), (3, 0)], [(1, 2), (3, 4)]),
        ([(0, 0), (1, 0), (2, 0), (1, 1)], [(1, 2), (2, 3), (2, 4)]),
        ([(0, 0), (2, 2), (0, 2), (2, 0)], [(1, 2), (2, 3), (3, 4)]),
        ([(0, 0), (2, 0), (1, 0)], [(1, 2), (2, 3)]),
        ([(0, 0), (1, 0)], [(1, 2), (2, 3)]),
        ([(0, 0), (1, 0)], [(1, 2), (2, 2)]),
    ]
    for points, lines in cases:
        assert split_curve_chain(sketch(points, lines)) == []
    s = sketch([(0, 0), (1, 0), (1, 1)], [(1, 2), (2, 3)])
    for name in ("region", "chain", "dropped", "spatial_lines", "ellipses", "conics"):
        setattr(s, name, [1])
        assert split_curve_chain(s) == []
        setattr(s, name, [])


def test_whole_profile_requires_direct_unambiguous_reference():
    def record(i, cls):
        return Record(i, i, cls, False)
    recs = [record(0, "moSplit_c"), record(10, "moGeneralCurveRef_w"),
            record(20, "moCompProfile_c"), record(30, "moFeatureDimHandle_c")]
    assert _split_whole_profile(recs, 0, 40)
    assert not _split_whole_profile(recs, 0, 20)
    assert not _split_whole_profile(recs + [record(35, "moEdgeRef_c")], 0, 40)
    assert not _split_whole_profile(recs + [record(35, "moCompProfile_c")], 0, 40)

from sw2sc.features import Feature
from sw2sc.design import design


def test_split_writer_preserves_chain_and_sketch_frame():
    frame = (((0, 1, 0), (0, 0, 1), (1, 0, 0)), (0.02, -0.01, 0.03), "synthetic")
    base = sketch([(0, 0), (0.02, 0), (0.02, 0.02), (0, 0.02)], [(1, 2), (2, 3), (3, 4), (4, 1)])
    base.planes = [frame]
    base.name = "Base"
    tool = sketch([(-0.012, 0), (0, 0.003), (0.012, 0)], [(1, 2), (2, 3)])
    tool.planes = [frame]
    tool.name = "Tool"
    chain = split_curve_chain(tool)
    fs = [Feature("sketch", "Base", 0, "sketch", sketch=base),
          Feature("boss", "Pad", 1, "boss", profile="Base", depth_mm=10),
          Feature("sketch", "Tool", 2, "sketch", sketch=tool),
          Feature("split", "Split", 3, "split", profile="Tool", split_chain=True)]
    d = design("Test", fs, {}, fillets={"split:Split": ({"line": chain[0], "curves": chain[1:]}, None)})
    assert d["features"][-1]["line"] == "l1"
    assert d["features"][-1]["curves"] == ["l2"]
    assert d["features"][-1]["sketch"] == 3
    assert d["features"][0]["plane"]["plane"]["origin"] == [20, -10, 30]

def test_straight_tools_reject_unlisted_splines():
    from sw2sc.features import _single_split_curve, _straight_pattern_line
    s = sketch([(0, 0), (1, 0), (1, 1)], [(1, 2)])
    assert _straight_pattern_line(s) is not None
    assert _single_split_curve(s)
    s.splines.append([1, 2, 3])
    assert _straight_pattern_line(s) is None
    assert not _single_split_curve(s)
    s.lines.append((2, 3))
    assert split_curve_chain(s) == []
