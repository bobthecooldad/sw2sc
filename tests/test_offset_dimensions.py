"""An emitted offset is a delivered driving dimension."""
from sw2sc import features, design


def offset_sketch():
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.01, 0.), 3: (.01, .01), 4: (0., .01),
                 5: (-.001, -.001), 6: (.011, -.001), 7: (.011, .011), 8: (-.001, .011)}
    sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7), (7, 8), (8, 5)]
    sk.curve_of = {("line", i): f"l{i}" for i in range(1, 9)}
    sk.relations = [(4, [[("line", 1)]]), (5, [[("line", 2)]]),
                    (4, [[("line", 3)]]), (5, [[("line", 4)]])]
    sk.dims = [("D1", "sgSkOffsetDim", .001, [])]
    return sk


def test_offset_written_once_and_not_reported_as_skipped():
    sk = offset_sketch()
    result = design.sketch_feature(sk, 1)
    assert len(sk.offsets) == 1
    assert [p["name"] for p in sk.params] == ["S_D1"]
    assert sk.dims_skipped == []
    assert any(c.get("param") == "S_D1" for c in result["sketch"]["constraints"])


def test_unmatched_offset_remains_unwritten():
    sk = offset_sketch()
    sk.dims = [("D1", "sgSkOffsetDim", .002, [])]
    design.sketch_feature(sk, 1)
    assert not sk.offsets
    assert not sk.params
    assert sk.dims_skipped == ["D1 (sgSkOffsetDim)"]


def test_offset_requires_parallel_lines_and_a_unique_source():
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.010, 0.), 3: (0., .001), 4: (.010, .001)}
    sk.lines = [(1, 2), (3, 4)]
    sk.curve_of = {("line", 1): "l1", ("line", 2): "l2"}
    sk.relations = [(4, [[("line", 1)]])]
    sk.dims = [("D1", "sgSkOffsetDim", .001, [])]
    design.sketch_feature(sk, 1)
    assert sk.offsets[0]["sources"] == ["l1"]
    # Equal unsigned endpoint distances alone also hold for a crossing line.
    sk.points[4] = (.010, -.001)
    design.sketch_feature(sk, 1)
    assert not sk.offsets
    # Two equally plausible source lines must not be resolved by iteration order.
    sk.points.update({5: (0., .002), 6: (.010, .002)})
    sk.points[4] = (.010, .001)
    sk.lines.append((5, 6))
    sk.curve_of[("line", 3)] = "l3"
    sk.relations.append((4, [[("line", 3)]]))
    design.sketch_feature(sk, 1)
    assert not sk.offsets


def slot_sketch():
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.010, 0.), 3: (.010, .010), 4: (0., .010),
                 5: (0., -.001), 6: (.011, -.001), 7: (.011, .011), 8: (0., .011)}
    sk.lines = [(1, 2), (2, 3), (3, 4), (5, 6), (6, 7), (7, 8), (1, 5), (4, 8)]
    sk.curve_of = {("line", i): f"l{i}" for i in range(1, 9)}
    sk.dims = [("D1", "sgPntLineDist", .010, [("sgPointHandle", 2), ("sgLineHandle", 1)]),
               ("D2", "sgSkOffsetDim", .001, [])]
    return sk


def test_capped_open_offset_path_is_written():
    sk = slot_sketch()
    result = design.sketch_feature(sk, 1)
    assert sk.offsets[0]["loop"] == ["l4", "l5", "l6"]
    assert sk.offsets[0]["sources"] == ["l1", "l2", "l3"]
    assert not sk.dims_skipped
    constraints = result["sketch"]["constraints"]
    assert sum(c.get("param") == "S_D2" for c in constraints) == 3


def test_capped_offset_rejects_ambiguous_anchors_and_wrong_caps():
    sk = slot_sketch()
    sk.dims.append(("D3", "sgPntLineDist", .01, [("sgPointHandle", 6), ("sgLineHandle", 4)]))
    design.sketch_feature(sk, 1)
    assert not sk.offsets
    sk = slot_sketch()
    sk.points[5] = (0., -.002)
    design.sketch_feature(sk, 1)
    assert not sk.offsets


def test_capped_offset_with_tangent_arc():
    sk = features.Sketch("S", 0)
    sk.points = {1: (0., 0.), 2: (.010, 0.), 3: (.015, .005), 4: (.010, .005),
                 5: (0., -.001), 6: (.010, -.001), 7: (.016, .005)}
    sk.lines = [(1, 2), (5, 6), (1, 5), (3, 7)]
    sk.arcs = [(2, 3, 4), (6, 7, 4)]
    sk.curve_of = {**{("line", i): f"l{i}" for i in range(1, 5)}, ("arc", 1): "a1", ("arc", 2): "a2"}
    sk.dims = [("D1", "sgCircleDim", .005, [("sgArcHandle", 1)]), ("D2", "sgSkOffsetDim", .001, [])]
    result = design.sketch_feature(sk, 1)
    assert sk.offsets[0]["loop"] == ["a2", "l2"]
    assert sk.offsets[0]["sources"] == ["a1", "l1"]
    assert any(c["type"] == "tangent" for c in result["sketch"]["constraints"])
