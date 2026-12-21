from sw2sc import features, sketchread


def test_end_face_tags_require_consistent_unknown_records():
    tags = {10: "moEndFaceSurfIdRep_c", 20: "moFromSktEntSurfIdRep_c"}
    refs = [(10, 1, 1, 0), (30, 2, 1, 0), (30, 3, 1, 0),
            (20, 4, 1, 0), (40, 5, 1, 0), (40, 6, 2, 0), (50, 7, 1, 5)]
    assert sketchread._end_face_tags(refs, tags) == {10, 30}
    assert sketchread._end_face_tags([(30, 2, 1, 0)], tags) == set()
