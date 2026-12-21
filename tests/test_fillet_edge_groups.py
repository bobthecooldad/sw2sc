import struct

from sw2sc import fillets
from sw2sc.archive import Record
from sw2sc.features import _edge_refs, _GROUP_HEAD


def test_explicit_edge_groups_are_available_alongside_ungrouped_run():
    def ref(fid):
        return struct.pack('<HHHHIIII', 0x8001, 0, 0x8002, 0, fid, 0, fid, 0)
    data = b''.join(ref(i) for i in range(1, 5)) + _GROUP_HEAD + bytes(24)
    data += b''.join(ref(i) for i in range(5, 9))
    ids = set(range(1, 9))
    recs = [Record(0, 1, 'Fillet_c', False)]
    original = _edge_refs(data, recs, 0, len(data), ids, 999, 0)
    grouped = _edge_refs(data, recs, 0, len(data), ids, 999, 0, explicit=True)
    assert len(original) == 2
    assert len(grouped) == 1
    assert [ref[1] for ref in grouped[0]] == [5, 6, 7, 8]
    truncated = _edge_refs(data[:-24], [], None, len(data)-24, ids, 999, 0, explicit=True)
    assert all(group[0][1] != 5 for group in truncated)


def test_candidates_keep_originals_before_bounded_grouped_fallback(monkeypatch):
    # dataclasses.replace operates on real feature records.
    from sw2sc.features import Feature
    original = Feature('fillet', 'Round', 0, 'Fillet_c', edges=['original'],
                       edge_alternatives=[(['grouped'], [])])
    def candidates(_prefix, feature, *_args):
        return [([(0, f'{feature.edges[0]}-{i}')], []) for i in range(15)]
    monkeypatch.setattr(fillets, '_candidates', candidates)
    selections = fillets.candidates({}, original, [], '', '')
    assert [x[0][0][1] for x in selections[:10]] == [f'original-{i}' for i in range(10)]
    assert [x[0][0][1] for x in selections[10:]] == [f'grouped-{i}' for i in range(10)]
    assert fillets.choice_limit(original) == 20
    original.edge_alternatives = []
    assert fillets.choice_limit(original) == 10
