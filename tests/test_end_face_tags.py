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


def test_a_class_sharing_a_side_s_number_names_the_end():
    # class 10 also names faces of a fillet (9), but face 1 of extrude 3 is already class 20's side
    refs = [(10, 3, 1, 500), (20, 3, 1, 600), (20, 3, 4, 700), (10, 9, 5, 0)]
    assert sketchread.resolve_end_faces([refs], {9}, {3}) == [{10}]
    assert sketchread.resolve_end_faces([refs[:1] + refs[2:]], {9}, {3}) == [set()]   # nothing shared


def test_a_region_number_after_a_face_makes_it_an_end():
    refs = [(10, 5, 1, 100000), (20, 5, 1, 77), (30, 5, 0, 100001), (40, 5, 2, 100000), (50, 5, 1, 0)]
    assert sketchread.region_end_tags(refs) == {10, 30}
    tags = {50: "moEndFace3IntSurfIdRep_c", 20: "moFromSktEnt3IntSurfIdRep_c"}
    assert sketchread.region_end_tags(refs, tags) == {10, 30, 50}
