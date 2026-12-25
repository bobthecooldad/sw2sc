"""Which faces a fillet's references and SolidCraft's edge names stand for."""
from sw2sc import features, fillets  # noqa: F401  (features first: the readers import each other)
from sw2sc.sketchread import resolve_end_faces


def test_a_class_tag_is_one_kind_of_face_throughout_the_file():
    # tag 10 an end face (0 or 1), tag 20 sketch entities, tag 30 the faces of fillet 7
    first = [(10, 1, 1, 0), (20, 1, 5, 40), (20, 1, 1, 0), (20, 1, 6, 40)]
    second = [(10, 1, 0, 0), (30, 7, 1, 0), (20, 1, 1, 0), (20, 1, 1, 0)]
    # in the second selection alone, all three tags have only the numbers 0 and 1
    assert resolve_end_faces([first, second], {7}) == [{10}, {10}]


def test_two_end_face_tags_are_kept_and_an_entity_without_a_higher_number_is_not():
    refs = [(10, 1, 0, 0), (11, 2, 1, 1), (20, 1, 1, 77), (20, 1, 1, 90)]
    assert resolve_end_faces([refs], set()) == [{10, 11}]
    assert resolve_end_faces([[(20, 1, 3, 77)] * 4, []], set()) == [set(), set()]


def test_edges_with_the_same_faces_are_read_by_both_faces():
    pair = (("side", 9, "l5"), ("end", 9, "top"))
    assert fillets._faces("F9:side:l5|F9:top~1") == pair
    assert fillets._faces("F9:side:l5|F9:top~12") == pair


def test_a_cut_up_round_is_still_the_round_of_its_edge():
    got = fillets._faces("F54:blend(F17:side:l7|F17:side:l8)#[F17:side:l7,F17:side:l8,F9:top]|F9:top")
    assert got == (("blend", 54, "F17:side:l7|F17:side:l8"), ("end", 9, "top"))
    got = fillets._faces("F53:blend(F11:side:l2|F9:top~2)#[F53:blend(F11:side:l1|F11:side:l2),F2:top]|F9:side:l1")
    assert got == (("blend", 53, "F11:side:l2|F9:top~2"), ("side", 9, "l1"))
    got = fillets._faces("F9:side:l5#[F15:side:l2,F51:blend(F2:top#[F2:side:l1]|F9:side:l5)]|F9:top")
    assert got == (("side", 9, "l5"), ("end", 9, "top"))


def test_a_split_edge_can_be_two_selected_edges():
    names = ["F9:side:l5|F9:top~1", "F9:side:l5|F9:top~2"]
    sc = [(fillets._faces(n), [i, 0, 0], n) for i, n in enumerate(names)]
    edge = (("end", 159, 1), ("side", 159, 5))
    got = fillets.solve([edge, edge], sc, {159: 9}, {9: ["l5"]})
    assert {n for _mid, n in got[0][0]} == set(names)
