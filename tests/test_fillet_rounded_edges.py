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
