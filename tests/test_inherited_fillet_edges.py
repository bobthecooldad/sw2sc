"""A cut's end can meet a side inherited from the earlier body."""
from types import SimpleNamespace

from sw2sc.fillets import _inherited_edge_sets


def test_inherited_edges_require_endpoint_and_feature_evidence():
    end = ("end", 30, 1)
    side = ("side", 30, 3)
    older = ("side", 10, 4)
    f = SimpleNamespace(edges=[(end, side), (end, side)],
                        edge_ends=[(older, ("side", 10, 5)), (side, older)])
    sc = [((('end', 3, 'bottom'), ('side', 3, 'l1')), [0, 0, 0], 'regular'),
          ((('end', 3, 'bottom'), ('side', 1, 'l2')), [1, 0, 0], 'inherited'),
          ((('end', 3, 'bottom'), ('side', 1, 'l3')), [5, 0, 0], 'unrelated')]
    records = [{'name': 'regular', 'start': [0, 0, 0], 'end': [1, 0, 0]},
               {'name': 'inherited', 'start': [1, 0, 0], 'end': [2, 0, 0], 'length': 1},
               {'name': 'unrelated', 'start': [5, 0, 0], 'end': [6, 0, 0], 'length': 1}]
    selected = [([0, 0, 0], 'regular'), ([0, 0, 0], 'regular')]
    got = _inherited_edge_sets(f, {30: 3, 10: 1}, sc, records, selected)
    assert [name for _, name in got[0][0]] == ['inherited', 'regular']
    assert got[0][1] == []
    assert not _inherited_edge_sets(f, {30: 3, 10: 4}, sc, records, selected)
    assert not _inherited_edge_sets(f, {30: 3, 10: 1}, sc, records, selected[:1])
