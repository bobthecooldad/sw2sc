"""Synthetic record groups for edge-reference recovery."""
from types import SimpleNamespace

from sw2sc.sketchread import _five_ref_edges, _trailing_edges
from sw2sc.features import Feature, SKETCH, _is_flat_pattern_sketch


def ref(tag, feature, value, at):
    return (tag, feature, value, 0, at)


def record(cls, at):
    return SimpleNamespace(cls=cls, offset=at)


def test_five_reference_groups_require_distinct_ends_of_one_face():
    records = [record("feature", 0), record("moFaceRef_c", 10),
               record("moFaceRef_c", 70), record("moCompFace_c", 130)]
    tags = {1: "side", 2: "moEndFaceSurfIdRep_c"}
    refs = [ref(1, 8, 3, 11), ref(2, 9, 0, 21), ref(1, 7, 4, 31),
            ref(2, 9, 1, 41), ref(1, 6, 5, 51),
            ref(1, 8, 6, 71), ref(2, 5, 0, 81), ref(1, 7, 7, 91),
            ref(2, 5, 1, 101), ref(1, 6, 8, 111)]
    assert _five_ref_edges(records, 0, 150, refs, tags) == [
        refs[0], refs[2], refs[1], refs[3], refs[5], refs[7], refs[6], refs[8]]
    assert _five_ref_edges(records, 0, 150, refs[:-1], tags) is None
    changed = refs.copy()
    changed[3] = ref(2, 10, 1, 41)
    assert _five_ref_edges(records, 0, 150, changed, tags) is None


def test_trailing_groups_reject_ambiguous_end_tags_and_large_ids():
    prefix = [ref(1, 2, 8, 0)]
    edge = [ref(1, 2, 4, 10), ref(1, 3, 5, 20),
            ref(2, 7, 0, 30), ref(2, 7, 1, 40)]
    assert _trailing_edges(prefix + edge) == edge
    assert _trailing_edges(prefix + edge + [ref(3, 4, 0, 50)]) is None
    assert _trailing_edges(prefix + [ref(1, 2, 4096, 10)] + edge[1:]) is None
    assert _trailing_edges(prefix + edge[:3]) is None


def test_flat_pattern_sketches_follow_the_last_non_sketch_record():
    def feature(cls):
        return Feature("other", "Feature", 0, cls)
    flat = feature("moFlatPattern_c")
    sketch = feature(SKETCH)
    solid = feature("moExtrusion_c")
    assert _is_flat_pattern_sketch([flat, sketch])
    assert not _is_flat_pattern_sketch([flat, sketch, solid, sketch])
    assert not _is_flat_pattern_sketch([sketch])
