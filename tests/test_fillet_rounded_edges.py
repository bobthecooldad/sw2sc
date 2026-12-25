"""Edge sets whose edges the finished part still has are tried last."""
from sw2sc import features, fillets  # noqa: F401  (features first: the readers import each other)


def chosen(*edges):
    return [([x, 0.0, 5.0], name) for x, name in edges], []


SETS = [chosen((1, "both"), (2, "x")), chosen((3, "short")), chosen((2, "one"), (4, "x")), chosen((3, "none"), (4, "x"))]


def test_an_edge_the_part_still_has_was_not_the_one_rounded():
    part = [(None, None, m, None) for m in ([1, 0, 5], [2.0004, 0, 5], [3, 0, 9])]
    got = fillets.rounded_first(SETS, part)
    assert [s[0][0][1] for s in got] == ["none", "short", "one", "both"]


def test_without_the_parts_edges_the_order_stays():
    assert fillets.rounded_first(SETS, []) == SETS
    assert fillets.rounded_first(SETS, None) == SETS


def test_a_whole_circle_is_the_same_wherever_it_starts():
    start = [0, 1, 5]
    got = fillets.rounded_first([chosen((1, "there")), chosen((4, "gone"))], [(start, start, [0, -1, 5], None)])
    assert [s[0][0][1] for s in got] == ["gone", "there"]


def test_an_edge_named_several_times_counts_once():
    edge = [((1, 9, 5), (1, -9, 5), (1, 0, 5), None)]
    pair = [chosen((3, "x")), chosen((1, "there"), (3, "x"), (3, "x"), (3, "x"))]
    assert fillets.rounded_first(pair, edge) == pair       # (one there, one short: as they came)
    assert fillets.rounded_first(pair[::-1], edge) == pair[::-1]


def test_a_straight_edge_shortened_by_a_round_is_still_there():
    got = fillets.rounded_first([chosen((1, "there")), chosen((4, "gone"))], [([-2, 0, 5], [3, 0, 5], [0.5, 0, 5], None)])
    assert [s[0][0][1] for s in got] == ["gone", "there"]


def test_the_search_starts_from_edges_the_part_no_longer_has(monkeypatch):
    """Seven like holes: their rims on the wrong end alone are more answers than are kept."""
    at = {"start": 0.0, "top": 5.0}
    edges = [(((("side", 2, f"c{k}")), ("end", 2, end)), [10.0 * k + 1, 0.0, z], f"F2:side:c{k}|F2:{end}")
             for end, z in at.items() for k in range(1, 8)]
    monkeypatch.setattr(fillets, "body_edges", lambda *a, **k: edges)
    curves = [{"id": f"c{k}", "type": "circle", "center": 0} for k in range(1, 8)]
    prefix = {"features": [{"id": 1, "name": "Sketch", "type": "sketch", "sketch": {"points": [], "curves": curves}},
                           {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new_body"}]}
    boss = features.Feature("boss", "Boss", 0, "", fid=40)
    round_ = features.Feature("fillet", "Round", 0, "", edges=[(("side", 40, v), ("end", 40, 1)) for v in (1, 2, 3)])
    part = [((10.0 * k, 1.0, 0.0), (10.0 * k, 1.0, 0.0), (10.0 * k, -1.0, 0.0), None) for k in range(1, 8)]

    def ends(part_edges):
        found = fillets.candidates(prefix, round_, [boss], "", "", None, part_edges)
        return {name.rsplit(":", 1)[1] for _mid, name in found[0][0]}
    assert ends(None) == {"start"} and ends(part) == {"top"}


def test_a_side_face_is_the_curve_with_its_number(monkeypatch):
    """The four corners of a square are alike; the numbers of the lines' records say which one."""
    edges = [((("side", 2, f"l{k}"), ("side", 2, f"l{k % 4 + 1}")), [float(k), 0.0, 5.0], f"F2:side:l{k}|F2:side:l{k % 4 + 1}")
             for k in range(1, 5)]
    monkeypatch.setattr(fillets, "body_edges", lambda *a, **k: edges)
    drawn = {"points": [{"id": f"p{k}", "pos": pos} for k, pos in enumerate(([0, 0], [9, 0], [9, 9], [0, 9]))],
             "curves": [{"id": f"l{k}", "type": "line", "a": k - 1, "b": k % 4} for k in range(1, 5)]}
    prefix = {"features": [{"id": 1, "name": "Sketch", "type": "sketch", "sketch": drawn},
                           {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new_body"}]}
    sketch = features.Feature("sketch", "Sketch", 0, "", sketch=features.Sketch("Sketch", 0))
    boss = features.Feature("boss", "Boss", 0, "", fid=40, profile="Sketch")
    round_ = features.Feature("fillet", "Round", 0, "", edges=[(("side", 40, 17), ("side", 40, 4))])

    def corners():
        return [s[0][0][1] for s in fillets.candidates(prefix, round_, [sketch, boss], "", "")]
    assert len(corners()) == 4
    sketch.sketch.numbered = {17: "l3", 4: "l2"}
    assert corners() == ["F2:side:l2|F2:side:l3"]
    sketch.sketch.numbered = {17: "l3", 4: "l1"}    # (they do not meet: every corner again)
    assert len(corners()) == 4
