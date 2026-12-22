from sw2sc import features, sketchread


def test_end_face_tags_require_consistent_unknown_records():
    tags = {10: "moEndFaceSurfIdRep_c", 20: "moFromSktEntSurfIdRep_c"}
    refs = [(10, 1, 1, 0), (30, 2, 1, 0), (30, 3, 1, 0),
            (20, 4, 1, 0), (40, 5, 1, 0), (40, 6, 2, 0), (50, 7, 1, 5)]
    assert sketchread._end_face_tags(refs, tags) == {10, 30}
    assert sketchread._end_face_tags([(30, 2, 1, 0)], tags) == set()


def test_face_0_of_an_extrude_names_the_end_class():
    # despite its trailing words, and the higher number the class has on feature 9, which isn't read
    refs = [(10, 3, 0, 500), (10, 3, 1, 600), (10, 9, 8, 0), (20, 3, 4, 700)]
    assert sketchread.resolve_end_faces([refs], set(), {3}, {9}) == [{10}]
    assert sketchread.resolve_end_faces([refs], set(), {3}) == [set()]            # read: a side
    assert sketchread.resolve_end_faces([refs], {9}, {3}, {9}) == [set()]         # a fillet's faces
