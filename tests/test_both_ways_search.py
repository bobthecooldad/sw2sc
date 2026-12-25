from sw2sc import features, verify


def test_equal_opposing_depths_are_tried_before_one_sided_choices():
    boss = features.Feature("boss", "B", 0, "moBoss_c", depth_mm=6.25, both_ways=True,
                            depth_sides_mm=[("D1", 1, 6.25), ("D2", -1, 6.25)])
    usual = ("positive", "negative", "symmetric")
    assert verify._extrude_order(boss, usual) == ("symmetric", "positive", "negative")
    assert verify._extrude_spans(boss, "symmetric", [], {}) == [12.5, None]
    assert verify._extrude_spans(boss, "positive", [], {}) == [None]
    boss.depth_sides_mm[1] = ("D2", 1, 6.25)
    assert verify._extrude_order(boss, usual) == usual
    boss.depth_sides_mm[1] = ("D2", -1, 2.75)
    assert verify._extrude_order(boss, usual) == usual
    boss.depth_sides_mm[1] = ("D2", -1, float("nan"))
    assert verify._extrude_order(boss, usual) == usual
