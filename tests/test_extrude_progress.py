"""A cut must change its prefix before it can be accepted."""
from sw2sc import verify
from types import SimpleNamespace


def test_conflicting_extrude_name_is_tried_before_class():
    assert verify._extrude_ops(SimpleNamespace(alt_kind="boss"), False) == ["join", None]
    assert verify._extrude_ops(SimpleNamespace(alt_kind="cut"), False) == ["cut", None]
    assert verify._extrude_ops(SimpleNamespace(alt_kind="boss"), True) == [None]
    assert verify._extrude_ops(SimpleNamespace(alt_kind=None), False) == [None]


def test_only_additive_extrudes_may_remain_unchanged():
    assert verify._can_keep_unchanged_extrude("boss", None)
    assert verify._can_keep_unchanged_extrude("cut", "join")
    assert not verify._can_keep_unchanged_extrude("cut", None)
    assert not verify._can_keep_unchanged_extrude("boss", "cut")


def test_small_cut_is_not_treated_as_unchanged():
    assert verify._extrude_unchanged(1e7, 1e7, "cut", None)
    assert not verify._extrude_unchanged(1e7, 1e7 - 0.1, "cut", None)
    assert verify._extrude_unchanged(1e7, 1e7 + 0.1, "boss", None)


def test_only_a_hole_wizard_slot_may_cut_nothing():
    may = lambda kind, cls, op=None: verify._may_cut_nothing(SimpleNamespace(kind=kind, cls=cls), op)  # noqa: E731
    assert may("cut", "moHoleWzd_c") and not may("cut", "moICE_c")
    assert not may("cut", "moHoleWzd_c", "join") and not may("boss", "moHoleWzd_c")
